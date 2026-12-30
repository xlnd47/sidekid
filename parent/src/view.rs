//! From the pc's numbers to the sentences on your screen.

use crate::{App, AwayDevice, WaitingPhone, Bar, DayRow, EventRow, FileRow, GameRow, PlaceRow, ProcRow, Seg, VolumeRow};
use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone};
use sidekid_lang::{self as lang, t};
use sidekid_proto::files::Folder;
use sidekid_proto::{DAY_END, DayRule, DayStat, EventKind, Group, Mixer, Mode, Schedule, Snapshot, Status};
use slint::{Color, Model, ModelRc, VecModel};

/// The card about reaching the pc from outside the house.
pub fn away(a: &App, away: &sidekid_proto::Away) {
    let host = away.guide.split("://").last().unwrap_or_default().trim_end_matches('/');
    a.set_away_on(!away.guide.is_empty());
    a.set_away_letting_in(away.letting_in);
    a.set_away_line(
        match (away.guide.is_empty(), away.devices.is_empty(), away.online) {
            (true, ..) => String::new(),
            _ if away.letting_in => t!("Open Sidekid now on the phone that may come in, here at home. You have five minutes."),
            (_, true, _) => t!("On, through {}, but no phone may come in yet.", host),
            (_, _, true) => t!("On, through {}.", host),
            (_, _, false) => t!("On, but {} does not answer right now.", host),
        }
        .into(),
    );
    let devices: Vec<AwayDevice> = away
        .devices
        .iter()
        .map(|d| {
            let seen = match d.last_seen {
                0 => t!("not used outside yet"),
                t => t!("last from outside on {}", Local.timestamp_opt(t, 0).single().map_or(String::new(), |t| t.format("%d-%m, %H:%M").to_string())),
            };
            AwayDevice { name: d.name.as_str().into(), seen: seen.into() }
        })
        .collect();
    a.set_away_devices(ModelRc::new(VecModel::from(devices)));
    let waiting = away.waiting.iter().map(|w| WaitingPhone { name: w.name.as_str().into(), check: w.check.as_str().into() });
    a.set_waiting_phones(ModelRc::new(VecModel::from(waiting.collect::<Vec<_>>())));
}

/// `https://guide.example#token`, as whoever set up the guide got it.
pub fn invitation(text: &str) -> Option<sidekid_proto::Guide> {
    let (url, token) = text.trim().split_once('#')?;
    let url = url.trim_end_matches('/');
    (url.contains("://") && !token.is_empty()).then(|| sidekid_proto::Guide { url: url.into(), token: token.into() })
}

