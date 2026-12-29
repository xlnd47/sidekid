//! Keeps the time, records the screen while someone watches and talks to the Mac.

use crate::apps;
use crate::asks::{self, Ask, Asks};
use crate::duck::Ducker;
use sidekid_lang::{self as lang, t};
use crate::engine::{Clock, Cover, Engine};
use crate::platform::{Badge, Platform, Raw, Screen, Sound, Voice, WINDOWS_SOUNDS};
use crate::takeover::Takeover;
use crate::video::{Packet, Video};
use anyhow::{Context, Result, bail};
use chrono::{Datelike, Local, Timelike};
use sidekid_files::{Incoming, Plan, Step, Window};
use sidekid_proto::files::{Piece, Target};
use sidekid_proto::update::Update;
use sidekid_proto::{
    AppVolume, BUILD, Cursor, Game, Input, Level, Mixer, PROTO, PairCode, PcInfo, Power, Profile, Quality, Receiver, Sender, Shell, Snapshot, ToMac, ToPc,
};
use std::collections::{BTreeMap, BTreeSet};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// The name of the child and the language, next to the play time.
pub const PROFILE: &str = "profile.json";
const TICK: Duration = Duration::from_secs(1);
const SAVE_EVERY: Duration = Duration::from_secs(20);
/// The Mac sends a sign of life every two seconds.
const MAC_SILENT: Duration = Duration::from_secs(8);
/// This many frames may be on the way. More would only add delay.
const IN_FLIGHT: u32 = 3;
/// How long we wait for a slow viewer before carrying on without it.
const STALLED: Duration = Duration::from_secs(2);
/// For this long there is no new nudge that someone is watching.
const BADGE_AGAIN: Duration = Duration::from_secs(10 * 60);
const MAX_CONNECTIONS: usize = 6;
/// Connections that have not shown the code yet. Each has five seconds.
const MAX_KNOCKING: usize = 32;
/// How often the child can ring at most.
const RING_AGAIN: Duration = Duration::from_secs(8);
/// From this version on an app knows the question for more time.
const ASKING_SINCE: u16 = 3;
/// The whole pc is at least this loud when a call starts, in percent.
const AUDIBLE: u8 = 20;
const MAX_TEXT: usize = 120;
const MAX_CLIPBOARD: usize = 200_000;

pub fn clock() -> Clock {
    let now = Local::now();
    Clock {
        unix: now.timestamp(),
        day: now.num_days_from_ce(),
        weekday: now.weekday().num_days_from_monday() as usize,
        second: now.num_seconds_from_midnight() as i64,
    }
}

/// Someone who wants the picture now.
struct Viewer {
    wants: Quality,
    in_flight: u32,
    last_seen: Instant,
    /// Needs a full frame before it can (re)start.
    need_key: bool,
    out: mpsc::Sender<ToMac>,
}

impl Viewer {
    fn ready(&self) -> bool {
        self.in_flight < IN_FLIGHT
    }
}

pub struct Server {
    platform: Arc<dyn Platform>,
    engine: Mutex<Engine>,
    covered: Mutex<Option<Cover>>,
    viewers: Mutex<BTreeMap<usize, Viewer>>,
    viewers_changed: Condvar,
    connections: AtomicUsize,
    knocking: AtomicUsize,
    next_id: AtomicUsize,
    /// Which connection has taken over the pc; there can only be one.
    controller: Mutex<Option<usize>>,
    takeover: Mutex<Takeover>,
    last_badge: Mutex<Option<Instant>>,
    /// Since when we have been trying to move a game aside.
    moving_aside: Mutex<Option<Instant>>,
    /// A game was moved aside and has to come back later.
    aside: AtomicBool,
    /// The parent chose to control the game themselves.
    playing: AtomicBool,
    /// A game is in front that is not being controlled: the child is simply playing.
    child_playing: AtomicBool,
    /// All connected Macs.
    macs: Mutex<BTreeMap<usize, mpsc::Sender<ToMac>>>,
    call: Mutex<Option<Call>>,
    last_ring: Mutex<Option<Instant>>,
    asks: Mutex<Asks>,
    /// The connected apps that know the question for more time.
    can_answer: Mutex<BTreeSet<usize>>,
    /// What the child was last told about asking.
    ask_shown: Mutex<Option<Ask>>,
    /// When someone last looked at the files or the programs here.
    last_look: Mutex<Option<Instant>>,
    ducker: Mutex<Ducker>,
    info: PcInfo,
    state_file: Option<PathBuf>,
    sound_file: Option<PathBuf>,
}

/// A call belongs to one Mac. If that one goes, the microphone closes.
struct Call {
    id: usize,
    voice: Box<dyn Voice>,
    since: Instant,
    checked: bool,
}

/// What one Mac wants news about every second.
#[derive(Default)]
struct Wants {
    processes: AtomicBool,
    mixer: AtomicBool,
}

/// What belongs to one connection.
struct Client {
    id: usize,
    out: mpsc::Sender<ToMac>,
    wants: Arc<Wants>,
    noted: Option<(Instant, String)>,
    /// What is coming in from the Mac, and where it has to go.
    incoming: Option<(Incoming, Target)>,
    /// What is going to the Mac.
    outgoing: Option<(u32, Arc<Window>)>,
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Some((_, window)) = &self.outgoing {
            window.stop(&t!("the connection is gone"));
        }
    }
}

impl Client {
    fn say(&self, message: ToMac) -> Result<()> {
        Ok(self.out.send(message)?)
    }
}

impl Server {
    pub fn new(platform: Arc<dyn Platform>, info: PcInfo, state_file: Option<PathBuf>) -> Arc<Self> {
        let mut engine = state_file
            .as_ref()
            .and_then(|p| serde_json::from_slice(&std::fs::read(p).ok()?).ok())
            .unwrap_or_else(|| Engine::new(clock()));
        engine.pc_started(clock());
        platform.calm(true);
        let sound_file = state_file.as_ref().map(|p| p.with_file_name("sound.json"));
        Arc::new(Self {
            platform,
            engine: Mutex::new(engine),
            covered: Mutex::new(None),
            viewers: Mutex::default(),
            viewers_changed: Condvar::new(),
            connections: AtomicUsize::new(0),
            knocking: AtomicUsize::new(0),
            next_id: AtomicUsize::new(0),
            controller: Mutex::new(None),
            takeover: Mutex::default(),
            last_badge: Mutex::new(None),
            moving_aside: Mutex::new(None),
            aside: AtomicBool::new(false),
            playing: AtomicBool::new(false),
            child_playing: AtomicBool::new(false),
            macs: Mutex::default(),
            call: Mutex::new(None),
            last_ring: Mutex::new(None),
            asks: Mutex::default(),
            can_answer: Mutex::default(),
            ask_shown: Mutex::new(None),
            last_look: Mutex::new(None),
            ducker: Mutex::new(sound_file.as_deref().map(Ducker::load).unwrap_or_default()),
            info,
            state_file,
            sound_file,
        })
    }

