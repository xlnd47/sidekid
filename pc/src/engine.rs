//! The rules: how long has been played, how much is left, when it has to stop.
//! Knows nothing about Windows or the network, so it can be tested anywhere.

use sidekid_proto::{DAY_END, DayRule, DayStat, Event, EventKind, Mode, Running, Schedule, Status};
use serde::{Deserialize, Serialize};
use sidekid_lang::t;
use std::collections::{BTreeMap, BTreeSet};

pub const DEFAULT_LIMIT_MIN: u32 = 120;
/// How long something else may be in front without the game counting as stopped.
const GAP_SECS: i64 = 90;
/// After sleep the jump is large: that time was not played.
const MAX_STEP_SECS: f64 = 5.0;
const MAX_EVENTS: usize = 40;
const WARN_AT_MIN: [u32; 3] = [10, 5, 1];
/// Five weeks, so you can still compare with last month.
const MAX_HISTORY: usize = 35;

#[derive(Debug, Clone, Copy, Default)]
pub struct Clock {
    pub unix: i64,
    /// Sequence number of the local day; when it changes, the counter starts over.
    pub day: i32,
    /// Monday is 0.
    pub weekday: usize,
    /// Seconds since midnight.
    pub second: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cover {
    Pause,
    Lock,
    TimeUp,
    /// After bedtime.
    Night,
    /// Before the time the child may start, in minutes since midnight.
    Early(u16),
}

/// Is playing allowed at this hour?
enum Hours {
    /// This many seconds left; `None` if there is no bedtime.
    Open(Option<i64>),
    Early(u16),
    Night,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Session {
    name: String,
    start: i64,
    last_seen: i64,
    secs: f64,
}

/// Everything that has to survive a restart of the pc.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Engine {
    day: i32,
    daily_limit_min: u32,
    extra_min: i32,
    played: f64,
    mode: Mode,
    sessions: Vec<Session>,
    marks: Vec<Event>,
    /// Lowest warning already shown today.
    warned_min: Option<u32>,
    /// Programs that may not start, in lower case.
    #[serde(default)]
    blocked: BTreeSet<String>,
    /// Missing in files from before version 4; then `daily_limit_min` applies every day.
    #[serde(default)]
    schedule: Option<Schedule>,
    /// Extra time after bedtime or before the start time runs until this moment (Unix).
    #[serde(default)]
    pass_until: i64,
    #[serde(default)]
    today: BTreeMap<String, f64>,
    #[serde(default)]
    history: Vec<DayStat>,
    #[serde(skip)]
    now: Clock,
}

impl Engine {
    pub fn new(clock: Clock) -> Self {
        Self {
            day: clock.day,
            daily_limit_min: DEFAULT_LIMIT_MIN,
            extra_min: 0,
            played: 0.0,
            mode: Mode::Live,
            sessions: vec![],
            marks: vec![],
            warned_min: None,
            blocked: BTreeSet::new(),
            schedule: None,
            pass_until: 0,
            today: BTreeMap::new(),
            history: vec![],
            now: clock,
        }
    }

    pub fn schedule(&self) -> Schedule {
        self.schedule.unwrap_or(Schedule::every_day(self.daily_limit_min as u16))
    }

    pub fn set_schedule(&mut self, schedule: Schedule) {
        self.schedule = Some(Schedule { days: schedule.days.map(DayRule::tidy), ..schedule });
        self.after_limit_change();
    }

    fn rule(&self) -> DayRule {
        self.schedule().rule(self.now.weekday)
    }

    fn hours(&self) -> Hours {
        let (rule, now) = (self.rule(), self.now.second);
        let pass = self.pass_until - self.now.unix;
        if now >= rule.from as i64 * 60 {
            if rule.to >= DAY_END {
                return Hours::Open(None);
            }
            let left = rule.to as i64 * 60 - now;
            if left > 0 {
                return Hours::Open(Some(left.max(pass)));
            }
        }
        match pass {
            1.. => Hours::Open(Some(pass)),
            _ if now < rule.from as i64 * 60 => Hours::Early(rule.from),
            _ => Hours::Night,
        }
    }