pub fn fill(a: &App, s: Option<&Status>) {
    let Some(s) = s else {
        a.set_headline("Sidekid".into());
        a.set_subline("".into());
        a.set_app_name(t!("No connection").into());
        a.set_short_line(a.get_link_text());
        a.set_left_min(0);
        a.set_left_text("–".into());
        a.set_left_line(t!("minutes left").into());
        a.set_played_line(t!("Nothing known yet").into());
        a.set_used(0.0);
        a.set_state(0);
        a.set_events(ModelRc::default());
        return;
    };
    let left = s.left_secs.div_ceil(60);
    let state = state(s);
    let end = clock(Local::now() + chrono::Duration::seconds(s.left_secs as i64));
    let total = (s.daily_limit_min as i64 + s.extra_min as i64).max(0) as u32;
    let app = s.now.as_ref().map(|n| n.name.as_str());

    a.set_ask_line(
        match (left, app) {
            (0, _) => t!("Play time is up"),
            (n, Some(app)) => t!("{} min left, playing {}", n, app),
            (n, None) => t!("{} min left", n),
        }
        .into(),
    );
    a.set_state(state);
    a.set_headline(
        match (state, app) {
            _ if s.controlled => t!("You are controlling {}'s PC", lang::child()),
            (1, _) => t!("{} is paused", lang::child()),
            (2, _) => t!("{}'s PC is locked", lang::child()),
            (3, _) => t!("Play time is up"),
            (_, Some(app)) => t!("{} is playing {}", lang::child(), app),
            (_, None) => t!("The PC is on"),
        }
        .into(),
    );
    a.set_subline(match (&s.now, state) {
        _ if s.controlled => t!("play time is on hold").into(),
        (Some(n), 0) => t!("since {}", at(n.since)).into(),
        (None, 0) => t!("nothing is running").into(),
        _ => "".into(),
    });
    a.set_app_name(
        match state {
            1 => t!("Paused"),
            2 => t!("PC locked"),
            3 => t!("Time's up"),
            _ => app.map_or_else(|| t!("Nothing running"), Into::into),
        }
        .into(),
    );
    a.set_left_min(left as i32);
    a.set_left_text(left.to_string().into());
    a.set_left_line(
        match (left == 1, state == 0 && app.is_some() && !s.controlled) {
            (true, true) => t!("minute left, until {}", end),
            (false, true) => t!("minutes left, until {}", end),
            (true, false) => t!("minute left"),
            (false, false) => t!("minutes left"),
        }
        .into(),
    );
    a.set_short_line(
        match (state, app) {
            (0, Some(_)) => t!("{} min left, until {}", left, end),
            (3, _) => t!("Give extra time to keep playing"),
            _ => t!("{} min still to play", left),
        }
        .into(),
    );
    let game = app.map_or_else(|| t!("The game"), Into::into);
    a.set_nudge_line(t!("{} stops at {}. {} already got a nudge.", game, end, lang::child()).into());
    a.set_played_line(t!("{} of {} played", span(s.played_secs / 60), span(total)).into());
    a.set_used((s.played_secs as f32 / (total.max(1) * 60) as f32).min(1.0));

    let rows: Vec<EventRow> = s
        .events
        .iter()
        .map(|e| {
            let (what, dur) = match &e.kind {
                EventKind::PcOn => (t!("PC turned on"), String::new()),
                EventKind::Said => (t!("You sent: {}", e.name), String::new()),
                EventKind::App { secs, running } => {
                    let time = span(secs / 60);
                    (e.name.clone(), if *running { t!("{}, still running", time) } else { time })
                }
            };
            EventRow { time: at(e.at).into(), what: what.into(), dur: dur.into() }
        })
        .collect();
    a.set_events(ModelRc::new(VecModel::from(rows)));
}

/// The list of processes, filtered by your search. Windows first, then the most memory.
pub fn processes(a: &App, s: &Snapshot, search: &str, all: bool, chosen: &str) {
    a.set_cpu_text(format!("{:.0} %", s.cpu).into());
    a.set_cpu_part(s.cpu / 100.0);
    a.set_mem_text(t!("{} of {} GB", gb(s.mem_used), gb(s.mem_total)).into());
    a.set_mem_part(part(s.mem_used, s.mem_total));
    a.set_disk_text(t!("{} GB free", s.disk_free >> 30).into());
    a.set_disk_part(part(s.disk_total.saturating_sub(s.disk_free), s.disk_total));
    a.set_up_text(span((s.uptime_secs / 60) as u32).into());
    let rows: Vec<ProcRow> = pick(&s.groups, search, all)
        .into_iter()
        .map(|g| ProcRow {
            exe: g.exe.as_str().into(),
            name: g.name.as_str().into(),
            title: g.title.as_deref().filter(|t| !t.eq_ignore_ascii_case(&g.name)).unwrap_or("").into(),
            count: if g.count == 0 { "–".into() } else { g.count.to_string().into() },
            cpu: if g.count == 0 { "–".into() } else { format!("{} %", decimal(g.cpu.into())).into() },
            mem: if g.count == 0 { "–".into() } else { size(g.mem).into() },
            system: g.system,
            blocked: g.blocked,
            busy: g.cpu >= 10.0,
        })
        .collect();
    a.set_procs(update(a.get_procs(), rows, |a, b| a.exe == b.exe && (a.title == "") == (b.title == "")));
    let g = s.groups.iter().find(|g| g.exe == chosen);
    a.set_chosen(g.map_or("", |g| &g.exe).into());
    a.set_chosen_name(g.map_or("", |g| &g.name).into());
    a.set_chosen_system(g.is_some_and(|g| g.system));
    a.set_chosen_blocked(g.is_some_and(|g| g.blocked));
    a.set_chosen_runs(g.is_some_and(|g| g.count > 0));
}