    /// Starts everything and then keeps accepting connections.
    pub fn run(self: Arc<Self>, listener: TcpListener, code: PairCode) -> Result<()> {
        let me = self.clone();
        std::thread::Builder::new().name("clock".into()).spawn(move || me.keep_time())?;
        let me = self.clone();
        std::thread::Builder::new().name("screen".into()).spawn(move || me.keep_filming())?;

        let me = Arc::downgrade(&self);
        self.platform.on_ring(Box::new(move || {
            if let Some(me) = me.upgrade() {
                me.ring();
            }
        }));
        let me = Arc::downgrade(&self);
        self.platform.on_ask(Box::new(move || {
            if let Some(me) = me.upgrade() {
                me.ask();
            }
        }));

        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            // Whoever has not shown the code yet only fills these places, never those of a parent.
            if self.knocking.fetch_add(1, Ordering::SeqCst) >= MAX_KNOCKING {
                self.knocking.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            let (me, code) = (self.clone(), code.clone());
            std::thread::spawn(move || {
                let local = stream.peer_addr().is_ok_and(|a| a.ip().is_loopback());
                let line = greet(stream, &code);
                if line.is_err() {
                    // Slows down anyone trying to guess codes.
                    std::thread::sleep(Duration::from_millis(500));
                }
                me.knocking.fetch_sub(1, Ordering::SeqCst);
                let ended = line.and_then(|line| {
                    if me.connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                        me.connections.fetch_sub(1, Ordering::SeqCst);
                        bail!("too many connections");
                    }
                    let ended = me.serve(line);
                    me.connections.fetch_sub(1, Ordering::SeqCst);
                    ended
                });
                // From this pc itself it is only someone checking whether we are running.
                if let Err(e) = ended
                    && !local
                {
                    crate::log(&format!("connection closed: {e:#}"));
                }
            });
        }
        Ok(())
    }

    // ------------------------------------------------------------ Play time and blocking

    fn keep_time(&self) {
        let (mut last, mut saved) = (Instant::now(), Instant::now());
        let mut turn = 0u32;
        self.apply_cover();
        loop {
            std::thread::sleep(TICK);
            // What you do on the pc does not come off the play time. If the child just keeps playing, it does count.
            let app = if self.busy_controlling() { None } else { self.platform.active_app() };
            let step = last.elapsed().as_secs_f64();
            last = Instant::now();
            let (warning, left) = {
                let mut e = self.engine.lock().unwrap();
                (e.tick(clock(), step, app.as_deref()), e.left_secs())
            };
            self.check_asking();
            if let Some(text) = warning {
                self.platform.warn(&text);
            }
            self.platform.tray_text(&t!("{} min of play time left", left.div_ceil(60)));
            self.apply_cover();
            self.stop_blocked();
            self.check_call();
            self.show_live();
            // A program can turn up during a call; otherwise there is usually nothing to do.
            if self.talking() || turn % 5 == 0 {
                self.balance();
            }
            turn = turn.wrapping_add(1);
            if saved.elapsed() > SAVE_EVERY {
                saved = Instant::now();
                self.save();
            }
        }
    }

    fn stop_blocked(&self) {
        let blocked = self.engine.lock().unwrap().blocked();
        if blocked.is_empty() {
            return;
        }
        for exe in self.platform.running(&blocked) {
            match self.platform.end(&exe, true) {
                Ok(()) => {
                    self.platform.toast(&t!("{} is not allowed now", apps::pretty(&exe)));
                }
                Err(e) => crate::log(&format!("cannot block {exe}: {e:#}")),
            }
        }
    }

    fn save(&self) {
        let Some(path) = &self.state_file else { return };
        let Ok(json) = serde_json::to_vec(&*self.engine.lock().unwrap()) else { return };
        let tmp = path.with_extension("tmp");
        if let Err(e) = std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, path)) {
            crate::log(&format!("cannot save the play time: {e}"));
        }
    }

    fn apply_cover(&self) {
        let want = if self.controlled() { None } else { self.engine.lock().unwrap().cover() };
        let mut have = self.covered.lock().unwrap();
        if *have != want {
            *have = want;
            self.platform.cover(want);
        }
    }

    fn set_profile(&self, profile: &Profile) {
        lang::set_child(&profile.child);
        lang::select(&profile.language);
        let Some(file) = self.state_file.as_ref().map(|p| p.with_file_name(PROFILE)) else { return };
        let json = serde_json::to_vec(profile).unwrap_or_default();
        if std::fs::read(&file).ok().as_ref() != Some(&json)
            && let Err(e) = std::fs::write(&file, json)
        {
            crate::log(&format!("cannot keep the name and language: {e}"));
        }
    }

    fn change(&self, f: impl FnOnce(&mut Engine)) {
        f(&mut self.engine.lock().unwrap());
        self.apply_cover();
        self.save();
    }

    /// Tells every Mac which schedule applies now.
    fn share_schedule(&self) {
        let schedule = self.engine.lock().unwrap().schedule();
        for out in self.macs.lock().unwrap().values() {
            let _ = out.send(ToMac::Schedule(schedule));
        }
    }

    // ------------------------------------------------------------ Talking

    fn start_call(&self, client: &Client) -> Result<()> {
        let raised;
        let note = {
            let mut call = self.call.lock().unwrap();
            match &*call {
                Some(c) if c.id == client.id => return Ok(()),
                Some(_) => return client.say(ToMac::Call { on: false, note: t!("Someone else is already talking to {}.", lang::child()) }),
                None => {}
            }
            // The chime that says the microphone opens must be heard, so never start in silence.
            raised = match self.make_audible() {
                Ok(raised) => raised,
                Err(e) => {
                    crate::log(&format!("cannot turn the sound on: {e:#}"));
                    return client.say(ToMac::Call { on: false, note: t!("The sound on the PC does not start: {}.", format!("{e:#}")) });
                }
            };
            let out = client.out.clone();
            let voice = self.platform.talk(Box::new(move |frame| drop(out.send(ToMac::Voice(frame)))));
            match voice {
                Ok(voice) => {
                    // A missing microphone shows right away; whether it really picks anything up shows later.
                    let note = voice.problem().unwrap_or_default();
                    *call = Some(Call { id: client.id, voice, since: Instant::now(), checked: false });
                    note
                }
                Err(e) => {
                    crate::log(&format!("cannot start the call: {e:#}"));
                    return client.say(ToMac::Call { on: false, note: t!("The sound on the PC does not start: {}.", format!("{e:#}")) });
                }
            }
        };
        self.show_badge();
        if let Err(e) = self.platform.own_voice_full() {
            crate::log(&format!("own voice to full volume: {e:#}"));
        }
        self.balance();
        let note = if note.is_empty() { raised.unwrap_or_default() } else { note };
        client.say(ToMac::Call { on: true, note })
    }

    fn talking(&self) -> bool {
        self.call.lock().unwrap().is_some()
    }

    /// Turns the sound of the pc on if it is off or very quiet, and says so. Without sound there is no call.
    fn make_audible(&self) -> Result<Option<String>> {
        let sounds = self.platform.sounds()?;
        if !sounds.muted && percent(sounds.volume) >= AUDIBLE {
            return Ok(None);
        }
        let volume = sounds.volume.max(AUDIBLE as f32 / 100.0);
        self.platform.set_sound(None, volume, Some(false))?;
        let line = t!("The sound of the PC was off or very quiet. It is on now, at {} %, so {} can hear you.", percent(volume), lang::child());
        Ok(Some(line))
    }

    /// Hangs up if this call belongs to `id`.
    fn stop_call(&self, id: usize) -> bool {
        let ended = {
            let mut call = self.call.lock().unwrap();
            if call.as_ref().is_some_and(|c| c.id == id) { call.take() } else { None }
        };
        let was = ended.is_some();
        drop(ended);
        if was {
            self.show_badge();
            self.balance();
        }
        was
    }

    // ------------------------------------------------------------ Volumes

    /// Turns everything else down while people are talking, and back up afterwards.
    fn balance(&self) {
        let mut ducker = self.ducker.lock().unwrap();
        let talking = self.talking();
        if !talking && !ducker.busy() {
            return;
        }
        let Ok(sounds) = self.platform.sounds() else { return };
        let before = ducker.clone();
        let changes = ducker.plan(&sounds.apps, talking);
        if *ducker != before && !self.keep_sound(&ducker) && talking {
            // Not saved is not safe: then the game had better just stay loud.
            *ducker = before;
            return;
        }
        for (exe, volume) in changes {
            if let Err(e) = self.platform.set_sound(Some(&exe), volume, None) {
                crate::log(&format!("volume of {exe}: {e:#}"));
            }
        }
    }

    fn keep_sound(&self, ducker: &Ducker) -> bool {
        let Some(file) = &self.sound_file else { return true };
        ducker.save(file).inspect_err(|e| crate::log(&format!("saving the volumes: {e}"))).is_ok()
    }

    fn mixer(&self) -> Mixer {
        let ducker = self.ducker.lock().unwrap();
        let (duck, ducked) = (ducker.percent(), self.talking() && ducker.percent() < 100);
        let sounds = match self.platform.sounds() {
            Ok(sounds) => sounds,
            Err(e) => return Mixer { duck, ducked, note: t!("No volumes: {}.", e), ..Default::default() },
        };
        let mut apps: Vec<(bool, AppVolume)> = sounds
            .apps
            .iter()
            .map(|a| {
                let (game, name) = sound_name(a);
                let level = Level { percent: percent(ducker.normal(a)), muted: a.muted };
                (game, AppVolume { exe: a.exe.clone(), name, level, playing: a.playing })
            })
            .collect();
        // A fixed order: a slider must not jump while you are holding it.
        apps.sort_by_cached_key(|(game, a)| (!game, a.exe == WINDOWS_SOUNDS, a.name.to_lowercase(), a.exe.to_lowercase()));
        Mixer {
            device: sounds.device,
            master: Level { percent: percent(sounds.volume), muted: sounds.muted },
            apps: apps.into_iter().map(|(_, a)| a).collect(),
            duck,
            ducked,
            note: String::new(),
        }
    }

    fn set_volume(&self, app: &str, level: Level) -> Result<()> {
        let volume = level.percent.min(100) as f32 / 100.0;
        if app.eq_ignore_ascii_case("sidekid-pc.exe") {
            bail!("the voice of a parent cannot be turned down");
        }
        if app.is_empty() {
            if self.talking() && (level.muted || level.percent < AUDIBLE) {
                bail!("{}", t!("while you talk, the sound of the PC stays on"));
            }
            return self.platform.set_sound(None, volume, Some(level.muted));
        }
        let mut ducker = self.ducker.lock().unwrap();
        let before = ducker.clone();
        let volume = ducker.choose(app, volume, self.talking());
        if *ducker != before {
            self.keep_sound(&ducker);
        }
        self.platform.set_sound(Some(app), volume, Some(level.muted))
    }

    /// Checks after a few seconds whether the microphone really picks anything up.
    fn check_call(&self) {
        let mut call = self.call.lock().unwrap();
        let Some(c) = call.as_mut().filter(|c| !c.checked && c.since.elapsed() > Duration::from_secs(4)) else { return };
        c.checked = true;
        if let Some(note) = c.voice.problem()
            && let Some(out) = self.macs.lock().unwrap().get(&c.id)
        {
            let _ = out.send(ToMac::Call { on: true, note });
        }
    }

    /// The child clicked the icon to call home.
    fn ring(&self) {
        if self.call.lock().unwrap().is_some() {
            return;
        }
        let mut last = self.last_ring.lock().unwrap();
        if last.is_some_and(|t| t.elapsed() < RING_AGAIN) {
            return;
        }
        *last = Some(Instant::now());
        let macs = self.macs.lock().unwrap();
        let reached = macs.values().filter(|out| out.send(ToMac::Ring).is_ok()).count();
        self.platform.toast(&if reached > 0 { t!("You are calling home") } else { t!("Nobody can answer right now") });
    }

    // ------------------------------------------------------------ Asking for more time

    /// The child clicked "Can I play a bit longer?".
    fn ask(&self) {
        let (cover, left) = {
            let e = self.engine.lock().unwrap();
            (e.cover(), e.left_secs().div_ceil(60))
        };
        match cover {
            None if left > asks::FROM_MIN => {
                self.platform.toast(&t!("You still have {} minutes.", left));
                return;
            }
            None | Some(Cover::TimeUp | Cover::Night) => {}
            // A break, a lock or too early in the day: that was a choice, not the end of the play time.
            Some(_) => return,
        }
        let now = Instant::now();
        let text = {
            let mut asks = self.asks.lock().unwrap();
            match asks.state(now, true) {
                Ask::Refused => t!("Not now. You can ask again in {} min.", asks.wait_min(now)),
                Ask::Can if !self.tell_asking(true) => t!("Nobody can answer right now"),
                Ask::Can => {
                    asks.ask(now);
                    t!("Your question is on its way.")
                }
                Ask::Waiting | Ask::Nobody => t!("Your question is on its way."),
            }
        };
        self.platform.toast(&text);
        self.check_asking();
    }

    /// Tells every app that can answer. `false` if there is none.
    fn tell_asking(&self, on: bool) -> bool {
        let who = self.can_answer.lock().unwrap().clone();
        let macs = self.macs.lock().unwrap();
        macs.iter().filter(|(id, out)| who.contains(id) && out.send(ToMac::Asking(on)).is_ok()).count() > 0
    }

    /// The first answer counts. `false` if there was no question any more.
    fn answer(&self, minutes: u16) -> bool {
        if !self.asks.lock().unwrap().answer(Instant::now(), minutes > 0) {
            return false;
        }
        self.tell_asking(false);
        self.check_asking();
        if minutes > 0 {
            let minutes = minutes.min(240);
            self.change(|e| e.add_minutes(minutes as i32));
            self.platform.toast(&t!("You get {} more minutes", minutes));
        } else {
            self.platform.toast(&t!("Not now. You can ask again in {} min.", asks::PATIENCE.as_secs() / 60));
        }
        true
    }

    /// Lets a question that nobody answered go, and shows the child how it stands.
    fn check_asking(&self) {
        let now = Instant::now();
        let someone = !self.can_answer.lock().unwrap().is_empty();
        let (gave_up, state) = {
            let mut asks = self.asks.lock().unwrap();
            (asks.gave_up(now), asks.state(now, someone))
        };
        if gave_up {
            self.tell_asking(false);
        }
        if self.ask_shown.lock().unwrap().replace(state) != Some(state) {
            self.platform.asking(state);
        }
    }

    // ------------------------------------------------------------ Taking over

    fn controlled(&self) -> bool {
        self.controller.lock().unwrap().is_some()
    }

    /// Taken over, and not just looking on while the child plays.
    fn busy_controlling(&self) -> bool {
        self.controlled() && !self.child_playing.load(Ordering::SeqCst)
    }

    /// Returns whether this connection is now controlling the pc.
    fn control(&self, id: usize, on: bool) -> bool {
        {
            let mut c = self.controller.lock().unwrap();
            match (*c, on) {
                (None, true) => *c = Some(id),
                (Some(now), false) if now == id => *c = None,
                (now, _) => return now == Some(id),
            }
        }
        if !on {
            let raw = self.takeover.lock().unwrap().release();
            self.platform.inject(&raw);
            self.playing.store(false, Ordering::SeqCst);
            *self.moving_aside.lock().unwrap() = None;
        }
        self.platform.shield_access(on);
        self.apply_cover();
        if !on && self.aside.swap(false, Ordering::SeqCst) && self.covered.lock().unwrap().is_none() {
            self.platform.bring_back();
        }
        self.look_for_game();
        self.show_badge();
        self.viewers_changed.notify_all();
        on
    }

    /// The eye next to the clock: red as long as anyone at home can see, hear or touch something here.
    fn show_live(&self) {
        let watched = !self.viewers.lock().unwrap().is_empty();
        let looked = self.last_look.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(10));
        self.platform.live(watched || looked || self.controlled() || self.talking());
    }

    fn show_badge(&self) {
        self.show_live();
        let watched = !self.viewers.lock().unwrap().is_empty();
        // An open microphone is the most important thing to know.
        if self.call.lock().unwrap().is_some() {
            return self.platform.badge(Some(Badge::Talking));
        }
        self.platform.badge(match (self.controlled(), watched) {
            (true, _) => Some(Badge::Controlling),
            // A short nudge at the start, not again at every glance.
            (_, true) => {
                let mut last = self.last_badge.lock().unwrap();
                last.is_none_or(|t| t.elapsed() > BADGE_AGAIN).then(|| {
                    *last = Some(Instant::now());
                    Badge::Watching
                })
            }
            _ => None,
        });
    }

    /// Checks which game is in front while someone has taken over, and adapts to it:
    /// as long as the child is playing, everything stays as frugal as when watching.
    fn look_for_game(&self) -> Option<Game> {
        let controlled = self.controlled();
        let game = if controlled { self.platform.game_in_front() } else { None };
        let game = game.map(|name| {
            let playable = apps::playable(&name);
            Game { name, playable, playing: playable && self.playing.load(Ordering::SeqCst) }
        });
        let theirs = game.as_ref().is_some_and(|g| !g.playing);
        if self.child_playing.swap(theirs, Ordering::SeqCst) != theirs {
            self.viewers_changed.notify_all();
        }
        self.platform.calm(!controlled || theirs);
        game
    }

    /// Moves the game in front aside. `false` if there was none.
    fn game_aside(&self) -> bool {
        if self.platform.game_in_front().is_none() {
            return false;
        }
        self.platform.put_aside();
        self.aside.store(true, Ordering::SeqCst);
        *self.moving_aside.lock().unwrap() = Some(Instant::now());
        true
    }

    /// Waits until the game is really gone, so no key ever ends up in it.
    fn wait_for_desktop(&self) -> bool {
        (0..15).any(|_| {
            std::thread::sleep(Duration::from_millis(100));
            self.platform.game_in_front().is_none()
        })
    }

    /// Returns what is wrong, if anything is.
    fn input(&self, inputs: &[Input]) -> Option<String> {
        // The child is playing: nothing happens until the parent chooses what to do with the game.
        if self.platform.game_in_front().is_some_and(|g| !(apps::playable(&g) && self.playing.load(Ordering::SeqCst))) {
            return None;
        }
        let only_moves = inputs.iter().all(|i| matches!(i, Input::Move { .. }));
        if !only_moves && self.platform.admin_in_front() {
            crate::log("administrator window in front: clicks do not arrive");
            return Some(t!("Windows does not allow clicks here: a window with administrator rights is in front."));
        }
        let raw = self.takeover.lock().unwrap().translate(inputs);
        self.platform.inject(&raw);
        None
    }

    // ------------------------------------------------------------ Picture

    fn watch(&self, id: usize, wants: Option<Quality>, out: &mpsc::Sender<ToMac>) {
        let changed = {
            let mut viewers = self.viewers.lock().unwrap();
            let before = viewers.is_empty();
            match wants {
                Some(wants) => {
                    let new = || Viewer { wants, in_flight: 0, last_seen: Instant::now(), need_key: true, out: out.clone() };
                    viewers.entry(id).or_insert_with(new).wants = wants;
                }
                None => {
                    viewers.remove(&id);
                }
            }
            before != viewers.is_empty()
        };
        self.viewers_changed.notify_all();
        if changed {
            self.show_badge();
        }
    }

    /// The quality right now. While nobody has taken over or the child is still playing, it is always the most
    /// frugal one, whatever the Mac asks: watching must never get in the child's way.
    fn quality(&self, viewers: &BTreeMap<usize, Viewer>) -> Quality {
        let controller = *self.controller.lock().unwrap();
        if self.child_playing.load(Ordering::SeqCst) {
            return Quality::Look;
        }
        controller.and_then(|id| viewers.get(&id)).map_or(Quality::Look, |v| v.wants)
    }

    /// Records only while someone is watching; otherwise no capture is open.
    fn keep_filming(&self) {
        let mut last = String::new();
        loop {
            drop(self.viewers_changed.wait_while(self.viewers.lock().unwrap(), |v| v.is_empty()).unwrap());
            if let Err(e) = self.film() {
                // Happens when the resolution or full screen changes: start over.
                // The Mac gets the plain sentence, the log the error code too, and the same one only once in a row.
                let (why, full) = (e.to_string(), format!("{e:#}"));
                if last != full {
                    crate::log(&format!("no picture: {full}"));
                    last = full;
                }
                for v in self.viewers.lock().unwrap().values_mut() {
                    v.need_key = true;
                    let _ = v.out.send(ToMac::NoFrame(why.clone()));
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }

    fn film(&self) -> Result<()> {
        let mut screen: Box<dyn Screen> = self.platform.open_screen()?;
        let mut video: Option<Video> = None;
        let mut cursor = None;
        let mut asked = false;
        loop {
            let began = Instant::now();
            let (quality, someone_ready, fresh_eyes) = {
                let mut viewers = self.viewers.lock().unwrap();
                if viewers.is_empty() {
                    return Ok(());
                }
                for v in viewers.values_mut().filter(|v| !v.ready() && v.last_seen.elapsed() > STALLED) {
                    v.in_flight = 0;
                    v.need_key = true;
                }
                let ready = viewers.values().any(Viewer::ready);
                (self.quality(&viewers), ready, viewers.values().any(|v| v.need_key && v.ready()))
            };
            if !someone_ready {
                std::thread::sleep(Duration::from_millis(3));
                continue;
            }
            if self.controlled() {
                let asks = self.platform.is_shielded();
                if std::mem::replace(&mut asked, asks) != asks && asks {
                    self.tell_controller(&t!("This is a secure screen of Windows. Read it carefully before you click Yes."));
                }
                let now = self.platform.cursor();
                if cursor.replace(now) != Some(now) {
                    self.broadcast_cursor(now);
                }
            }
            let new = screen.grab(&mut |raw: &Raw| {
                if !video.as_ref().is_some_and(|v| v.fits(raw, quality)) {
                    video = Some(Video::new(raw, quality)?);
                }
                video.as_mut().context(t!("there is no video stream"))?.load(raw)
            })?;
            // If the picture stands still there is nothing to do, except for whoever has not seen anything yet.
            if (new || fresh_eyes)
                && let Some(v) = &mut video
                && let Some(packet) = v.encode(fresh_eyes)?
            {
                self.hand_out(packet);
            }
            self.pause(began, Duration::from_secs(1) / quality.fps());
        }
    }

    /// Waits for the next frame, but starts at once when someone starts watching or takes over.
    fn pause(&self, began: Instant, every: Duration) {
        let left = every.saturating_sub(began.elapsed());
        if left > Duration::from_millis(40) {
            let viewers = self.viewers.lock().unwrap();
            drop(self.viewers_changed.wait_timeout(viewers, left).unwrap());
        } else {
            std::thread::sleep(left);
        }
    }

    fn hand_out(&self, packet: Packet) {
        for v in self.viewers.lock().unwrap().values_mut() {
            if !v.ready() {
                // Misses this frame and can only join again at a full frame.
                v.need_key = true;
                continue;
            }
            if v.need_key && !packet.key {
                continue;
            }
            v.need_key = false;
            if v.in_flight == 0 {
                v.last_seen = Instant::now();
            }
            v.in_flight += 1;
            let _ = v.out.send(ToMac::Video { key: packet.key, data: packet.data.clone() });
        }
    }

    fn tell_controller(&self, note: &str) {
        let controller = *self.controller.lock().unwrap();
        if let Some(v) = controller.and_then(|id| self.viewers.lock().unwrap().get(&id).map(|v| v.out.clone())) {
            let _ = v.send(ToMac::ControlNote(note.into()));
        }
    }

    fn broadcast_cursor(&self, cursor: Cursor) {
        for v in self.viewers.lock().unwrap().values() {
            let _ = v.out.send(ToMac::Cursor(cursor));
        }
    }

    // ------------------------------------------------------------ Files

    /// A piece from the Mac. If something goes wrong, the Mac gets the reason and we clean up the half file.
    fn take_piece(&self, client: &mut Client, piece: Piece) -> Result<()> {
        let id = piece.id();
        if let Piece::Cancel { why, .. } = &piece
            && let Some((_, window)) = client.outgoing.take_if(|(o, _)| *o == id)
        {
            window.stop(why);
            return Ok(());
        }
        let result = (|| {
            let _user = self.platform.as_the_user()?;
            let result = match piece {
                Piece::Begin { bytes, to, .. } => self.receive_dir(&to, id).and_then(|dir| Incoming::new(id, bytes, dir)).map(|i| {
                    client.incoming = Some((i, to));
                    None
                }),
                // Stragglers from something that has already stopped.
                _ if client.incoming.as_ref().is_none_or(|(i, _)| i.id != id) => return Ok(None),
                Piece::Cancel { .. } => {
                    client.incoming = None;
                    return Ok(None);
                }
                piece => client.incoming.as_mut().context(t!("there is no transfer"))?.0.take(piece).map(Some),
            };
            if result.is_err() {
                client.incoming = None;
            }
            result
        })();
        match result {
            Ok(Some(Step::Ack(bytes))) => client.say(ToMac::Got { id, bytes }),
            Ok(Some(Step::Finished)) => {
                let Some((incoming, to)) = client.incoming.take() else { return Ok(()) };
                let tops = incoming.tops();
                if to == Target::Clipboard {
                    self.platform.set_clipboard_files(&tops)?;
                }
                client.say(ToMac::Stored { id, paths: tops.iter().map(|p| p.to_string_lossy().into_owned()).collect() })
            }
            Ok(_) => Ok(()),
            Err(e) => {
                crate::log(&format!("cannot receive the file: {e:#}"));
                client.say(ToMac::Piece(Piece::Cancel { id, why: format!("{e:#}") }))
            }
        }
    }

    fn receive_dir(&self, to: &Target, id: u32) -> Result<PathBuf> {
        Ok(match to {
            Target::Folder(path) if path.is_empty() => {
                self.platform.places().first().map(|p| PathBuf::from(&p.path)).context(t!("no desktop found"))?
            }
            Target::Folder(path) => {
                let dir = PathBuf::from(path);
                if !dir.is_dir() {
                    bail!("{}", t!("that folder no longer exists"));
                }
                dir
            }
            Target::Clipboard => {
                let all = std::env::temp_dir().join("Sidekid");
                // What was pasted yesterday does not need to stay around.
                for old in std::fs::read_dir(&all).into_iter().flatten().flatten() {
                    let day = Duration::from_secs(24 * 3600);
                    if old.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e > day)) {
                        let _ = std::fs::remove_dir_all(old.path());
                    }
                }
                all.join(format!("{}-{id}", clock().unix))
            }
        })
    }

    fn send_files(&self, client: &mut Client, id: u32, paths: Vec<PathBuf>) -> Result<()> {
        if let Some((_, old)) = client.outgoing.take() {
            old.stop(&t!("something else was started"));
        }
        let window = Arc::new(Window::default());
        client.outgoing = Some((id, window.clone()));
        let (out, platform) = (client.out.clone(), self.platform.clone());
        // Counting a big folder can take a while; that must not hold up the mouse or the call.
        std::thread::spawn(move || {
            let user = platform.as_the_user();
            let sent = user.as_ref().map_err(|e| anyhow::anyhow!("{e:#}")).and_then(|_| Plan::new(&paths)).inspect_err(|e| {
                let _ = out.send(ToMac::Piece(Piece::Cancel { id, why: format!("{e:#}") }));
            });
            if let Ok(plan) = sent {
                let to = Target::Folder(String::new());
                let _ = sidekid_files::send(&plan, id, to, &window, |p| Ok(out.send(ToMac::Piece(p))?));
            }
        });
        Ok(())
    }

    // ------------------------------------------------------------ Connection to a Mac

    fn serve(self: &Arc<Self>, (mut tx, mut rx, proto): (Sender, Receiver, u16)) -> Result<()> {
        rx.set_timeout(MAC_SILENT)?;
        tx.send(&ToMac::Hello { proto: PROTO, build: BUILD, pc: self.info.clone() })?;

        let (out, outbox) = mpsc::channel();
        let wants = Arc::new(Wants::default());
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let mut client =
            Client { id, out, wants: wants.clone(), noted: None, incoming: None, outgoing: None };
        client.say(ToMac::Schedule(self.engine.lock().unwrap().schedule()))?;
        self.macs.lock().unwrap().insert(id, client.out.clone());
        // An older app would not understand the question for more time, and lose the connection over it.
        if proto >= ASKING_SINCE {
            self.can_answer.lock().unwrap().insert(id);
            if self.asks.lock().unwrap().state(Instant::now(), true) == Ask::Waiting {
                client.say(ToMac::Asking(true))?;
            }
        }
        let me = self.clone();
        let writer = std::thread::spawn(move || me.write_loop(id, tx, outbox, &wants));
        let ended = self.read_loop(&mut client, &mut rx);
        self.macs.lock().unwrap().remove(&id);
        self.can_answer.lock().unwrap().remove(&id);
        self.stop_call(id);
        self.watch(client.id, None, &client.out);
        self.control(client.id, false);
        // What only arrived halfway disappears with it.
        let user = self.platform.as_the_user();
        if user.is_err() {
            // Better half a file left behind than one removed with the rights of an administrator.
            std::mem::forget(client.incoming.take());
        }
        drop(client);
        drop(user);
        let _ = writer.join();
        ended
    }

    fn read_loop(&self, client: &mut Client, rx: &mut Receiver) -> Result<()> {
        loop {
            let message = rx.recv::<ToPc>()?;
            if let Err(e) = self.handle(client, message) {
                client.say(ToMac::Note(t!("That did not work: {}", format!("{e:#}"))))?;
            }
        }
    }

    fn handle(&self, client: &mut Client, message: ToPc) -> Result<()> {
        if matches!(message, ToPc::List(_) | ToPc::Fetch { .. } | ToPc::Piece(_) | ToPc::Got { .. } | ToPc::Processes(true)) {
            *self.last_look.lock().unwrap() = Some(Instant::now());
        }
        match message {
            ToPc::Hello { .. } | ToPc::Ping => return Ok(()),
            ToPc::Seen => {
                if let Some(v) = self.viewers.lock().unwrap().get_mut(&client.id) {
                    v.in_flight = v.in_flight.saturating_sub(1);
                    v.last_seen = Instant::now();
                }
                return Ok(());
            }
            ToPc::Input(inputs) => {
                if *self.controller.lock().unwrap() != Some(client.id) {
                    return Ok(());
                }
                if let Some(note) = self.input(&inputs) {
                    let again = Duration::from_secs(2);
                    if client.noted.as_ref().is_none_or(|(t, was)| *was != note || t.elapsed() > again) {
                        client.noted = Some((Instant::now(), note.clone()));
                        client.say(ToMac::ControlNote(note))?;
                    }
                }
                return Ok(());
            }
            ToPc::Watch(wants) => return Ok(self.watch(client.id, wants, &client.out)),
            ToPc::Control(on) => {
                if self.control(client.id, on) != on {
                    client.say(ToMac::ControlNote(t!("Someone else is already controlling the PC.")))?;
                }
            }
            ToPc::Say(text) => {
                let text: String = text.trim().chars().filter(|c| !c.is_control()).take(MAX_TEXT).collect();
                if text.is_empty() {
                    return Ok(());
                }
                let now = self.platform.toast(&text);
                self.change(|e| e.said(clock(), &text));
                client.say(if now {
                    ToMac::Shown(text)
                } else {
                    ToMac::Note(t!("{} is playing in full screen. They heard a sound and will see your message when they leave the game.", lang::child()))
                })?;
            }
            // More time through the ordinary button is an answer too.
            ToPc::AddMinutes(m) if m > 0 && self.answer(m.min(240) as u16) => {}
            ToPc::AddMinutes(m) => self.change(|e| e.add_minutes(m.clamp(-240, 240))),
            ToPc::Answer(m) => {
                if !self.answer(m) {
                    return client.say(ToMac::Note(t!("That question has already been answered.")));
                }
            }
            ToPc::SetDailyLimit(m) => {
                self.change(|e| e.set_daily_limit(m));
                self.share_schedule();
            }
            ToPc::SetSchedule(schedule) => {
                self.change(|e| e.set_schedule(schedule));
                self.share_schedule();
            }
            ToPc::GetHistory => return client.say(ToMac::History(self.engine.lock().unwrap().history())),
            ToPc::Call(true) => return self.start_call(client),
            ToPc::Call(false) => {
                self.stop_call(client.id);
                return client.say(ToMac::Call { on: false, note: String::new() });
            }
            ToPc::Voice(frame) => {
                if let Some(c) = self.call.lock().unwrap().as_ref().filter(|c| c.id == client.id) {
                    c.voice.play(&frame);
                }
                return Ok(());
            }
            ToPc::Profile(profile) => {
                self.set_profile(&profile);
                return Ok(());
            }
            ToPc::Mixer(on) => {
                client.wants.mixer.store(on, Ordering::SeqCst);
                return if on { client.say(ToMac::Mixer(self.mixer())) } else { Ok(()) };
            }
            ToPc::SetVolume { app, level } => {
                self.set_volume(&app, level)?;
                return client.say(ToMac::Mixer(self.mixer()));
            }
            ToPc::SetDuck(percent) => {
                {
                    let mut ducker = self.ducker.lock().unwrap();
                    ducker.set_percent(percent);
                    self.keep_sound(&ducker);
                }
                self.balance();
                return client.say(ToMac::Mixer(self.mixer()));
            }
            ToPc::SetMode(m) => self.change(|e| e.set_mode(m)),
            ToPc::Processes(on) => {
                client.wants.processes.store(on, Ordering::SeqCst);
                if on {
                    client.say(ToMac::Processes(self.snapshot()?))?;
                }
                return Ok(());
            }
            ToPc::End { exe, force } => {
                if apps::is_system(&exe) {
                    bail!("{}", t!("{} is part of Windows and stays running", exe));
                }
                self.platform.end(&exe, force)?;
                let name = apps::pretty(&exe);
                client.say(ToMac::Note(if force { t!("{} has been stopped.", name) } else { t!("{} is closing.", name) }))?;
            }
            ToPc::Block { exe, on } => {
                if on && apps::is_system(&exe) {
                    bail!("{}", t!("{} is part of Windows and cannot be blocked", exe));
                }
                self.change(|e| e.block(&exe, on));
                let name = apps::pretty(&exe);
                client.say(ToMac::Note(if on { t!("{} is blocked.", name) } else { t!("{} is allowed again.", name) }))?;
            }
            ToPc::Power(power) => {
                self.save();
                self.platform.power(power)?;
                client.say(ToMac::Note(match power {
                    Power::Off => t!("The PC turns off in 20 seconds."),
                    Power::Restart => t!("The PC restarts in 20 seconds."),
                    Power::Sleep => t!("The PC is going to sleep."),
                }))?;
            }
            ToPc::SetClipboard(text) => {
                if text.len() > MAX_CLIPBOARD {
                    bail!("{}", t!("that is too much text for the clipboard"));
                }
                self.platform.set_clipboard(&text)?;
                return Ok(());
            }
            // What the child copied is only for whoever takes over, which is always visible.
            ToPc::GetClipboard | ToPc::FetchClipboard { .. } if *self.controller.lock().unwrap() != Some(client.id) => return Ok(()),
            ToPc::GetClipboard if !self.platform.clipboard_files().is_empty() => {
                let user = self.platform.as_the_user()?;
                let plan = Plan::new(&self.platform.clipboard_files());
                drop(user);
                let plan = plan?;
                return client.say(ToMac::ClipboardFiles { files: plan.files, bytes: plan.bytes });
            }
            ToPc::List(path) => {
                let hidden = |m: &std::fs::Metadata, n: &str| self.platform.is_hidden(m, n);
                let user = self.platform.as_the_user()?;
                let folder = sidekid_files::list(&path, self.platform.places(), hidden);
                drop(user);
                return client.say(ToMac::Folder(folder));
            }
            ToPc::Fetch { id, paths } => return self.send_files(client, id, paths.into_iter().map(PathBuf::from).collect()),
            ToPc::FetchClipboard { id } => {
                let files = self.platform.clipboard_files();
                return self.send_files(client, id, files);
            }
            ToPc::Piece(piece) => return self.take_piece(client, piece),
            ToPc::Got { id, bytes } => {
                if let Some((_, window)) = client.outgoing.as_ref().filter(|(o, _)| *o == id) {
                    window.got(bytes);
                }
                return Ok(());
            }
            ToPc::GetClipboard => {
                let text = self.platform.clipboard()?;
                if text.len() <= MAX_CLIPBOARD {
                    client.say(ToMac::Clipboard(text))?;
                }
                return Ok(());
            }
            ToPc::GetLog => return client.say(ToMac::Log(self.platform.log_text())),
            ToPc::Shortcut => {
                self.platform.put_shortcut()?;
                return client.say(ToMac::Note(t!("Call home is on the desktop of the PC.")));
            }
            ToPc::GameAside => {
                if *self.controller.lock().unwrap() == Some(client.id) {
                    self.game_aside();
                }
                return Ok(());
            }
            ToPc::Shell(what) => {
                if *self.controller.lock().unwrap() != Some(client.id) {
                    return Ok(());
                }
                let was_game = self.game_aside();
                if was_game && !self.wait_for_desktop() {
                    // `tell_game` reports that the game will not go away.
                    return Ok(());
                }
                if !(was_game && what == Shell::Desktop) {
                    self.platform.shell(what)?;
                }
                return Ok(());
            }
            ToPc::PlayGame(on) => {
                if *self.controller.lock().unwrap() == Some(client.id) {
                    self.playing.store(on, Ordering::SeqCst);
                }
                return Ok(());
            }
            ToPc::Update(update) => {
                if let Err(e) = self.update(&update) {
                    crate::log(&format!("update refused: {e:#}"));
                    return client.say(ToMac::Updating(t!("The update did not work: {}.", format!("{e:#}"))));
                }
                return client.say(ToMac::Updating(t!("The PC is installing the new version and will be right back.")));
            }
        }
        client.say(ToMac::Status(self.status()))
    }

    fn update(&self, update: &Update) -> Result<()> {
        update.check(BUILD)?;
        self.save();
        self.platform.install_update(&update.to_bytes()?)
    }

    fn status(&self) -> sidekid_proto::Status {
        let mut status = self.engine.lock().unwrap().status(clock(), &self.info.name);
        status.controlled = self.busy_controlling();
        status
    }

    fn snapshot(&self) -> Result<Snapshot> {
        let mut s = self.platform.processes()?;
        let blocked = self.engine.lock().unwrap().blocked();
        for g in &mut s.groups {
            g.system = apps::is_system(&g.exe);
            g.blocked = blocked.contains(&g.exe.to_lowercase());
            g.name = apps::pretty(&g.exe);
        }
        // Blocked programs are not running, but you must be able to allow them again.
        for exe in blocked.into_iter().filter(|b| !s.groups.iter().any(|g| g.exe.eq_ignore_ascii_case(b))).collect::<Vec<_>>() {
            s.groups.push(sidekid_proto::Group { name: apps::pretty(&exe), exe, blocked: true, ..Default::default() });
        }
        Ok(s)
    }

    /// Tells whoever is controlling which game is in front, and whether moving it aside failed.
    fn tell_game(&self, known: &mut Option<Option<Game>>, tx: &mut Sender) -> Result<()> {
        let game = self.look_for_game();
        let stuck = {
            let mut since = self.moving_aside.lock().unwrap();
            match (*since, &game) {
                (Some(_), None) => {
                    *since = None;
                    None
                }
                (Some(t), Some(g)) if t.elapsed() > Duration::from_millis(1500) => {
                    *since = None;
                    self.aside.store(false, Ordering::SeqCst);
                    Some(g.name.clone())
                }
                _ => None,
            }
        };
        if let Some(name) = stuck {
            crate::log(&format!("{name} stays in front"));
            tx.send(&ToMac::ControlNote(t!("{} will not move aside. Ask {} to close it.", name, lang::child())))?;
        }
        if known.as_ref() != Some(&game) {
            tx.send(&ToMac::Game(game.clone()))?;
            *known = Some(game);
        }
        Ok(())
    }

    fn write_loop(
        &self,
        id: usize,
        mut tx: Sender,
        outbox: mpsc::Receiver<ToMac>,
        wants: &Wants,
    ) {
        let mut due = Instant::now();
        let mut turn = 0u32;
        let mut game = None;
        let mut game_due = Instant::now();
        let mut run = || -> Result<()> {
            loop {
                if Instant::now() >= due {
                    due = Instant::now() + TICK;
                    turn += 1;
                    tx.send(&ToMac::Status(self.status()))?;
                    // Every two seconds is enough, and saves the pc some work.
                    if turn % 2 == 0 && wants.processes.load(Ordering::SeqCst) {
                        *self.last_look.lock().unwrap() = Some(Instant::now());
                        tx.send(&ToMac::Processes(self.snapshot()?))?;
                    }
                    if wants.mixer.load(Ordering::SeqCst) {
                        tx.send(&ToMac::Mixer(self.mixer()))?;
                    }
                }
                let mine = *self.controller.lock().unwrap() == Some(id);
                if mine && Instant::now() >= game_due {
                    game_due = Instant::now() + Duration::from_millis(300);
                    self.tell_game(&mut game, &mut tx)?;
                } else if !mine {
                    game = None;
                }
                let next = if mine { due.min(game_due) } else { due };
                match outbox.recv_timeout(next.saturating_duration_since(Instant::now())) {
                    Ok(message) => tx.send(&message)?,
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                }
            }
        };
        let _ = run();
        tx.close();
    }
}