    /// What is left of the play time, regardless of the hour. Below zero when over it.
    fn limit_left(&self) -> f64 {
        (self.rule().limit_min as f64 + self.extra_min as f64) * 60.0 - self.played
    }

    /// The past weeks and today, oldest first.
    pub fn history(&self) -> Vec<DayStat> {
        let mut all = self.history.clone();
        all.push(self.today_stat());
        all
    }

    fn today_stat(&self) -> DayStat {
        let mut apps: Vec<(String, u32)> = self.today.iter().map(|(n, s)| (n.clone(), *s as u32)).filter(|(_, s)| *s >= 30).collect();
        apps.sort_by(|a, b| b.1.cmp(&a.1));
        DayStat { day: self.day, apps }
    }

    pub fn block(&mut self, exe: &str, on: bool) {
        let exe = exe.to_lowercase();
        if on {
            self.blocked.insert(exe);
        } else {
            self.blocked.remove(&exe);
        }
    }

    pub fn blocked(&self) -> Vec<String> {
        self.blocked.iter().cloned().collect()
    }

    pub fn pc_started(&mut self, clock: Clock) {
        self.roll_day(clock);
        self.mark(clock, t!("PC turned on"), EventKind::PcOn);
    }

    /// One step forward. Returns the warning that has to go on screen now, if there is one.
    pub fn tick(&mut self, clock: Clock, step_secs: f64, app: Option<&str>) -> Option<String> {
        self.roll_day(clock);
        if self.cover().is_some() {
            return None;
        }
        let name = app?;
        let step = step_secs.clamp(0.0, MAX_STEP_SECS);
        self.played += step;
        *self.today.entry(name.into()).or_default() += step;
        match self.sessions.last_mut() {
            Some(s) if s.name == name && clock.unix - s.last_seen <= GAP_SECS => {
                s.secs += step;
                s.last_seen = clock.unix;
            }
            _ => self.sessions.push(Session { name: name.into(), start: clock.unix, last_seen: clock.unix, secs: step }),
        }
        self.warning()
    }

    fn warning(&mut self) -> Option<String> {
        let left_min = self.left_secs().div_ceil(60);
        let due = WARN_AT_MIN.into_iter().filter(|m| left_min <= *m).min()?;
        if left_min == 0 || self.warned_min.is_some_and(|w| w <= due) {
            return None;
        }
        self.warned_min = Some(due);
        Some(if left_min == 1 { t!("1 minute left") } else { t!("{} minutes left", left_min) })
    }

    fn roll_day(&mut self, clock: Clock) {
        self.now = clock;
        if clock.day == self.day {
            return;
        }
        let ended = self.today_stat();
        if !ended.apps.is_empty() {
            self.history.push(ended);
            let extra = self.history.len().saturating_sub(MAX_HISTORY);
            self.history.drain(..extra);
        }
        self.today.clear();
        self.day = clock.day;
        self.extra_min = 0;
        self.played = 0.0;
        self.sessions.clear();
        self.marks.clear();
        self.warned_min = None;
    }

    fn mark(&mut self, clock: Clock, name: String, kind: EventKind) {
        self.marks.push(Event { at: clock.unix, name, kind });
    }

    pub fn said(&mut self, clock: Clock, text: &str) {
        self.mark(clock, text.into(), EventKind::Said);
    }

    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
    }