fn pick<'a>(groups: &'a [Group], search: &str, all: bool) -> Vec<&'a Group> {
    let find = search.trim().to_lowercase();
    let hit = |t: &str| t.to_lowercase().contains(&find);
    let mut rows: Vec<&Group> = groups
        .iter()
        .filter(|g| all || !g.system)
        .filter(|g| find.is_empty() || hit(&g.name) || hit(&g.exe) || g.title.as_deref().is_some_and(hit))
        .collect();
    rows.sort_by_key(|g| (g.title.is_none(), std::cmp::Reverse(g.mem)));
    rows
}

fn part(a: u64, b: u64) -> f32 {
    a as f32 / b.max(1) as f32
}

fn gb(bytes: u64) -> String {
    decimal(bytes as f64 / (1u64 << 30) as f64)
}

/// One decimal, written the way the language does it.
fn decimal(value: f64) -> String {
    decimal_in(lang::current(), value)
}

fn decimal_in(language: &str, value: f64) -> String {
    let text = format!("{value:.1}");
    if language == "nl" { text.replace('.', ",") } else { text }
}

/// Day and month: `28/12` in Dutch, `28 Dec` in English.
pub fn short_date(date: NaiveDate) -> String {
    date_in(lang::current(), date, false)
}

fn date_in(language: &str, date: NaiveDate, with_year: bool) -> String {
    let (day, month, year) = (date.day(), date.month(), date.year());
    match (language == "nl", with_year) {
        (true, false) => format!("{day}/{month}"),
        (true, true) => format!("{day}/{month}/{year}"),
        (false, false) => format!("{day} {}", month_name(month)),
        (false, true) => format!("{day} {} {year}", month_name(month)),
    }
}

fn month_name(month: u32) -> String {
    match month {
        1 => t!("Jan"),
        2 => t!("Feb"),
        3 => t!("Mar"),
        4 => t!("Apr"),
        5 => t!("May"),
        6 => t!("Jun"),
        7 => t!("Jul"),
        8 => t!("Aug"),
        9 => t!("Sep"),
        10 => t!("Oct"),
        11 => t!("Nov"),
        _ => t!("Dec"),
    }
}

pub fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{} GB", gb(b)),
        b if b >= 1 << 20 => format!("{} MB", b >> 20),
        b if b >= 1 << 10 => format!("{} kB", b >> 10),
        b => format!("{b} bytes"),
    }
}

/// The name of a weekday; 0 is Monday.
/// "Mon" in English, "ma" in Dutch.
fn short_day(language: &str, name: &str) -> String {
    if language == "nl" { name.chars().take(2).collect::<String>().to_lowercase() } else { name.chars().take(3).collect() }
}

fn day_name(day: usize) -> String {
    match day {
        0 => t!("Monday"),
        1 => t!("Tuesday"),
        2 => t!("Wednesday"),
        3 => t!("Thursday"),
        4 => t!("Friday"),
        5 => t!("Saturday"),
        _ => t!("Sunday"),
    }
}

fn rows<T: Clone + 'static>(list: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(list))
}

/// Changes a list without rebuilding it when the rows are the same ones. Otherwise a row vanishes from under
/// your mouse between press and release, and your click does not arrive.
fn update<T: Clone + PartialEq + 'static>(old: ModelRc<T>, new: Vec<T>, same: impl Fn(&T, &T) -> bool) -> ModelRc<T> {
    let fits = old.row_count() == new.len() && old.iter().zip(&new).all(|(a, b)| same(&a, b));
    if !fits {
        return rows(new);
    }
    for (i, row) in new.into_iter().enumerate() {
        if old.row_data(i).as_ref() != Some(&row) {
            old.set_row_data(i, row);
        }
    }
    old
}

fn hour(min: u16) -> String {
    format!("{}:{:02}", min / 60, min % 60)
}