/// Lets in whoever knows the code.
/// The line, and which version of the messages the app knows.
fn greet(stream: TcpStream, code: &PairCode) -> Result<(Sender, Receiver, u16)> {
    match sidekid_proto::accept(stream, code)? {
        (tx, rx, ToPc::Hello { proto, .. }) => Ok((tx, rx, proto)),
        _ => bail!("no greeting"),
    }
}

fn percent(volume: f32) -> u8 {
    (volume * 100.0).round().clamp(0.0, 100.0) as u8
}

/// Is it a game, and what is it called?
fn sound_name(a: &Sound) -> (bool, String) {
    if a.exe == WINDOWS_SOUNDS {
        return (false, t!("Windows sounds"));
    }
    let app = apps::describe(&a.exe, &a.title);
    let game = app.as_ref().is_some_and(|a| a.game);
    // Java says nothing; only the window title tells that it is Minecraft.
    (game, app.filter(|_| game).map_or_else(|| apps::pretty(&a.exe), |a| a.name))
}

/// Lets the Mac find this pc by itself on the home network.
pub fn announce(pc_name: &str, port: u16) -> Result<mdns_sd::ServiceDaemon> {
    let daemon = mdns_sd::ServiceDaemon::new()?;
    let safe: String = pc_name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let info = mdns_sd::ServiceInfo::new(sidekid_proto::SERVICE, pc_name, &format!("{safe}.local."), "", port, None)?
        .enable_addr_auto();
    daemon.register(info)?;
    Ok(daemon)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::Demo;
    use sidekid_proto::Mode;

    const HELLO: ToPc = ToPc::Hello { proto: PROTO, build: 0 };

    fn wait_for<T>(rx: &mut Receiver, mut f: impl FnMut(ToMac) -> Option<T>) -> T {
        for _ in 0..200 {
            if let Some(t) = f(rx.recv().unwrap()) {
                return t;
            }
        }
        panic!("never received");
    }

    fn start() -> (Arc<Server>, Arc<Demo>, std::net::SocketAddr, PairCode) {
        let code = PairCode::generate().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let demo = Arc::new(Demo::new());
        let server = Server::new(demo.clone(), PcInfo { name: "Test".into(), mac: None }, None);
        let (s, c) = (server.clone(), code.clone());
        std::thread::spawn(move || s.run(listener, c));
        (server, demo, addr, code)
    }

    #[test]
    fn watching_a_message_and_the_lock_work_over_the_real_line() {
        let (server, demo, addr, code) = start();
        let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        tx.send(&HELLO).unwrap();
        wait_for(&mut rx, |m| matches!(m, ToMac::Hello { proto: PROTO, .. }).then_some(()));
        assert!(server.viewers.lock().unwrap().is_empty());

        tx.send(&ToPc::Watch(Some(Quality::Sharp))).unwrap();
        let (key, data) = wait_for(&mut rx, |m| if let ToMac::Video { key, data } = m { Some((key, data)) } else { None });
        assert!(key && data.starts_with(&[0, 0, 0, 1]), "the first frame is a full one");

        tx.send(&ToPc::Say("  Dinner time!\n".into())).unwrap();
        assert_eq!(wait_for(&mut rx, |m| if let ToMac::Shown(t) = m { Some(t) } else { None }), "Dinner time!");

        tx.send(&ToPc::SetMode(Mode::Lock)).unwrap();
        wait_for(&mut rx, |m| matches!(m, ToMac::Status(s) if s.mode == Mode::Lock).then_some(()));
        assert_eq!(server.status().mode, Mode::Lock);
        assert_eq!(*server.covered.lock().unwrap(), Some(Cover::Lock));

        // Taking over lifts the lock for a while, but leaves the game alone.
        tx.send(&ToPc::Control(true)).unwrap();
        let click = |down| Input::Button { button: sidekid_proto::MouseButton::Left, down };
        let game = wait_for(&mut rx, |m| if let ToMac::Game(g) = m { Some(g) } else { None }).unwrap();
        assert_eq!((game.name.as_str(), game.playable, game.playing), ("Minecraft", true, false));
        assert_eq!(*server.covered.lock().unwrap(), None);
        assert!(!server.status().controlled, "the child is still playing, so their time runs");
        tx.send(&ToPc::Input(vec![click(true)])).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        {
            let s = demo.shown.lock().unwrap();
            assert!(s.injected.is_empty() && !s.game_aside, "clicking does nothing to the game");
        }
        tx.send(&ToPc::GameAside).unwrap();
        wait_for(&mut rx, |m| matches!(m, ToMac::Game(None)).then_some(()));
        assert!(server.status().controlled);
        tx.send(&ToPc::Input(vec![Input::Move { x: 9, y: 9 }, click(true)])).unwrap();
        tx.send(&ToPc::Ping).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(demo.shown.lock().unwrap().injected.len(), 2);

        // If the Mac drops, everything stops by itself: button released, lock back, nobody watching.
        tx.close();
        std::thread::sleep(Duration::from_millis(400));
        assert!(server.viewers.lock().unwrap().is_empty());
        assert_eq!(*server.covered.lock().unwrap(), Some(Cover::Lock));
        assert!(demo.shown.lock().unwrap().game_aside, "behind a lock the game does not come back yet");
        let last = demo.shown.lock().unwrap().injected.last().copied();
        assert_eq!(last, Some(crate::takeover::Raw::Button { button: sidekid_proto::MouseButton::Left, down: false }));
    }

    #[test]
    fn the_game_comes_back_and_a_stubborn_game_is_reported() {
        let (_server, demo, addr, code) = start();
        let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        let game = |rx: &mut Receiver| wait_for(rx, |m| if let ToMac::Game(g) = m { Some(g) } else { None });
        let note = |rx: &mut Receiver| wait_for(rx, |m| if let ToMac::ControlNote(t) = m { Some(t) } else { None });
        tx.send(&HELLO).unwrap();
        // Only watching: the game stays put, even if someone asks otherwise.
        tx.send(&ToPc::Watch(Some(Quality::Look))).unwrap();
        tx.send(&ToPc::GameAside).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(!demo.shown.lock().unwrap().game_aside);

        tx.send(&ToPc::Control(true)).unwrap();
        assert!(game(&mut rx).is_some());
        tx.send(&ToPc::GameAside).unwrap();
        assert!(game(&mut rx).is_none());
        tx.send(&ToPc::Control(false)).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(!demo.shown.lock().unwrap().game_aside, "after handing back, the game is there again");

        demo.shown.lock().unwrap().stubborn = true;
        tx.send(&ToPc::Control(true)).unwrap();
        assert!(game(&mut rx).is_some());
        tx.send(&ToPc::GameAside).unwrap();
        assert!(note(&mut rx).contains("will not move aside"));
        {
            let mut s = demo.shown.lock().unwrap();
            (s.stubborn, s.admin, s.game_aside) = (false, true, true);
        }
        assert!(game(&mut rx).is_none());
        tx.send(&ToPc::Input(vec![Input::Button { button: sidekid_proto::MouseButton::Left, down: true }])).unwrap();
        assert!(note(&mut rx).contains("administrator rights"));
        assert!(demo.shown.lock().unwrap().injected.is_empty());
    }

    #[test]
    fn the_secure_screen_is_only_shared_while_taking_over() {
        let (_server, demo, addr, code) = start();
        demo.put_aside();
        let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        tx.send(&HELLO).unwrap();
        tx.send(&ToPc::Watch(Some(Quality::Sharp))).unwrap();
        wait_for(&mut rx, |m| matches!(m, ToMac::Video { .. }).then_some(()));
        assert!(!demo.shown.lock().unwrap().shield_access, "watching is not enough");
        tx.send(&ToPc::Control(true)).unwrap();
        wait_for(&mut rx, |m| matches!(m, ToMac::Game(None)).then_some(()));
        assert!(demo.shown.lock().unwrap().shield_access);
        demo.shown.lock().unwrap().shielded = true;
        tx.send(&ToPc::Seen).unwrap();
        let note = wait_for(&mut rx, |m| if let ToMac::ControlNote(t) = m { Some(t) } else { None });
        assert!(note.contains("secure screen"));
        tx.close();
        std::thread::sleep(Duration::from_millis(500));
        assert!(!demo.shown.lock().unwrap().shield_access, "gone as soon as the connection is gone");
    }

    #[test]
    fn files_go_both_ways_over_the_real_line() {
        let (_server, demo, addr, code) = start();
        let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        tx.send(&HELLO).unwrap();
        let folder = |rx: &mut Receiver| wait_for(rx, |m| if let ToMac::Folder(f) = m { Some(f) } else { None });
        tx.send(&ToPc::List(String::new())).unwrap();
        let places = folder(&mut rx).places;
        assert_eq!(places[0].name, "Desktop");
        assert!(places.iter().any(|p| p.disk.is_some()));

        // To the pc, onto its clipboard.
        let here = std::env::temp_dir().join(format!("sidekid-mac-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&here);
        std::fs::create_dir_all(&here).unwrap();
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7) as u8).collect();
        std::fs::write(here.join("skin.png"), &data).unwrap();
        let plan = Plan::new(&[here.join("skin.png")]).unwrap();
        let window = Arc::new(Window::default());
        let (w, tx) = (window.clone(), Arc::new(Mutex::new(tx)));
        let t2 = tx.clone();
        let sending = std::thread::spawn(move || {
            sidekid_files::send(&plan, 5, Target::Clipboard, &w, |p| t2.lock().unwrap().send(&ToPc::Piece(p)))
        });
        let stored = (0..5000)
            .find_map(|_| match rx.recv::<ToMac>().unwrap() {
                ToMac::Got { id: 5, bytes } => {
                    window.got(bytes);
                    None
                }
                ToMac::Stored { id: 5, paths } => Some(paths),
                _ => None,
            })
            .unwrap();
        sending.join().unwrap().unwrap();
        assert!(std::fs::read(&stored[0]).unwrap() == data);
        assert_eq!(demo.shown.lock().unwrap().clipboard_files, [PathBuf::from(&stored[0])]);

        // And back: what is on its clipboard.
        // The clipboard is only for whoever takes over.
        tx.lock().unwrap().send(&ToPc::GetClipboard).unwrap();
        tx.lock().unwrap().send(&ToPc::Mixer(false)).unwrap();
        tx.lock().unwrap().send(&ToPc::GetLog).unwrap();
        let first = wait_for(&mut rx, |m| matches!(m, ToMac::ClipboardFiles { .. } | ToMac::Log(_)).then_some(m));
        assert!(matches!(first, ToMac::Log(_)));
        tx.lock().unwrap().send(&ToPc::Control(true)).unwrap();
        tx.lock().unwrap().send(&ToPc::GetClipboard).unwrap();
        let (files, bytes) = wait_for(&mut rx, |m| if let ToMac::ClipboardFiles { files, bytes } = m { Some((files, bytes)) } else { None });
        assert_eq!((files, bytes), (1, 3_000_000));
        tx.lock().unwrap().send(&ToPc::FetchClipboard { id: 6 }).unwrap();
        let mut incoming = None;
        let tops = (0..5000)
            .find_map(|_| {
                let ToMac::Piece(p) = rx.recv::<ToMac>().unwrap() else { return None };
                if let Piece::Begin { id, bytes, .. } = p {
                    incoming = Some(Incoming::new(id, bytes, here.join("back")).unwrap());
                    return None;
                }
                let i: &mut Incoming = incoming.as_mut().unwrap();
                match i.take(p).unwrap() {
                    Step::Ack(bytes) => tx.lock().unwrap().send(&ToPc::Got { id: 6, bytes }).unwrap(),
                    Step::Finished => return Some(i.tops()),
                    Step::Nothing => {}
                }
                None
            })
            .unwrap();
        assert!(std::fs::read(&tops[0]).unwrap() == data);

        // A folder that does not exist gives a reason, not a broken line.
        let to = Target::Folder("/does/not/exist".into());
        tx.lock().unwrap().send(&ToPc::Piece(Piece::Begin { id: 8, bytes: 1, files: 1, to })).unwrap();
        let why = wait_for(&mut rx, |m| if let ToMac::Piece(Piece::Cancel { id: 8, why }) = m { Some(why) } else { None });
        assert!(why.contains("no longer exists"));
        tx.lock().unwrap().send(&ToPc::List("/does/not/exist".into())).unwrap();
        assert!(!folder(&mut rx).note.is_empty());
    }

    #[test]
    fn windows_buttons_get_you_out_of_a_game_and_only_work_after_taking_over() {
        let (_server, demo, addr, code) = start();
        let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        tx.send(&HELLO).unwrap();
        let mut press = |what| {
            tx.send(&ToPc::Shell(what)).unwrap();
            tx.send(&ToPc::GetLog).unwrap();
            wait_for(&mut rx, |m| matches!(m, ToMac::Log(_)).then_some(()));
        };
        press(Shell::TaskManager);
        assert!(demo.shown.lock().unwrap().shell.is_empty() && !demo.shown.lock().unwrap().game_aside);
        drop(press);

        tx.send(&ToPc::Control(true)).unwrap();
        let mut press = |what| {
            tx.send(&ToPc::Shell(what)).unwrap();
            tx.send(&ToPc::GetLog).unwrap();
            wait_for(&mut rx, |m| matches!(m, ToMac::Log(_)).then_some(()));
        };
        press(Shell::TaskManager);
        {
            let s = demo.shown.lock().unwrap();
            assert!(s.game_aside && s.shell == [Shell::TaskManager]);
        }
        demo.bring_back();
        press(Shell::Desktop);
        assert_eq!(demo.shown.lock().unwrap().shell, [Shell::TaskManager], "moving the game aside is already enough");
        press(Shell::Desktop);
        assert_eq!(demo.shown.lock().unwrap().shell, [Shell::TaskManager, Shell::Desktop]);

        // A game that will not go away never gets a key.
        demo.shown.lock().unwrap().stubborn = true;
        demo.bring_back();
        press(Shell::StartMenu);
        assert!(!demo.shown.lock().unwrap().shell.contains(&Shell::StartMenu));
    }

    #[test]
    fn talking_goes_both_ways_and_the_microphone_always_closes() {
        let (_server, demo, addr, code) = start();
        let join = || {
            let (mut tx, rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
            tx.send(&HELLO).unwrap();
            (tx, rx)
        };
        let call = |rx: &mut Receiver| wait_for(rx, |m| if let ToMac::Call { on, note } = m { Some((on, note)) } else { None });
        let mic = || demo.shown.lock().unwrap().mic_open;
        let (mut tx, mut rx) = join();
        let frame: Vec<u8> = (0..sidekid_proto::VOICE_FRAME * 2).map(|i| i as u8).collect();

        // Without a call nothing arrives, and the microphone is closed.
        tx.send(&ToPc::Voice(frame.clone())).unwrap();
        wait_for(&mut rx, |m| matches!(m, ToMac::Schedule(_)).then_some(()));
        assert!(!mic());

        tx.send(&ToPc::Call(true)).unwrap();
        assert_eq!(call(&mut rx), (true, String::new()));
        assert!(mic());
        assert_eq!(demo.shown.lock().unwrap().badge, Some(Badge::Talking), "the child sees that their microphone is open");
        tx.send(&ToPc::Voice(frame.clone())).unwrap();
        assert_eq!(wait_for(&mut rx, |m| if let ToMac::Voice(v) = m { Some(v) } else { None }), frame);

        // A second Mac cannot silently listen in.
        let (mut tx2, mut rx2) = join();
        tx2.send(&ToPc::Call(true)).unwrap();
        assert!(call(&mut rx2).1.contains("Someone else"));
        tx2.send(&ToPc::Call(false)).unwrap();
        assert!(!call(&mut rx2).0);
        assert!(mic(), "only the caller can hang up");

        tx.send(&ToPc::Call(false)).unwrap();
        assert!(!call(&mut rx).0);
        assert!(!mic());

        // If the connection drops, the microphone closes by itself.
        tx.send(&ToPc::Call(true)).unwrap();
        assert!(call(&mut rx).0 && mic());
        tx.close();
        std::thread::sleep(Duration::from_millis(400));
        assert!(!mic());
    }

    #[test]
    fn the_game_gets_quieter_while_talking_and_always_comes_back() {
        let (server, demo, addr, code) = start();
        let volume = |exe: &str| demo.shown.lock().unwrap().sounds.apps.iter().find(|a| a.exe == exe).unwrap().volume;
        let close = |a: f32, b: f32| (a - b).abs() < 0.001;
        let mixer = |rx: &mut Receiver| wait_for(rx, |m| if let ToMac::Mixer(m) = m { Some(m) } else { None });
        let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        tx.send(&HELLO).unwrap();

        // The game is on top, and everything has a name you recognise.
        tx.send(&ToPc::Mixer(true)).unwrap();
        let m = mixer(&mut rx);
        let names: Vec<&str> = m.apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!((names[0], *names.last().unwrap()), ("Minecraft", "Windows sounds"));
        assert_eq!((m.master.percent, m.duck, m.ducked), (62, 20, false));

        tx.send(&ToPc::Call(true)).unwrap();
        let on = |rx: &mut Receiver| wait_for(rx, |m| if let ToMac::Call { on, note } = m { Some((on, note)) } else { None });
        assert_eq!(on(&mut rx), (true, String::new()));
        assert!(close(volume("Minecraft.Windows.exe"), 0.2) && close(volume("chrome.exe"), 0.11));
        assert!(demo.shown.lock().unwrap().own_voice_full);

        // During the call the mixer shows and changes the normal volume.
        let level = Level { percent: 50, muted: false };
        tx.send(&ToPc::SetVolume { app: "Minecraft.Windows.exe".into(), level }).unwrap();
        let m = wait_for(&mut rx, |m| if let ToMac::Mixer(m) = m { Some(m).filter(|m| m.apps[0].level == level) } else { None });
        assert!(m.ducked && m.apps.iter().any(|a| a.name == "Chrome" && a.level.percent == 55));
        assert!(close(volume("Minecraft.Windows.exe"), 0.1));
        tx.send(&ToPc::SetDuck(40)).unwrap();
        wait_for(&mut rx, |m| matches!(m, ToMac::Mixer(m) if m.duck == 40).then_some(()));
        assert!(close(volume("Minecraft.Windows.exe"), 0.2));

        // Everything comes back even if the line drops.
        tx.close();
        std::thread::sleep(Duration::from_millis(500));
        assert!(close(volume("Minecraft.Windows.exe"), 0.5) && close(volume("chrome.exe"), 0.55));
        assert!(!server.talking());

        // If the whole pc is muted, the call says so right away.
        let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        tx.send(&HELLO).unwrap();
        tx.send(&ToPc::SetVolume { app: String::new(), level: Level { percent: 30, muted: true } }).unwrap();
        assert!(mixer(&mut rx).master.muted);
        tx.send(&ToPc::Call(true)).unwrap();
        assert!(on(&mut rx).1.contains("is on now"));
        let sounds = demo.shown.lock().unwrap().sounds.clone();
        assert!(!sounds.muted && close(sounds.volume, 0.3), "a call never starts in silence");
    }

    #[test]
    fn the_child_can_call_home_and_every_parent_sees_the_same_schedule() {
        let (_server, demo, addr, code) = start();
        let join = || {
            let (mut tx, rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
            tx.send(&HELLO).unwrap();
            (tx, rx)
        };
        let (_tx_other, mut rx_other) = join();
        let (mut tx, mut rx) = join();
        for rx in [&mut rx, &mut rx_other] {
            wait_for(rx, |m| matches!(m, ToMac::Schedule(_)).then_some(()));
        }
        let ring = demo.shown.lock().unwrap().ring.clone().unwrap();
        ring();
        for rx in [&mut rx, &mut rx_other] {
            wait_for(rx, |m| matches!(m, ToMac::Ring).then_some(()));
        }

        let mut schedule = sidekid_proto::Schedule::every_day(90);
        schedule.vacation = true;
        tx.send(&ToPc::SetSchedule(schedule)).unwrap();
        for rx in [&mut rx, &mut rx_other] {
            assert_eq!(wait_for(rx, |m| if let ToMac::Schedule(s) = m { Some(s) } else { None }), schedule);
        }
        tx.send(&ToPc::GetHistory).unwrap();
        assert_eq!(wait_for(&mut rx, |m| if let ToMac::History(h) = m { Some(h) } else { None }).len(), 1);
    }

    #[test]
    fn asking_for_more_time_gets_one_answer_and_then_some_peace() {
        let (server, demo, addr, code) = start();
        let join = |proto| {
            let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
            tx.send(&ToPc::Hello { proto, build: 0 }).unwrap();
            tx.send(&ToPc::GetLog).unwrap();
            // After this the greeting has certainly been handled.
            wait_for(&mut rx, |m| matches!(m, ToMac::Log(_)).then_some(()));
            (tx, rx)
        };
        let left = || server.engine.lock().unwrap().left_secs().div_ceil(60);
        let said = || demo.shown.lock().unwrap().said.clone();
        let asking = |rx: &mut Receiver| wait_for(rx, |m| if let ToMac::Asking(on) = m { Some(on) } else { None });

        // An older app must never get this message: it would lose the connection over it.
        let (mut tx_old, mut rx_old) = join(2);
        let ask = demo.shown.lock().unwrap().ask.clone().unwrap();
        server.change(|e| e.set_daily_limit(120));
        ask();
        assert!(said().contains("120"), "too early to ask: {}", said());
        server.change(|e| e.add_minutes(-115));
        ask();
        assert_eq!((said().as_str(), left()), ("Nobody can answer right now", 5));

        let (mut tx, mut rx) = join(PROTO);
        let (mut tx_other, mut rx_other) = join(PROTO);
        ask();
        assert!(asking(&mut rx) && asking(&mut rx_other));
        assert_eq!(demo.shown.lock().unwrap().asking, Some(Ask::Waiting));
        // Whoever comes in later sees it too.
        let (mut tx_late, mut rx_late) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        tx_late.send(&HELLO).unwrap();
        assert!(asking(&mut rx_late));
        ask();
        tx.send(&ToPc::Answer(15)).unwrap();
        // Asking twice was still one question, and the other one hears that it is settled.
        assert!(!asking(&mut rx) && !asking(&mut rx_other));
        tx_other.send(&ToPc::Answer(30)).unwrap();
        wait_for(&mut rx_other, |m| matches!(m, ToMac::Note(_)).then_some(()));
        assert_eq!(left(), 20, "only the first answer counts");

        // Also when the time is over; and the ordinary button is an answer too.
        server.change(|e| e.add_minutes(-20));
        assert_eq!(*server.covered.lock().unwrap(), Some(Cover::TimeUp));
        ask();
        assert!(asking(&mut rx));
        tx.send(&ToPc::AddMinutes(15)).unwrap();
        assert!(!asking(&mut rx));
        assert_eq!((left(), *server.covered.lock().unwrap()), (15, None));

        ask();
        assert!(asking(&mut rx));
        tx.send(&ToPc::Answer(0)).unwrap();
        assert!(!asking(&mut rx));
        ask();
        assert!(said().starts_with("Not now") && left() == 15, "{}", said());
        assert_eq!(demo.shown.lock().unwrap().asking, Some(Ask::Refused));

        // A break is a choice of the parent, not something to ask about.
        server.change(|e| e.set_mode(Mode::Pause));
        demo.shown.lock().unwrap().said.clear();
        ask();
        assert_eq!(said(), "");
        tx_old.send(&ToPc::GetLog).unwrap();
        wait_for(&mut rx_old, |m| {
            assert!(!matches!(m, ToMac::Asking(_)));
            matches!(m, ToMac::Log(_)).then_some(())
        });
    }

    #[test]
    fn call_home_comes_back_when_a_parent_asks() {
        let (_server, demo, addr, code) = start();
        let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        tx.send(&HELLO).unwrap();
        tx.send(&ToPc::Shortcut).unwrap();
        let note = wait_for(&mut rx, |m| if let ToMac::Note(t) = m { Some(t) } else { None });
        assert!(note.contains("on the desktop") && demo.shown.lock().unwrap().shortcut);
    }

    #[test]
    fn the_eye_is_red_whenever_someone_is_there() {
        let (_server, demo, addr, code) = start();
        let live = |want: bool, what: &str| {
            let right = (0..40).any(|_| {
                std::thread::sleep(Duration::from_millis(50));
                demo.shown.lock().unwrap().live == want
            });
            assert!(right, "{what}");
        };
        let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        tx.send(&HELLO).unwrap();
        wait_for(&mut rx, |m| matches!(m, ToMac::Status(_)).then_some(()));
        live(false, "only being connected shows nothing of the child");
        tx.send(&ToPc::Watch(Some(Quality::Look))).unwrap();
        live(true, "watching");
        tx.send(&ToPc::Watch(None)).unwrap();
        live(false, "stopped watching");
        tx.send(&ToPc::Call(true)).unwrap();
        live(true, "talking");
        tx.send(&ToPc::Call(false)).unwrap();
        live(false, "hung up");
        tx.send(&ToPc::List(String::new())).unwrap();
        live(true, "looking at files");
    }

    #[test]
    fn you_can_only_control_a_game_without_anti_cheat() {
        for (anticheat, arrives) in [(false, true), (true, false)] {
            let (_server, demo, addr, code) = start();
            demo.shown.lock().unwrap().anticheat = anticheat;
            let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
            tx.send(&HELLO).unwrap();
            tx.send(&ToPc::Control(true)).unwrap();
            let game = wait_for(&mut rx, |m| if let ToMac::Game(g) = m { g } else { None });
            assert_eq!(game.playable, arrives);
            tx.send(&ToPc::PlayGame(true)).unwrap();
            tx.send(&ToPc::Input(vec![Input::Text("hello".into())])).unwrap();
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(!demo.shown.lock().unwrap().injected.is_empty(), arrives);
        }
    }

    /// Watches for `secs` seconds, confirms every frame, and returns the number of frames and the width of the last one.
    fn watch_for(
        decoder: &mut sidekid_codec::openh264::decoder::Decoder,
        tx: &mut Sender,
        rx: &mut Receiver,
        secs: f32,
    ) -> (u32, usize) {
        use sidekid_codec::openh264::formats::YUVSource;
        let (until, mut frames, mut width) = (Instant::now() + Duration::from_secs_f32(secs), 0, 0);
        while Instant::now() < until {
            if let ToMac::Video { data, .. } = rx.recv().unwrap() {
                if let Some(yuv) = decoder.decode(&data).unwrap() {
                    width = yuv.dimensions().0;
                }
                frames += 1;
                tx.send(&ToPc::Seen).unwrap();
            }
        }
        (frames, width)
    }

    #[test]
    fn watching_stays_frugal_even_if_the_mac_asks_for_more() {
        let (_server, demo, addr, code) = start();
        let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        tx.send(&HELLO).unwrap();
        let mut decoder = sidekid_codec::decoder().unwrap();
        tx.send(&ToPc::Watch(Some(Quality::Sharp))).unwrap();
        let (frames, width) = watch_for(&mut decoder, &mut tx, &mut rx, 3.0);
        assert!((3..=8).contains(&frames) && width <= 1280, "{frames} frames, {width} wide");
        assert!(demo.shown.lock().unwrap().calm, "the game gets priority");

        // Taking over while the child is still playing gets no more than that either.
        tx.send(&ToPc::Control(true)).unwrap();
        let (frames, width) = watch_for(&mut decoder, &mut tx, &mut rx, 2.0);
        assert!(frames <= 6 && width <= 1280, "{frames} frames, {width} wide");
        assert!(demo.shown.lock().unwrap().calm);

        // Full quality only comes once the game is aside, and afterwards it is calm again.
        tx.send(&ToPc::GameAside).unwrap();
        watch_for(&mut decoder, &mut tx, &mut rx, 0.8);
        let (frames, width) = watch_for(&mut decoder, &mut tx, &mut rx, 1.5);
        // Only watching would give 3 in this time. How many more depends on the computer that runs this test.
        assert!(frames >= 6 && width == 1920, "{frames} frames, {width} wide");
        assert!(!demo.shown.lock().unwrap().calm);
        tx.send(&ToPc::Control(false)).unwrap();
        watch_for(&mut decoder, &mut tx, &mut rx, 0.5);
        let (frames, width) = watch_for(&mut decoder, &mut tx, &mut rx, 2.0);
        assert!(frames <= 6 && width <= 1280, "{frames} frames, {width} wide");
        assert!(demo.shown.lock().unwrap().calm);
    }

    #[test]
    fn a_slow_mac_gets_no_pile_of_frames() {
        let (_server, demo, addr, code) = start();
        demo.put_aside();
        let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        tx.send(&HELLO).unwrap();
        tx.send(&ToPc::Control(true)).unwrap();
        tx.send(&ToPc::Watch(Some(Quality::Sharp))).unwrap();
        // Confirms nothing: after three frames it has to stop.
        let until = Instant::now() + Duration::from_millis(1500);
        let mut frames = 0;
        loop {
            let message = rx.recv::<ToMac>().unwrap();
            // After `STALLED` it carefully tries again. That one does not count, so look at the clock first.
            if Instant::now() >= until {
                break;
            }
            frames += matches!(message, ToMac::Video { .. }) as u32;
        }
        assert_eq!(frames, IN_FLIGHT);
    }

    #[test]
    fn closing_and_blocking_processes() {
        let (server, demo, addr, code) = start();
        let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        tx.send(&HELLO).unwrap();
        tx.send(&ToPc::Processes(true)).unwrap();
        let list = wait_for(&mut rx, |m| if let ToMac::Processes(s) = m { Some(s) } else { None });
        let find = |s: &Snapshot, exe: &str| s.groups.iter().find(|g| g.exe == exe).cloned();
        assert!(find(&list, "svchost.exe").unwrap().system);
        assert_eq!(find(&list, "chrome.exe").unwrap().name, "Chrome");

        tx.send(&ToPc::End { exe: "svchost.exe".into(), force: true }).unwrap();
        assert!(wait_for(&mut rx, |m| if let ToMac::Note(t) = m { Some(t) } else { None }).contains("part of Windows"));
        tx.send(&ToPc::Block { exe: "Chrome.exe".into(), on: true }).unwrap();
        assert!(wait_for(&mut rx, |m| if let ToMac::Note(t) = m { Some(t) } else { None }).contains("is blocked"));
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!demo.shown.lock().unwrap().running.iter().any(|e| e == "chrome.exe"));
        let gone = find(&server.snapshot().unwrap(), "chrome.exe").unwrap();
        assert!(gone.blocked && gone.count == 0);
    }

    #[test]
    fn a_fake_update_is_refused() {
        let (_server, demo, addr, code) = start();
        let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        tx.send(&HELLO).unwrap();
        let (secret, _) = sidekid_proto::update::new_key().unwrap();
        tx.send(&ToPc::Update(Update::sign(u64::MAX, b"something".to_vec(), &secret))).unwrap();
        assert!(wait_for(&mut rx, |m| if let ToMac::Updating(t) = m { Some(t) } else { None }).contains("does not accept updates"));
        assert!(demo.shown.lock().unwrap().updates.is_empty());
    }

    #[test]
    fn input_without_taking_over_does_nothing() {
        let (server, demo, addr, code) = start();
        demo.put_aside();
        let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        tx.send(&HELLO).unwrap();
        tx.send(&ToPc::Input(vec![Input::Text("no".into())])).unwrap();
        tx.send(&ToPc::Say("done".into())).unwrap();
        wait_for(&mut rx, |m| matches!(m, ToMac::Shown(_)).then_some(()));
        assert!(demo.shown.lock().unwrap().injected.is_empty());
        assert!(!server.controlled());
    }

    #[test]
    fn without_the_code_you_cannot_get_in() {
        let (server, _, addr, _) = start();
        let wrong = PairCode::generate().unwrap();
        assert!(sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &wrong).is_err());
        assert_eq!(server.status().mode, Mode::Live);
    }
}