    /// Gives or takes exactly this many minutes from what is left now, whether play time or
    /// bedtime is what limits it.
    pub fn add_minutes(&mut self, minutes: i32) {
        let left = self.left_secs() as f64;
        let want = (left + minutes as f64 * 60.0).max(0.0);
        let limit = self.limit_left();
        if minutes < 0 && limit > want || minutes > 0 && limit < want {
            let change = ((want - limit) / 60.0).round() as i32;
            self.extra_min = self.extra_min.saturating_add(change).clamp(-(DAY_END as i32), 2 * DAY_END as i32);
        }
        let hours = match self.hours() {
            Hours::Open(None) => f64::INFINITY,
            Hours::Open(Some(secs)) => secs as f64,
            Hours::Early(_) | Hours::Night => 0.0,
        };
        if minutes > 0 && hours < want {
            self.pass_until = self.now.unix + want as i64;
        }
        self.after_limit_change();
    }

    /// For a Mac app from before the weekly schedule: then applies to all days.
    pub fn set_daily_limit(&mut self, minutes: u32) {
        let minutes = minutes.clamp(15, DAY_END as u32) as u16;
        let mut schedule = self.schedule();
        schedule.days.iter_mut().for_each(|d| d.limit_min = minutes);
        self.set_schedule(schedule);
    }

    /// If there is room again, the warnings may come again.
    fn after_limit_change(&mut self) {
        let left_min = self.left_secs().div_ceil(60);
        if self.warned_min.is_some_and(|w| left_min > w) {
            self.warned_min = WARN_AT_MIN.into_iter().filter(|m| left_min <= *m).min();
        }
    }

    pub fn left_secs(&self) -> u32 {
        let limit = self.limit_left().max(0.0);
        match self.hours() {
            Hours::Open(None) => limit as u32,
            Hours::Open(Some(secs)) => limit.min(secs as f64) as u32,
            Hours::Early(_) | Hours::Night => 0,
        }
    }

    pub fn cover(&self) -> Option<Cover> {
        match (self.mode, self.hours()) {
            (Mode::Lock, _) => Some(Cover::Lock),
            (Mode::Pause, _) => Some(Cover::Pause),
            (Mode::Live, Hours::Early(from)) => Some(Cover::Early(from)),
            (Mode::Live, Hours::Night) => Some(Cover::Night),
            (Mode::Live, _) if self.left_secs() == 0 => Some(Cover::TimeUp),
            (Mode::Live, _) => None,
        }
    }