pub fn schedule(a: &App, s: &Schedule) {
    let today = Local::now().weekday().num_days_from_monday() as usize;
    let list = s.days.iter().enumerate().map(|(i, d)| DayRow {
        name: day_name(i).into(),
        limit: span(d.limit_min as u32).into(),
        from: if d.from == 0 { t!("no start time").into() } else { hour(d.from).into() },
        to: if d.to >= DAY_END { t!("no bedtime").into() } else { hour(d.to).into() },
        today: i == today,
        dim: s.vacation && i < 5,
    });
    a.set_days(rows(list.collect()));
    a.set_vacation(s.vacation);
    let r = s.rule(today);
    a.set_today_line(match r.to {
        DAY_END.. => t!("Today {}", span(r.limit_min as u32)),
        to => t!("Today {}, until {}", span(r.limit_min as u32), hour(to)),
    }.into());
}

/// One click on minus or plus. From "none" you jump straight to a sensible hour.
pub fn step_day(d: DayRule, what: i32, step: i32) -> DayRule {
    let mut d = d;
    let by = |v: u16, n: i32| (v as i32 + n * step).max(0) as u16;
    match what {
        0 => d.limit_min = by(d.limit_min, 15).min(DAY_END),
        1 => {
            d.from = match (d.from, step) {
                (0, 1) => 7 * 60,
                (0, _) => 0,
                (v, _) => Some(by(v, 30)).filter(|v| *v >= 5 * 60).unwrap_or(0),
            }
        }
        _ => {
            d.to = match (d.to, step) {
                (DAY_END.., -1) => 19 * 60 + 30,
                (DAY_END.., _) => DAY_END,
                (v, _) => Some(by(v, 15)).filter(|v| *v < 23 * 60).unwrap_or(DAY_END),
            }
        }
    }
    // Start and end may not cross: then the click does nothing.
    if d.tidy() == d { d } else { DayRule { limit_min: d.limit_min, ..d.tidy() } }
}

/// The first four colours of the palette, checked for colour blindness on this background.
const SHADES: [(u8, u8, u8); 4] = [(0x33, 0x8C, 0xED), (0xE7, 0x66, 0x24), (0x00, 0xA8, 0x88), (0xD2, 0x8E, 0x05)];
const OTHER: (u8, u8, u8) = (0x7C, 0x90, 0x94);

fn shade(name: &str, ranking: &[String]) -> Color {
    let (r, g, b) = ranking.iter().position(|n| n == name).and_then(|i| SHADES.get(i)).copied().unwrap_or(OTHER);
    Color::from_rgb_u8(r, g, b)
}

/// Adds up per game, the most played first.
fn per_game<'a>(days: impl Iterator<Item = &'a DayStat>) -> Vec<(String, u32)> {
    let mut sum = std::collections::HashMap::<&str, u32>::new();
    for (name, secs) in days.flat_map(|d| &d.apps) {
        *sum.entry(name).or_default() += secs;
    }
    let mut list: Vec<(String, u32)> = sum.into_iter().map(|(n, s)| (n.to_string(), s)).collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    list
}

/// One week, `back` weeks ago, with possibly one chosen day.
pub fn week(a: &App, history: &[DayStat], back: i32, chosen: Option<usize>) {
    let today = Local::now().date_naive();
    let first = today.num_days_from_ce() - today.weekday().num_days_from_monday() as i32 - 7 * back;
    let of = |day: i32| history.iter().find(|d| d.day == day);
    let secs = |d: &DayStat| d.apps.iter().map(|(_, s)| s).sum::<u32>();
    let in_week = |from: i32| history.iter().filter(move |d| (from..from + 7).contains(&d.day));

    // The colour belongs to the game across all weeks, so it does not jump as you page through.
    let ranking: Vec<String> = per_game(history.iter()).into_iter().map(|(n, _)| n).collect();
    let most = (0..7).filter_map(|i| of(first + i)).map(secs).max().unwrap_or(0);
    let hours = scale_hours(most);
    a.set_scale(rows((0..=2).map(|i| if i == 0 { "0".into() } else { t!("{} h", hours * i / 2).into() }).collect()));

    let bars = (0..7).map(|i| {
        let day = first + i;
        let date = NaiveDate::from_num_days_from_ce_opt(day).unwrap_or(today);
        let stat = of(day);
        let total = stat.map_or(0, secs);
        let segs = stat.map(|d| {
            let share = |secs: u32| secs as f32 / (hours * 3600) as f32;
            let played = |name: &str| d.apps.iter().filter(|(n, _)| n == name).map(|(_, s)| s).sum::<u32>();
            // The same order in every bar: the most played game at the bottom, the rest together on top.
            let known = &ranking[..ranking.len().min(SHADES.len())];
            let mut parts: Vec<Seg> =
                known.iter().map(|n| Seg { part: share(played(n)), shade: shade(n, &ranking) }).filter(|s| s.part > 0.0).collect();
            let rest = total - known.iter().map(|n| played(n)).sum::<u32>();
            if rest > 0 {
                parts.push(Seg { part: share(rest), shade: shade("", &ranking) });
            }
            // The list runs from top to bottom.
            parts.reverse();
            parts
        });
        let text = if total == 0 { "–".into() } else { span(total / 60) };
        Bar {
            name: short_day(lang::current(), &day_name(i as usize)).into(),
            date: short_date(date).into(),
            label: format!("{}: {}", day_name(i as usize), text).into(),
            total: text.into(),
            segs: rows(segs.unwrap_or_default()),
            height: total as f32 / (hours * 3600) as f32,
            today: date == today,
            chosen: chosen == Some(i as usize),
        }
    });
    a.set_bars(rows(bars.collect()));

    let total: u32 = in_week(first).map(secs).sum();
    let before: u32 = in_week(first - 7).map(secs).sum();
    a.set_week_total(if total == 0 { t!("Nothing played").into() } else { span(total / 60).into() });
    let day = |d: i32| NaiveDate::from_num_days_from_ce_opt(d).map(short_date).unwrap_or_default();
    a.set_week_title(match back {
        0 => t!("this week").into(),
        1 => t!("last week").into(),
        _ => t!("week of {} to {}", day(first), day(first + 6)).into(),
    });
    a.set_week_note(match (before, total as i64 - before as i64) {
        (0, _) => "".into(),
        (_, d) if d.abs() < 300 => t!(", the same as the week before").into(),
        (_, d) if d > 0 => t!(", {} more than the week before", span(d.unsigned_abs() as u32 / 60)).into(),
        (_, d) => t!(", {} less than the week before", span(d.unsigned_abs() as u32 / 60)).into(),
    });
    let oldest = history.iter().map(|d| d.day).min().unwrap_or(first);
    a.set_week_earlier(oldest < first);
    a.set_week_later(back > 0);

    let (title, games) = match chosen {
        Some(i) => (day_name(i), per_game(of(first + i as i32).into_iter())),
        None => (t!("Per game"), per_game(in_week(first))),
    };
    let sum = games.iter().map(|(_, s)| s).sum::<u32>().max(1);
    a.set_games_title(title.into());
    let games = games.into_iter().take(12).map(|(name, s)| GameRow {
        shade: shade(&name, &ranking),
        name: name.into(),
        time: span(s / 60).into(),
        part: s as f32 / sum as f32,
    });
    a.set_games(rows(games.collect()));
}

/// An even number of hours that is high enough, so the middle is a whole hour too.
fn scale_hours(most_secs: u32) -> u32 {
    most_secs.div_ceil(3600).max(2).next_multiple_of(2)
}

pub fn mixer(a: &App, m: &Mixer) {
    a.set_sound_device(m.device.as_str().into());
    a.set_sound_note(m.note.as_str().into());
    a.set_master(m.master.percent as i32);
    a.set_master_silent(m.master.muted);
    a.set_duck(m.duck as i32);
    a.set_ducked(m.ducked);
    let rows = m
        .apps
        .iter()
        .map(|v| VolumeRow {
            exe: v.exe.as_str().into(),
            name: v.name.as_str().into(),
            percent: v.level.percent as i32,
            silent: v.level.muted,
            playing: v.playing,
        })
        .collect();
    a.set_volumes(update(a.get_volumes(), rows, |a, b| a.exe == b.exe));
}