    pub fn status(&self, clock: Clock, pc_name: &str) -> Status {
        let fresh = |s: &Session| self.cover().is_none() && clock.unix - s.last_seen <= GAP_SECS;
        let now = self.sessions.last().filter(|s| fresh(s));
        let mut events: Vec<Event> = self.marks.clone();
        let last = self.sessions.len().wrapping_sub(1);
        events.extend(self.sessions.iter().enumerate().filter(|(_, s)| s.secs >= 30.0).map(|(i, s)| Event {
            at: s.start,
            name: s.name.clone(),
            kind: EventKind::App { secs: s.secs as u32, running: i == last && fresh(s) },
        }));
        events.sort_by_key(|e| std::cmp::Reverse(e.at));
        events.truncate(MAX_EVENTS);
        Status {
            pc_name: pc_name.into(),
            mode: self.mode,
            now: now.map(|s| Running { name: s.name.clone(), since: s.start }),
            played_secs: self.played as u32,
            daily_limit_min: self.rule().limit_min as u32,
            extra_min: self.extra_min,
            left_secs: self.left_secs(),
            controlled: false,
            events,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_798_293_600;
    fn at(secs: i64) -> Clock {
        Clock { unix: T0 + secs, day: 1, weekday: 0, second: 12 * 3600 + secs }
    }

    /// Plays `secs` seconds from `from` and returns all warnings.
    fn play(e: &mut Engine, from: i64, secs: i64, app: &str) -> Vec<String> {
        (from..from + secs).filter_map(|s| e.tick(at(s), 1.0, Some(app))).collect()
    }

    #[test]
    fn only_counts_while_something_is_open() {
        let mut e = Engine::new(at(0));
        play(&mut e, 0, 600, "Minecraft");
        for s in 600..1200 {
            e.tick(at(s), 1.0, None);
        }
        assert_eq!(e.left_secs(), 110 * 60);
        assert_eq!(e.status(at(1200), "pc").now, None);
    }

    #[test]
    fn warns_once_at_10_5_and_1_minute_and_then_stops() {
        let mut e = Engine::new(at(0));
        e.set_daily_limit(15);
        let said = play(&mut e, 0, 15 * 60, "Roblox");
        assert_eq!(said, ["10 minutes left", "5 minutes left", "1 minute left"]);
        assert_eq!(e.cover(), Some(Cover::TimeUp));
        assert!(play(&mut e, 900, 60, "Roblox").is_empty());
        assert_eq!(e.status(at(960), "pc").played_secs, 15 * 60);
    }

    #[test]
    fn extra_time_removes_the_lock_and_warns_again() {
        let mut e = Engine::new(at(0));
        e.set_daily_limit(15);
        play(&mut e, 0, 900, "Roblox");
        e.add_minutes(15);
        assert_eq!(e.cover(), None);
        assert_eq!(e.left_secs(), 15 * 60);
        assert_eq!(play(&mut e, 900, 900, "Roblox").len(), 3);
    }

    #[test]
    fn extra_time_after_a_stricter_limit_counts_from_now() {
        let mut e = Engine::new(at(0));
        play(&mut e, 0, 60 * 60, "Roblox");
        e.set_daily_limit(30);
        assert_eq!(e.cover(), Some(Cover::TimeUp));
        e.add_minutes(15);
        assert_eq!(e.left_secs(), 15 * 60);
    }

    #[test]
    fn pause_stops_the_counter() {
        let mut e = Engine::new(at(0));
        play(&mut e, 0, 60, "Minecraft");
        e.set_mode(Mode::Pause);
        play(&mut e, 60, 600, "Minecraft");
        assert_eq!(e.left_secs(), 119 * 60);
        assert_eq!(e.cover(), Some(Cover::Pause));
        e.set_mode(Mode::Live);
        assert_eq!(e.cover(), None);
    }

    #[test]
    fn briefly_opening_something_else_does_not_split_the_game() {
        let mut e = Engine::new(at(0));
        play(&mut e, 0, 300, "Minecraft");
        for s in 300..340 {
            e.tick(at(s), 1.0, None);
        }
        play(&mut e, 340, 60, "Minecraft");
        let st = e.status(at(400), "pc");
        assert_eq!(st.events.len(), 1);
        assert_eq!(st.now.unwrap().since, T0);
    }

    #[test]
    fn blocking_survives_the_day_and_an_old_file_without_it() {
        let mut e = Engine::new(at(0));
        e.block("Fortnite.EXE", true);
        e.tick(Clock { unix: T0 + 90_000, day: 2, weekday: 1, second: 13 * 3600 }, 1.0, None);
        assert_eq!(e.blocked(), ["fortnite.exe"]);
        e.block("fortnite.exe", false);
        assert!(e.blocked().is_empty());
        let mut old = serde_json::to_value(&e).unwrap();
        old.as_object_mut().unwrap().remove("blocked");
        assert!(serde_json::from_value::<Engine>(old).unwrap().blocked().is_empty());
    }

    /// Monday 12 o'clock, bedtime at 12:30, two hours of play time.
    fn with_bedtime(from: u16, to: u16) -> Engine {
        let mut e = Engine::new(at(0));
        let mut s = Schedule::every_day(120);
        s.days[0] = DayRule { limit_min: 120, from, to };
        e.set_schedule(s);
        e
    }

    #[test]
    fn bedtime_warns_and_stops_even_with_play_time_left() {
        let mut e = with_bedtime(0, 12 * 60 + 30);
        assert_eq!(e.left_secs(), 30 * 60);
        assert_eq!(play(&mut e, 0, 30 * 60 + 5, "Minecraft"), ["10 minutes left", "5 minutes left", "1 minute left"]);
        assert_eq!(e.cover(), Some(Cover::Night));
        // A quarter of an hour extra is exactly that, and then it is bedtime again.
        e.add_minutes(15);
        assert_eq!((e.cover(), e.left_secs()), (None, 15 * 60));
        play(&mut e, 1805, 15 * 60 + 5, "Minecraft");
        assert_eq!(e.cover(), Some(Cover::Night));
        // The next day simply starts over.
        e.tick(Clock { unix: T0 + 86_400, day: 2, weekday: 1, second: 12 * 3600 }, 1.0, None);
        assert_eq!((e.cover(), e.left_secs()), (None, 120 * 60));
    }

    #[test]
    fn extra_time_by_day_does_not_move_bedtime() {
        let mut e = with_bedtime(0, 20 * 60);
        e.add_minutes(15);
        assert_eq!(e.left_secs(), 135 * 60);
        e.tick(Clock { unix: T0 + 8 * 3600 + 1, day: 1, weekday: 0, second: 20 * 3600 + 1 }, 1.0, None);
        assert_eq!(e.cover(), Some(Cover::Night));
    }

    #[test]
    fn starting_early_needs_permission() {
        let mut e = with_bedtime(13 * 60, 19 * 60);
        assert_eq!(e.cover(), Some(Cover::Early(13 * 60)));
        e.add_minutes(30);
        assert_eq!((e.cover(), e.left_secs()), (None, 30 * 60));
        for s in [30 * 60 + 1, 3600] {
            e.tick(at(s), 1.0, None);
            assert_eq!(e.cover().is_none(), s == 3600, "from 13:00 it is simply allowed");
        }
    }

    #[test]
    fn taking_minutes_and_both_limits_at_once() {
        let mut e = with_bedtime(0, 14 * 60);
        // Bedtime and play time both end at 14:00: a quarter more must then apply to both.
        e.add_minutes(15);
        assert_eq!(e.left_secs(), 135 * 60);
        e.add_minutes(-30);
        assert_eq!(e.left_secs(), 105 * 60);
    }

    #[test]
    fn an_old_file_gets_a_schedule_with_the_same_limit() {
        let mut old = serde_json::to_value(Engine::new(at(0))).unwrap();
        let o = old.as_object_mut().unwrap();
        for key in ["schedule", "pass_until", "today", "history"] {
            o.remove(key);
        }
        o["daily_limit_min"] = 90.into();
        let mut e: Engine = serde_json::from_value(old).unwrap();
        e.pc_started(at(0));
        assert_eq!(e.schedule(), Schedule::every_day(90));
        assert_eq!(e.left_secs(), 90 * 60);
    }

    #[test]
    fn sleep_does_not_count_as_play_time() {
        let mut e = Engine::new(at(0));
        e.tick(at(0), 1.0, Some("Minecraft"));
        e.tick(at(7200), 7200.0, Some("Minecraft"));
        assert!(e.status(at(7200), "pc").played_secs <= 6);
    }

    #[test]
    fn a_new_day_starts_at_zero_but_a_lock_stays() {
        let mut e = Engine::new(at(0));
        play(&mut e, 0, 600, "Minecraft");
        play(&mut e, 600, 1200, "Roblox");
        e.add_minutes(30);
        e.set_mode(Mode::Lock);
        e.tick(Clock { unix: T0 + 90_000, day: 2, weekday: 1, second: 13 * 3600 }, 1.0, None);
        let st = e.status(Clock { unix: T0 + 90_000, day: 2, weekday: 1, second: 13 * 3600 }, "pc");
        assert_eq!((st.played_secs, st.extra_min, st.left_secs), (0, 0, 120 * 60));
        let week = e.history();
        assert_eq!(week.len(), 2);
        assert_eq!(week[0].apps, [("Roblox".to_string(), 1200), ("Minecraft".to_string(), 600)]);
        assert_eq!((week[1].day, week[1].apps.len()), (2, 0));
        assert_eq!(e.cover(), Some(Cover::Lock));
    }
}