pub fn folder(a: &App, f: &Folder, picked: &std::collections::BTreeSet<String>) {
    a.set_folder(f.path.as_str().into());
    a.set_folder_up(!f.path.is_empty() && f.up.is_some());
    let empty = f.entries.is_empty() && f.note.is_empty() && !f.path.is_empty();
    a.set_folder_note(if empty { t!("This folder is empty.") } else { f.note.clone() }.into());
    // Of all the places you are inside, the longest is the right one: Desktop and not C:.
    let here = f.places.iter().filter(|p| f.path.starts_with(&p.path)).map(|p| p.path.len()).max();
    let places = f.places.iter().map(|p| PlaceRow {
        name: p.name.as_str().into(),
        path: p.path.as_str().into(),
        note: p.disk.map_or(String::new(), |(free, total)| t!("{} free of {} GB", size(free), total >> 30)).into(),
        here: !f.path.is_empty() && f.path.starts_with(&p.path) && Some(p.path.len()) == here,
        tight: p.disk.is_some_and(|(free, total)| free < total / 10),
    });
    a.set_places(update(a.get_places(), places.collect(), |a, b| a.path == b.path));
    let files = f.entries.iter().map(|e| FileRow {
        name: e.name.as_str().into(),
        path: e.path.as_str().into(),
        dir: e.dir,
        size: if e.dir { "".into() } else { size(e.size).into() },
        date: Local
            .timestamp_opt(e.modified, 0)
            .single()
            .map(|t| format!("{}  {}", date_in(lang::current(), t.date_naive(), true), clock(t)))
            .unwrap_or_default()
            .into(),
        picked: picked.contains(&e.path),
    });
    a.set_files(update(a.get_files(), files.collect(), |a, b| a.path == b.path));
    let chosen: Vec<_> = f.entries.iter().filter(|e| picked.contains(&e.path)).collect();
    a.set_any_picked(!chosen.is_empty());
    a.set_picked_line(match &chosen[..] {
        [] => t!("Click a folder to open it, or tick what you want. You can also drag files onto this window.").into(),
        [one] => one.name.as_str().into(),
        many => t!("{} selected", many.len()).into(),
    });
}

/// The name itself, or "3 items".
pub fn what(names: &[String]) -> String {
    match names {
        [one] => one.clone(),
        many => t!("{} items", many.len()),
    }
}

/// Text for the menu bar, and whether time is almost up.
pub fn menu_bar(s: Option<&Status>) -> (String, bool) {
    let Some(s) = s else { return (t!("Off"), false) };
    let left = s.left_secs.div_ceil(60);
    match state(s) {
        1 => (t!("Paused"), false),
        2 => (t!("Locked"), false),
        3 => (t!("Time's up"), false),
        _ => (t!("{} min", left), s.now.is_some() && left <= 5),
    }
}

fn state(s: &Status) -> i32 {
    match s.mode {
        Mode::Pause => 1,
        Mode::Lock => 2,
        Mode::Live if s.left_secs == 0 => 3,
        Mode::Live => 0,
    }
}

fn clock(t: DateTime<Local>) -> String {
    t.format("%-H:%M").to_string()
}

fn at(unix: i64) -> String {
    Local.timestamp_opt(unix, 0).single().map(clock).unwrap_or_default()
}

fn span(min: u32) -> String {
    match (min / 60, min % 60) {
        (0, m) => t!("{} min", m),
        (h, 0) => t!("{} h", h),
        (h, m) => t!("{} h {}", h, format!("{m:02}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sidekid_proto::Running;

    fn status(left_min: u32) -> Status {
        Status {
            left_secs: left_min * 60,
            daily_limit_min: 120,
            now: Some(Running { name: "Minecraft".into(), since: 0 }),
            ..Default::default()
        }
    }

    #[test]
    fn duration_reads_as_you_say_it() {
        assert_eq!([0, 45, 60, 78, 120].map(span), ["0 min", "45 min", "1 h", "1 h 18", "2 h"]);
    }

    #[test]
    fn processes_search_and_order() {
        let g = |exe: &str, mem, title: Option<&str>, system| Group {
            exe: exe.into(),
            name: exe.into(),
            mem,
            title: title.map(Into::into),
            system,
            ..Default::default()
        };
        let all = [g("steam", 9, None, false), g("svchost", 99, None, true), g("chrome", 5, Some("YouTube"), false)];
        let names = |search, every| pick(&all, search, every).iter().map(|g| g.exe.clone()).collect::<Vec<_>>();
        assert_eq!(names("", false), ["chrome", "steam"]);
        assert_eq!(names("", true), ["chrome", "svchost", "steam"]);
        assert_eq!(names("YOUTUBE ", false), ["chrome"]);
        assert_eq!(size(2310 << 20), "2.3 GB");
        assert_eq!(size(410 << 20), "410 MB");
    }

    #[test]
    fn steps_in_the_schedule() {
        let free = DayRule { limit_min: 120, from: 0, to: DAY_END };
        assert_eq!(step_day(free, 0, 1).limit_min, 135);
        assert_eq!(step_day(DayRule { limit_min: 0, ..free }, 0, -1).limit_min, 0);
        // From nothing straight to a sensible hour, and back to nothing again.
        let bed = step_day(free, 2, -1);
        assert_eq!((bed.to, step_day(bed, 2, -1).to, step_day(bed, 2, 1).to), (1170, 1155, 1185));
        assert_eq!(step_day(DayRule { to: 22 * 60 + 45, ..free }, 2, 1).to, DAY_END);
        assert_eq!(step_day(free, 1, 1).from, 420);
        assert_eq!(step_day(DayRule { from: 300, ..free }, 1, -1).from, 0);
        // Start and end never cross.
        let tight = DayRule { limit_min: 60, from: 600, to: 630 };
        let r = step_day(tight, 1, 1);
        assert!(r.from + 30 <= r.to);
        let r = step_day(tight, 2, -1);
        assert!(r.from + 30 <= r.to);
    }

    #[test]
    fn week_figures_add_up_and_colours_stay() {
        let d = |day, apps: &[(&str, u32)]| DayStat { day, apps: apps.iter().map(|(n, s)| (n.to_string(), *s)).collect() };
        let all = [d(1, &[("Fortnite", 3600), ("Chrome", 600)]), d(2, &[("Fortnite", 60), ("Minecraft", 7200)])];
        let games = per_game(all.iter());
        assert_eq!(games[0], ("Minecraft".into(), 7200));
        assert_eq!(games[1], ("Fortnite".into(), 3660));
        assert_eq!([0, 3600, 7201, 5 * 3600].map(scale_hours), [2, 2, 4, 6]);
        let ranking: Vec<String> = games.into_iter().map(|(n, _)| n).collect();
        assert_ne!(shade("Minecraft", &ranking), shade("Fortnite", &ranking));
        assert_eq!(shade("unknown", &ranking), Color::from_rgb_u8(OTHER.0, OTHER.1, OTHER.2));
    }

    #[test]
    fn a_list_stays_the_same_as_long_as_its_rows_do() {
        let first = rows(vec![(1, "a"), (2, "b")]);
        let ticked = update(first.clone(), vec![(1, "a"), (2, "ticked")], |a, b| a.0 == b.0);
        assert!(ticked == first, "the same list, only one row changed");
        assert_eq!(first.row_data(1), Some((2, "ticked")));
        let other = update(first.clone(), vec![(1, "a"), (3, "c")], |a, b| a.0 == b.0);
        assert!(other != first);
    }

    #[test]
    fn sizes_read_as_in_finder() {
        assert_eq!([120, 48_000, 38_400_000, 3 << 30].map(size), ["120 bytes", "46 kB", "36 MB", "3.0 GB"]);
    }

    #[test]
    fn numbers_and_dates_follow_the_language() {
        assert_eq!([decimal_in("en", 2.25), decimal_in("nl", 2.25)], ["2.2", "2,2"]);
        let date = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();
        assert_eq!([date_in("en", date, false), date_in("nl", date, false)], ["28 Dec", "28/12"]);
        assert_eq!([date_in("en", date, true), date_in("nl", date, true)], ["28 Dec 2026", "28/12/2026"]);
    }

    #[test]
    fn menu_bar_shows_the_state() {
        assert_eq!(menu_bar(None), ("Off".into(), false));
        assert_eq!(menu_bar(Some(&status(42))), ("42 min".into(), false));
        assert_eq!(menu_bar(Some(&status(5))), ("5 min".into(), true));
        assert_eq!(menu_bar(Some(&status(0))), ("Time's up".into(), false));
        assert_eq!(menu_bar(Some(&Status { mode: Mode::Pause, ..status(42) })), ("Paused".into(), false));
    }
}
