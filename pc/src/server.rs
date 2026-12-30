//! Keeps the time, records the screen while someone watches and talks to the Mac.

use crate::apps;
use crate::asks::{self, Ask, Asks};
use crate::away::Away;
use crate::gate::Gate;
use crate::duck::Ducker;
use sidekid_away::{Rang, Told};
use sidekid_lang::{self as lang, t};
use crate::engine::{Clock, Cover, Engine};
use crate::platform::{Badge, Platform, Raw, Screen, Sound, Voice, WINDOWS_SOUNDS};
use crate::takeover::Takeover;
use crate::video::{Packet, Video};
use anyhow::{Context, Result, bail};
use chrono::{Datelike, Local, Timelike};
use sidekid_files::{Incoming, Plan, Step, Window};
use sidekid_voice::packed::{Packer, Unpacker};
use sidekid_proto::files::{Piece, Target};
use sidekid_proto::update::Update;
use sidekid_proto::{
    AppVolume, BUILD, Bell, Cursor, Game, Input, Level, Mixer, PROTO, PairCode, PcInfo, Power, Profile, Quality, Receiver, Sender, Shell, Snapshot, ToMac, ToPc,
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
/// From outside the house, on top of that: nobody there can take the place of a parent at home.
const MAX_GUESTS: usize = 4;
/// The line to the guide can come and go all day. The log does not need to know every time.
const DOOR_NEWS: Duration = Duration::from_secs(10 * 60);
/// Connections that have not shown the code yet. Each has five seconds.
const MAX_KNOCKING: usize = 32;
/// How often the child can ring at most.
const RING_AGAIN: Duration = Duration::from_secs(8);
/// This long a call home waits for an answer.
const RING_FOR: Duration = Duration::from_secs(40);
/// From this version on an app hears when that is over.
const RINGING_SINCE: u16 = 5;
/// From this version on an app knows the question for more time.
const ASKING_SINCE: u16 = 3;
/// And from this one on it knows that you can come in from afar.
const AWAY_SINCE: u16 = 4;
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

/// The child is calling home, and nobody has answered yet.
struct Calling {
    since: Instant,
    /// The phones that Apple still has to say something about. Whatever is said about others does not count.
    asked: Vec<Bell>,
    /// Somewhere it is ringing for sure.
    heard: bool,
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
    calling: Mutex<Option<Calling>>,
    /// The connected apps that know `Ringing`.
    hears_ringing: Mutex<BTreeSet<usize>>,
    asks: Mutex<Asks>,
    /// The connected apps that know the question for more time.
    can_answer: Mutex<BTreeSet<usize>>,
    away: Mutex<Away>,
    /// The way in from outside, as long as it is open.
    door: Mutex<Option<Gate>>,
    door_online: AtomicBool,
    door_logged: Mutex<Option<Instant>>,
    /// What the apps at home think about room for a new device.
    letting_in: AtomicBool,
    /// Who is here from afar now: the device, its connection, and how to hang up.
    guests: Mutex<Vec<(sidekid_proto::DeviceId, usize, TcpStream)>>,
    /// Who is here at home, and how to hang up.
    visitors: Mutex<Vec<(usize, TcpStream)>>,
    /// Every connection gets a number of its own. The port on the other side is not one: two addresses can use the same.
    next_place: AtomicUsize,
    /// Making a new code is one thing at a time.
    renewing: Mutex<()>,
    /// The pairing code. `None` until we start.
    code: Mutex<Option<PairCode>>,
    me: std::sync::Weak<Server>,
    /// The apps at home that want to know how the door stands.
    at_home: Mutex<BTreeSet<usize>>,
    /// What the child was last told about asking.
    ask_shown: Mutex<Option<Ask>>,
    /// When someone last looked at the files or the programs here.
    last_look: Mutex<Option<Instant>>,
    ducker: Mutex<Ducker>,
    info: PcInfo,
    state_file: Option<PathBuf>,
    sound_file: Option<PathBuf>,
    away_file: Option<PathBuf>,
}

/// A call belongs to one Mac. If that one goes, the microphone closes.
struct Call {
    id: usize,
    voice: Box<dyn Voice>,
    since: Instant,
    checked: bool,
    /// Makes the small audio of someone from afar whole again.
    small: Option<Unpacker>,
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
    /// From outside the house: then not everything is allowed.
    from_afar: bool,
    /// Which connection this is, see `visitors`.
    place: usize,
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
        let away_file = state_file.as_ref().map(|p| p.with_file_name("away.json"));
        Arc::new_cyclic(|me| Self {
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
            calling: Mutex::new(None),
            hears_ringing: Mutex::default(),
            asks: Mutex::default(),
            can_answer: Mutex::default(),
            away: Mutex::new(away_file.as_deref().map(Away::load).unwrap_or_default()),
            door: Mutex::new(None),
            door_online: AtomicBool::new(false),
            door_logged: Mutex::default(),
            letting_in: AtomicBool::new(false),
            guests: Mutex::default(),
            visitors: Mutex::default(),
            next_place: AtomicUsize::new(0),
            renewing: Mutex::new(()),
            code: Mutex::new(None),
            me: me.clone(),
            at_home: Mutex::default(),
            away_file,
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
        *self.code.lock().unwrap() = Some(code);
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

        self.move_door();

        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            // Whoever has not shown the code yet only fills these places, never those of a parent.
            if self.knocking.fetch_add(1, Ordering::SeqCst) >= MAX_KNOCKING {
                self.knocking.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            let me = self.clone();
            let Some(code) = self.code.lock().unwrap().clone() else { continue };
            std::thread::spawn(move || {
                let (place, hang_up) = (me.next_place.fetch_add(1, Ordering::SeqCst), stream.try_clone());
                let local = stream.peer_addr().is_ok_and(|a| a.ip().is_loopback());
                let line = greet(stream, &code);
                if line.is_err() {
                    // Slows down anyone trying to guess codes.
                    std::thread::sleep(Duration::from_millis(500));
                }
                me.knocking.fetch_sub(1, Ordering::SeqCst);
                let ended = line.and_then(|line| {
                    // Whoever we could not hang up on does not get in.
                    let hang_up = hang_up?;
                    if me.connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                        me.connections.fetch_sub(1, Ordering::SeqCst);
                        bail!("too many connections");
                    }
                    me.visitors.lock().unwrap().push((place, hang_up));
                    // On the list first, and only then: is this still the code? Whoever comes in with the old one just when it
                    // changes is seen either here or there.
                    let still = me.code.lock().unwrap().as_ref() == Some(&code);
                    let ended = if still { me.serve(line, false, place) } else { Err(anyhow::anyhow!("the pairing code just changed")) };
                    me.visitors.lock().unwrap().retain(|v| v.0 != place);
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
            if self.calling.lock().unwrap().as_ref().is_some_and(|c| c.since.elapsed() > RING_FOR) {
                self.stop_ringing();
            }
            // The time to add a phone runs out by itself.
            if self.letting_in.load(Ordering::SeqCst) && !self.away.lock().unwrap().letting_in() {
                self.tell_away();
            }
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
            let mut small = if client.from_afar { Packer::new() } else { None };
            let send = move |frame: Vec<u8>| {
                let _ = match &mut small {
                    Some(packer) => packer.pack(&frame).map_or(Ok(()), |f| out.send(ToMac::SmallVoice(f))),
                    None => out.send(ToMac::Voice(frame)),
                };
            };
            let voice = self.platform.talk(Box::new(send));
            match voice {
                Ok(voice) => {
                    // A missing microphone shows right away; whether it really picks anything up shows later.
                    let note = voice.problem().unwrap_or_default();
                    *call = Some(Call { id: client.id, voice, since: Instant::now(), checked: false, small: None });
                    note
                }
                Err(e) => {
                    crate::log(&format!("cannot start the call: {e:#}"));
                    return client.say(ToMac::Call { on: false, note: t!("The sound on the PC does not start: {}.", format!("{e:#}")) });
                }
            }
        };
        self.stop_ringing();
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
        // Whoever comes in from here on hears it in the greeting. Clicking again does not make it last longer: the phones stop
        // by themselves, and only a new round lets them ring again.
        let mut bells = self.away.lock().unwrap().bells();
        match &mut *self.calling.lock().unwrap() {
            Some(_) => bells.clear(),
            calling => *calling = Some(Calling { since: Instant::now(), asked: bells.clone(), heard: false }),
        }
        let here = {
            let hears = self.hears_ringing.lock().unwrap().clone();
            let macs = self.macs.lock().unwrap();
            macs.iter().filter(|(id, out)| out.send(if hears.contains(id) { ToMac::Ringing(true) } else { ToMac::Ring }).is_ok()).count()
        };
        // First this: the answers about the phones can be here before we are done.
        if let Some(c) = &mut *self.calling.lock().unwrap() {
            c.heard |= here > 0;
        }
        let lost: Vec<Bell> = {
            let door = self.door.lock().unwrap();
            bells.into_iter().filter(|b| !door.as_ref().is_some_and(|d| d.ring(b.clone()))).collect()
        };
        let anyone = self.how_it_goes(|c| c.asked.retain(|b| !lost.contains(b)));
        if anyone {
            self.platform.toast(&t!("You are calling home"));
        }
    }

    /// There is news about the call home. If that was the last hope, the child hears it and this gives `false`.
    fn how_it_goes(&self, news: impl FnOnce(&mut Calling)) -> bool {
        let anyone = {
            let mut calling = self.calling.lock().unwrap();
            let Some(c) = &mut *calling else { return false };
            news(c);
            !c.asked.is_empty() || c.heard
        };
        if !anyone {
            self.stop_ringing();
            self.platform.toast(&t!("Nobody can answer right now"));
        }
        anyone
    }

    /// Someone answered, or nobody did for too long.
    fn stop_ringing(&self) {
        if self.calling.lock().unwrap().take().is_none() {
            return;
        }
        let hears = self.hears_ringing.lock().unwrap().clone();
        for (_, out) in self.macs.lock().unwrap().iter().filter(|(id, _)| hears.contains(id)) {
            let _ = out.send(ToMac::Ringing(false));
        }
    }

    fn told_from_afar(&self, bell: &Bell, how: Rang) {
        // The part for outside may be in the wrong hands. It only gets to answer, and once.
        let asked = self.calling.lock().unwrap().as_mut().is_some_and(|c| c.asked.contains(bell));
        if !asked {
            return;
        }
        match how {
            Rang::Yes => crate::log("a phone rings"),
            Rang::Gone => {
                crate::log("a phone can no longer ring; that comes back when Sidekid is opened there");
                let kept = self.change_away(|a| {
                    a.drop_bell(bell);
                    Ok(())
                });
                if let Err(e) = kept {
                    crate::log(&format!("{e:#}"));
                }
            }
            Rang::NoBell => crate::log("no phone rings: this guide has no key of Apple"),
            Rang::No => crate::log("no phone rings: the guide or Apple did not answer"),
        }
        self.how_it_goes(|c| {
            c.asked.retain(|b| b != bell);
            c.heard |= how == Rang::Yes;
        });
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

    // ------------------------------------------------------------ From outside the house

    /// Someone came in through the door. They still have to show that they were introduced at home.
    fn welcome_from_afar(self: Arc<Self>, stream: TcpStream) {
        std::thread::spawn(move || {
            let place = self.next_place.fetch_add(1, Ordering::SeqCst);
            let Ok(hang_up) = stream.try_clone() else { return };
            let line = sidekid_proto::accept_from_afar::<ToPc>(stream, |id| self.away.lock().unwrap().find(id));
            let Ok((tx, rx, ToPc::Hello { proto, .. }, id)) = line else { return };
            {
                // First on the list of guests, and only then: are you still welcome? Whoever is removed in between is seen
                // either here or there.
                let mut guests = self.guests.lock().unwrap();
                // One line per phone. The new one counts, because the old one usually just dropped.
                for (_, _, old) in guests.extract_if(.., |g| g.0 == id) {
                    let _ = old.shutdown(std::net::Shutdown::Both);
                }
                if guests.len() >= MAX_GUESTS {
                    return drop(hang_up.shutdown(std::net::Shutdown::Both));
                }
                guests.push((id, place, hang_up));
            }
            {
                let mut away = self.away.lock().unwrap();
                if away.find(&id).is_none() {
                    drop(away);
                    self.show_out(&id);
                    return self.guests.lock().unwrap().retain(|g| g.1 != place);
                }
                if away.seen(&id, clock().unix)
                    && let Err(e) = self.keep_away(&away)
                {
                    crate::log(&format!("{e:#}"));
                }
            }
            self.tell_away();
            let ended = self.serve((tx, rx, proto), true, place);
            self.guests.lock().unwrap().retain(|g| g.1 != place);
            if let Err(e) = ended {
                crate::log(&format!("connection from afar closed: {e:#}"));
            }
        });
    }

    /// Changes who may come in. Whoever asked for it hears when it could not be kept.
    fn change_away<T>(&self, f: impl FnOnce(&mut Away) -> Result<T>) -> Result<T> {
        let mut away = self.away.lock().unwrap();
        let done = f(&mut away)?;
        // Still under the lock, so an older list never lands after a newer one.
        let kept = self.keep_away(&away);
        drop(away);
        kept.map(|()| done)
    }

    fn keep_away(&self, away: &Away) -> Result<()> {
        self.away_file.as_deref().map_or(Ok(()), |path| away.save(path))
    }

    /// Closes the old door, and opens a new one if there is anyone to open it for.
    fn move_door(&self) {
        let mut door = self.door.lock().unwrap();
        *door = None;
        self.door_online.store(false, Ordering::SeqCst);
        let Some(new) = self.away.lock().unwrap().door() else { return };
        let (me, also_me) = (self.me.clone(), self.me.clone());
        let come = move |line| {
            if let Some(me) = me.upgrade() {
                me.welcome_from_afar(line);
            }
        };
        let tell = move |told| {
            let Some(me) = also_me.upgrade() else { return };
            let online = match told {
                Told::Online(online) => online,
                Told::Rang(bell, how) => return me.told_from_afar(&bell, how),
            };
            if me.door_online.swap(online, Ordering::SeqCst) != online {
                let mut logged = me.door_logged.lock().unwrap();
                if logged.is_none_or(|t| t.elapsed() > DOOR_NEWS) {
                    *logged = Some(Instant::now());
                    crate::log(if online { "reachable from afar" } else { "no longer reachable from afar" });
                }
                drop(logged);
                me.tell_away();
            }
        };
        *door = Some(Gate::open(self.platform.clone(), new, come, tell));
    }

    /// Someone was added or removed. The others do not notice anything of it.
    fn new_list(&self) {
        let allowed = self.away.lock().unwrap().allowed();
        let open = {
            let door = self.door.lock().unwrap();
            door.as_ref().filter(|_| !allowed.is_empty()).map(|d| d.allow(allowed)).is_some()
        };
        if !open {
            self.move_door();
        }
    }

    fn tell_away(&self) {
        let shown = self.away.lock().unwrap().shown(self.door_online.load(Ordering::SeqCst));
        self.letting_in.store(shown.letting_in, Ordering::SeqCst);
        self.tell_home(&ToMac::Away(shown));
    }

    fn tell_home(&self, message: &ToMac) {
        let who = self.at_home.lock().unwrap().clone();
        for (_, out) in self.macs.lock().unwrap().iter().filter(|(id, _)| who.contains(id)) {
            let _ = out.send(message.clone());
        }
    }

    /// Hangs up on everyone who is here from afar.
    fn everyone_out(&self) {
        for (_, _, stream) in self.guests.lock().unwrap().iter() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    }

    fn show_out(&self, id: &sidekid_proto::DeviceId) {
        for (_, _, stream) in self.guests.lock().unwrap().iter().filter(|g| g.0 == *id) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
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

    fn serve(self: &Arc<Self>, (mut tx, mut rx, proto): (Sender, Receiver, u16), from_afar: bool, place: usize) -> Result<()> {
        rx.set_timeout(MAC_SILENT)?;
        tx.send(&ToMac::Hello { proto: PROTO, build: BUILD, pc: self.info.clone() })?;

        let (out, outbox) = mpsc::channel();
        let wants = Arc::new(Wants::default());
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let mut client =
            Client { id, out, wants: wants.clone(), noted: None, incoming: None, outgoing: None, from_afar, place };
        if !from_afar {
            client.say(ToMac::Schedule(self.engine.lock().unwrap().schedule()))?;
        }
        self.macs.lock().unwrap().insert(id, client.out.clone());
        // An older app would not understand the question for more time, and lose the connection over it.
        if proto >= ASKING_SINCE {
            self.can_answer.lock().unwrap().insert(id);
            if self.asks.lock().unwrap().state(Instant::now(), true) == Ask::Waiting {
                client.say(ToMac::Asking(true))?;
            }
        }
        if proto >= RINGING_SINCE {
            self.hears_ringing.lock().unwrap().insert(id);
            // Also when it is not: a phone that was woken for it may be too late.
            client.say(ToMac::Ringing(self.calling.lock().unwrap().is_some()))?;
        }
        if proto >= AWAY_SINCE && !from_afar {
            self.at_home.lock().unwrap().insert(id);
            client.say(ToMac::Away(self.away.lock().unwrap().shown(self.door_online.load(Ordering::SeqCst))))?;
        }
        let me = self.clone();
        let writer = std::thread::spawn(move || me.write_loop(id, tx, outbox, &wants));
        let ended = self.read_loop(&mut client, &mut rx);
        self.macs.lock().unwrap().remove(&id);
        self.can_answer.lock().unwrap().remove(&id);
        self.hears_ringing.lock().unwrap().remove(&id);
        self.at_home.lock().unwrap().remove(&id);
        if self.away.lock().unwrap().gone(id) {
            self.tell_away();
        }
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
        if client.from_afar && !message.works_from_afar() {
            return client.say(ToMac::Note(t!("That only works at home.")));
        }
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
            ToPc::SetAway(guide) => {
                let changed = self.change_away(|a| a.set_guide(guide));
                // Everyone from before is out, also when it could not be kept.
                self.move_door();
                self.everyone_out();
                self.tell_away();
                return changed;
            }
            ToPc::LetIn => {
                self.away.lock().unwrap().let_in();
                self.tell_away();
                return Ok(());
            }
            ToPc::Introduce { name, offer, line } => {
                let (id, answer) = self.away.lock().unwrap().introduce(client.id, &name, &offer, line)?;
                let said = client.say(ToMac::Introduced { id, answer });
                self.tell_away();
                return said;
            }
            ToPc::Welcome(id) => {
                let (to, pc, guide) = self.change_away(|a| a.welcome(&id))?;
                if let Some(out) = self.macs.lock().unwrap().get(&to) {
                    let _ = out.send(ToMac::Welcomed { pc, guide });
                }
                self.new_list();
                self.tell_away();
                let name = self.away.lock().unwrap().name(&id);
                crate::log(&format!("may come in from afar from now on: {name}"));
                self.tell_home(&ToMac::Note(t!("{} can now also reach the PC from outside the house.", name)));
                return Ok(());
            }
            ToPc::NewCode => {
                let _alone = self.renewing.lock().unwrap();
                let new = PairCode::generate()?;
                // First nobody from outside any more, also after a restart. If that cannot be kept, we stop here and the one who
                // asked hears it: rather too few that get in than one too many.
                let emptied = self.change_away(|a| {
                    a.start_over();
                    Ok(())
                });
                self.move_door();
                self.everyone_out();
                self.tell_away();
                emptied?;
                self.platform.keep_code(&new)?;
                *self.code.lock().unwrap() = Some(new.clone());
                // Everyone else at home has the old one, or got in with it.
                for (_, stream) in self.visitors.lock().unwrap().iter().filter(|v| v.0 != client.place) {
                    let _ = stream.shutdown(std::net::Shutdown::Both);
                }
                crate::log("there is a new pairing code");
                // The answer comes last, so nothing is left halfway when this line just broke.
                return client.say(ToMac::NewCode(new.to_string()));
            }
            ToPc::Bell { id, bell } => {
                let itself = self.guests.lock().unwrap().iter().any(|g| g.0 == id && g.1 == client.place);
                if client.from_afar && !itself {
                    return client.say(ToMac::Note(t!("That only works at home.")));
                }
                if bell.as_ref().is_some_and(|b| !b.is_right()) {
                    bail!("a strange bell");
                }
                let mut away = self.away.lock().unwrap();
                if away.set_bell(&id, bell) {
                    crate::log(&format!("how it can ring changed: {}", away.name(&id)));
                    return self.keep_away(&away);
                }
                return Ok(());
            }
            ToPc::Forget(id) => {
                let name = self.away.lock().unwrap().name(&id);
                let changed = self.change_away(|a| {
                    a.forget(&id);
                    Ok(())
                });
                // It may be connected right now.
                self.show_out(&id);
                self.new_list();
                self.tell_away();
                crate::log(&format!("may no longer come in from afar: {name}"));
                return changed;
            }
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
            ToPc::SmallVoice(small) => {
                if let Some(c) = self.call.lock().unwrap().as_mut().filter(|c| c.id == client.id) {
                    if c.small.is_none() {
                        c.small = Unpacker::new();
                    }
                    if let Some(frame) = c.small.as_mut().and_then(|u| u.unpack(&small)) {
                        c.voice.play(&frame);
                    }
                }
                return Ok(());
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
        let (server, demo, addr, code) = start();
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
            wait_for(rx, |m| (m == ToMac::Ringing(true)).then_some(()));
        }
        // Clicking again does not make it last longer.
        let since = || server.calling.lock().unwrap().as_ref().map(|c| c.since);
        let first = since();
        *server.last_ring.lock().unwrap() = None;
        ring();
        assert!(first.is_some() && since() == first);
        // Someone who comes in while it rings hears it too, and it stops everywhere as soon as someone answers.
        let (_tx_late, mut rx_late) = join();
        wait_for(&mut rx_late, |m| (m == ToMac::Ringing(true)).then_some(()));
        tx.send(&ToPc::Call(true)).unwrap();
        for rx in [&mut rx_other, &mut rx_late] {
            wait_for(rx, |m| (m == ToMac::Ringing(false)).then_some(()));
        }
        tx.send(&ToPc::Call(false)).unwrap();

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
    fn an_older_app_hears_the_ring_it_knows_and_nothing_else() {
        let (_server, demo, addr, code) = start();
        let ring = loop {
            if let Some(ring) = demo.shown.lock().unwrap().ring.clone() {
                break ring;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        ring();
        assert_eq!(demo.shown.lock().unwrap().said, "Nobody can answer right now");
        std::thread::sleep(RING_AGAIN);
        let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        tx.send(&ToPc::Hello { proto: 4, build: 0 }).unwrap();
        wait_for(&mut rx, |m| matches!(m, ToMac::Away(_)).then_some(()));
        ring();
        wait_for(&mut rx, |m| {
            assert!(!matches!(m, ToMac::Ringing(_)), "it would lose the connection over that");
            matches!(m, ToMac::Ring).then_some(())
        });
        assert_eq!(demo.shown.lock().unwrap().said, "You are calling home");
    }

    /// The whole story: at home it is turned on, the phone introduces itself, goes out, comes in from afar by way of a real
    /// guide, may do some things and not others, and is out as soon as the parent takes it off the list.
    #[test]
    fn a_phone_that_was_at_home_gets_in_from_outside_the_house() {
        use sidekid_phone::{News, Phone, Start};
        let road = tokio::runtime::Runtime::new().unwrap();
        let token = sidekid_guide::new_token().unwrap();
        let (apple, mut asked_apple) = road.block_on(sidekid_guide::fake::phones());
        let open = road.block_on(sidekid_guide::open("127.0.0.1:0".parse().unwrap(), &[token.clone()], Some(apple))).unwrap();
        let guide = sidekid_proto::Guide { url: format!("http://{}", open.at()), token };

        let (server, demo, addr, code) = start();
        let away = |rx: &mut Receiver, f: &dyn Fn(&sidekid_proto::Away) -> bool| {
            wait_for(rx, |m| if let ToMac::Away(a) = m { f(&a).then_some(a) } else { None })
        };
        let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        tx.send(&HELLO).unwrap();
        away(&mut rx, &|a| a.guide.is_empty() && a.devices.is_empty());
        tx.send(&ToPc::SetAway(Some(guide.clone()))).unwrap();
        away(&mut rx, &|a| a.guide == guide.url);
        // The parent at home stays on the line, like the real app does.
        let tx = Arc::new(Mutex::new(tx));
        let alive = Arc::downgrade(&tx);
        std::thread::spawn(move || {
            while let Some(tx) = alive.upgrade() {
                let _ = tx.lock().unwrap().send(&ToPc::Ping);
                drop(tx);
                std::thread::sleep(Duration::from_secs(1));
            }
        });

        let begin = |road: Option<String>| {
            let (tell, news) = mpsc::channel();
            let tell = Mutex::new(tell);
            let start = Start { code: code.clone(), road, name: "My phone".into(), roundabout: true };
            (Phone::start(start, move |n| drop(tell.lock().unwrap().send(n))), news)
        };
        fn hear<T>(news: &mpsc::Receiver<News>, mut f: impl FnMut(News) -> Option<T>) -> T {
            let end = Instant::now() + Duration::from_secs(25);
            loop {
                let left = end.saturating_duration_since(Instant::now());
                if let Some(t) = f(news.recv_timeout(left).expect("nothing more")) {
                    return t;
                }
            }
        }
        // At home, without doing anything for it.
        let (phone, news) = begin(None);
        let bell = |last: u8| sidekid_proto::Bell { token: [vec![0; 31], vec![last]].concat(), sandbox: true };
        phone.bell(Some(bell(1)));
        phone.try_address(&addr.to_string());
        assert!(!hear(&news, |n| if let News::Connected { far, .. } = n { Some(far) } else { None }));
        let code_of = |news: &mpsc::Receiver<News>| hear(news, |n| if let News::Check { code } = n { Some(code).filter(|c| !c.is_empty()) } else { None });
        let on_phone = code_of(&news);
        // Another phone in the house is looking as well. The parent chooses the one with the same code on its screen.
        let (other, other_news) = begin(None);
        other.try_address(&addr.to_string());
        let on_other = code_of(&other_news);
        let shown = away(&mut rx, &|a| a.waiting.len() == 2);
        assert!(shown.devices.is_empty() && !shown.online, "nobody is in yet");
        let mine = shown.waiting.iter().find(|w| w.check == on_phone).unwrap();
        assert!(shown.waiting.iter().any(|w| w.check == on_other) && on_phone != on_other);
        tx.lock().unwrap().send(&ToPc::Welcome(mine.id)).unwrap();
        let kept = hear(&news, |n| if let News::Keep { road } = n { Some(road) } else { None });
        // The other one hears that it is over, and gets nothing.
        hear(&other_news, |n| match n {
            News::Keep { .. } => panic!("the wrong phone is in"),
            News::Check { code } => code.is_empty().then_some(()),
            _ => None,
        });
        // The pc also knows right away how it can ring.
        let until = |done: &dyn Fn() -> bool, what: &str| {
            let end = Instant::now() + Duration::from_secs(20);
            while !done() {
                assert!(Instant::now() < end, "{what}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        until(&|| server.away.lock().unwrap().bells() == [bell(1)], "no bell");
        drop((phone, other));
        let shown = away(&mut rx, &|a| a.online && a.devices.len() == 1);
        assert!(!shown.letting_in, "one at a time");
        assert_eq!((shown.devices[0].name.as_str(), shown.devices[0].last_seen), ("My phone", 0));

        // Outside the house: no address, only what was kept.
        let left = || server.engine.lock().unwrap().left_secs().div_ceil(60);
        // And on a strange Wi-Fi, where someone pretends to be the pc and then keeps us waiting.
        let pretends = TcpListener::bind("127.0.0.1:0").unwrap();
        let (phone, news) = begin(Some(kept.clone()));
        let asked = Instant::now();
        phone.try_address(&pretends.local_addr().unwrap().to_string());
        assert!(hear(&news, |n| if let News::Connected { far, .. } = n { Some(far) } else { None }), "from afar");
        assert!(asked.elapsed() < Duration::from_secs(7), "held up for {:?}", asked.elapsed());
        hear(&news, |n| matches!(n, News::Status { .. }).then_some(()));
        // Longer than the pc waits for a sign of life.
        let stay = Instant::now();
        while stay.elapsed() < MAC_SILENT + Duration::from_secs(4) {
            match news.recv_timeout(Duration::from_secs(2)).expect("no more news") {
                News::Searching { why } => panic!("lost after {:?}: {why}", stay.elapsed()),
                _ => {}
            }
        }
        let before = left();
        phone.add_minutes(15);
        let end = Instant::now() + Duration::from_secs(5);
        while left() < before + 14 {
            assert!(Instant::now() < end, "the time does not change");
            std::thread::sleep(Duration::from_millis(20));
        }
        away(&mut rx, &|a| a.devices[0].last_seen > 0);
        // From afar it can say that it got another number.
        phone.bell(Some(bell(2)));
        until(&|| server.away.lock().unwrap().bells() == [bell(2)], "still the old bell");
        drop(phone);

        // Sidekid is closed on the phone, and the child calls home. Apple makes it ring, it looks whether that is right, and
        // when someone answers it is over everywhere.
        until(&|| server.guests.lock().unwrap().is_empty(), "the phone is still here");
        let ring = demo.shown.lock().unwrap().ring.clone().unwrap();
        ring();
        assert_eq!(asked_apple.blocking_recv().unwrap().path, format!("/3/device/{}02", "0".repeat(62)));
        let ringing = |news: &mpsc::Receiver<News>| hear(news, |n| if let News::Ringing { on } = n { Some(on) } else { None });
        let (phone, news) = begin(Some(kept.clone()));
        assert!(ringing(&news));
        tx.lock().unwrap().send(&ToPc::Call(true)).unwrap();
        assert!(!ringing(&news));
        tx.lock().unwrap().send(&ToPc::Call(false)).unwrap();
        // The part for outside only gets to answer what it was asked.
        server.told_from_afar(&bell(2), Rang::Gone);
        assert_eq!(server.away.lock().unwrap().bells(), [bell(2)]);
        // The app was thrown off the phone: Apple says so, and then nobody asks for it any more.
        phone.bell(Some(bell(0x0a)));
        until(&|| server.away.lock().unwrap().bells() == [bell(0x0a)], "still the old bell");
        std::thread::sleep(RING_AGAIN);
        ring();
        assert!(ringing(&news));
        until(&|| server.away.lock().unwrap().bells().is_empty(), "it keeps a bell that is gone");
        drop(phone);

        // Someone who has everything of the phone, but does not stick to the rules of our app.
        let kept: serde_json::Value = serde_json::from_str(&kept).unwrap();
        let of = |name: &str| kept[name].clone();
        let key: sidekid_proto::DeviceKey = serde_json::from_value(of("key")).unwrap();
        let (me, pc): ([u8; 32], [u8; 32]) = (serde_json::from_value(of("identity")).unwrap(), serde_json::from_value(of("pc")).unwrap());
        let caller = sidekid_away::Caller::new(&me, &guide, &pc, false).unwrap();
        let (mut ftx, mut frx) = sidekid_proto::connect_from_afar(caller.dial().unwrap(), &key).unwrap();
        ftx.send(&HELLO).unwrap();
        let introduce = ToPc::Introduce { name: "another".into(), offer: sidekid_proto::Offer::new().unwrap().public, line: [7; 32] };
        for not_allowed in [ToPc::Control(true), ToPc::List(String::new()), ToPc::GetLog, ToPc::SetAway(None), ToPc::LetIn, ToPc::Welcome(key.id), ToPc::Forget(key.id), ToPc::SetMode(sidekid_proto::Mode::Lock), ToPc::Watch(None), introduce, ToPc::Bell { id: [9; 16], bell: None }] {
            ftx.send(&not_allowed).unwrap();
            let said = wait_for(&mut frx, |m| match m {
                ToMac::Note(text) => Some(text),
                ToMac::Folder(_) | ToMac::Log(_) | ToMac::Introduced { .. } | ToMac::Away(_) => panic!("{m:?}"),
                _ => None,
            });
            assert_eq!(said, "That only works at home.");
        }
        assert!(!server.controlled());
        // A call does work, and what is said comes back from the other side of the guide.
        ftx.send(&ToPc::Call(true)).unwrap();
        wait_for(&mut frx, |m| matches!(m, ToMac::Call { on: true, .. }).then_some(()));
        let small = Packer::new().unwrap().pack(&[9; 1920]).unwrap();
        ftx.send(&ToPc::SmallVoice(small)).unwrap();
        let back = wait_for(&mut frx, |m| if let ToMac::SmallVoice(v) = m { Some(v) } else { None });
        assert!(back.len() < 400 && Unpacker::new().unwrap().unpack(&back).is_some());

        // The same phone once more: the new line counts, and the old one is closed. So it never takes more than one place.
        let again = sidekid_away::Caller::new(&me, &guide, &pc, false).unwrap();
        let (mut atx, mut arx) = sidekid_proto::connect_from_afar(again.dial().unwrap(), &key).unwrap();
        atx.send(&HELLO).unwrap();
        wait_for(&mut arx, |m| matches!(m, ToMac::Status(_)).then_some(()));
        while frx.recv::<ToMac>().is_ok() {}
        assert_eq!(server.guests.lock().unwrap().len(), 1);
        let mut frx = arx;

        // Off the list: out at once, and never in again.
        tx.lock().unwrap().send(&ToPc::Forget(key.id)).unwrap();
        while frx.recv::<ToMac>().is_ok() {}
        away(&mut rx, &|a| a.devices.is_empty());
        assert!(caller.dial().and_then(|s| sidekid_proto::connect_from_afar(s, &key)).is_err());

        // Not either by coming home and introducing itself again: that only works when a parent opens the door for it.
        let kept = kept.to_string();
        let (phone, news) = begin(Some(kept.clone()));
        phone.try_address(&addr.to_string());
        hear(&news, |n| matches!(n, News::Drop).then_some(()));
        let end = Instant::now() + Duration::from_secs(4);
        while let Ok(n) = news.recv_timeout(end.saturating_duration_since(Instant::now())) {
            assert!(!matches!(n, News::Keep { .. } | News::Check { .. }), "back on the list by itself");
        }
        let (mut htx, mut hrx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).unwrap();
        htx.send(&HELLO).unwrap();
        htx.send(&ToPc::Introduce { name: "pushy".into(), offer: sidekid_proto::Offer::new().unwrap().public, line: [7; 32] }).unwrap();
        wait_for(&mut hrx, |m| match m {
            ToMac::Introduced { .. } => panic!("let in without a parent"),
            ToMac::Note(text) => text.contains("Add a phone").then_some(()),
            _ => None,
        });
        assert!(server.away.lock().unwrap().allowed().is_empty());

        // The parent does open it: the phone gets something new, and what it had is worth nothing any more.
        tx.lock().unwrap().send(&ToPc::LetIn).unwrap();
        let on_phone = code_of(&news);
        let waits = away(&mut rx, &|a| !a.waiting.is_empty()).waiting;
        assert!(waits.len() == 1 && waits[0].check == on_phone);
        tx.lock().unwrap().send(&ToPc::Welcome(waits[0].id)).unwrap();
        let new = hear(&news, |n| if let News::Keep { road } = n { Some(road) } else { None });
        assert!(new != kept);
        away(&mut rx, &|a| a.devices.len() == 1 && !a.letting_in);
        assert!(server.away.lock().unwrap().find(&key.id).is_none());
    }

    #[test]
    fn a_new_code_shuts_everyone_else_out() {
        let (server, demo, addr, code) = start();
        let enter = |code: &PairCode| {
            let (mut tx, mut rx) = sidekid_proto::connect(TcpStream::connect(addr).unwrap(), code)?;
            tx.send(&HELLO)?;
            wait_for(&mut rx, |m| matches!(m, ToMac::Status(_)).then_some(()));
            anyhow::Ok((tx, rx))
        };
        let ((mut tx, mut rx), (_other, mut other_rx)) = (enter(&code).unwrap(), enter(&code).unwrap());
        // One phone on the list for outside.
        let guide = sidekid_proto::Guide { url: "http://127.0.0.1:9".into(), token: "t".repeat(64) };
        tx.send(&ToPc::SetAway(Some(guide))).unwrap();
        tx.send(&ToPc::Introduce { name: "lost".into(), offer: sidekid_proto::Offer::new().unwrap().public, line: [7; 32] }).unwrap();
        let id = wait_for(&mut rx, |m| if let ToMac::Introduced { id, .. } = m { Some(id) } else { None });
        tx.send(&ToPc::Welcome(id)).unwrap();
        wait_for(&mut rx, |m| matches!(m, ToMac::Welcomed { .. }).then_some(()));
        assert!(server.away.lock().unwrap().find(&id).is_some());

        // When it cannot be kept, the code stays the same. Whoever was let in for outside is out already, to be safe.
        demo.shown.lock().unwrap().full = true;
        tx.send(&ToPc::NewCode).unwrap();
        wait_for(&mut rx, |m| match m {
            ToMac::NewCode(_) => panic!("a code that is gone after a restart"),
            ToMac::Note(text) => text.contains("no room").then_some(()),
            _ => None,
        });
        assert!(enter(&code).is_ok() && server.away.lock().unwrap().find(&id).is_none());

        demo.shown.lock().unwrap().full = false;
        tx.send(&ToPc::NewCode).unwrap();
        let new = wait_for(&mut rx, |m| if let ToMac::NewCode(c) = m { Some(c) } else { None });
        let new = PairCode::parse(&new).unwrap();
        assert!(new != code && demo.shown.lock().unwrap().codes == 1);
        // The other one is out, and nobody gets in with the old code any more.
        while other_rx.recv::<ToMac>().is_ok() {}
        assert!(sidekid_proto::connect(TcpStream::connect(addr).unwrap(), &code).is_err());
        // Also when its line broke right after asking: everyone else is out all the same.
        let ((mut quick, quick_rx), (_third, mut third_rx)) = (enter(&new).unwrap(), enter(&new).unwrap());
        quick.send(&ToPc::NewCode).unwrap();
        drop((quick, quick_rx));
        while third_rx.recv::<ToMac>().is_ok() {}
        let newest = server.code.lock().unwrap().clone().unwrap();
        assert!(newest != new && enter(&new).is_err());
        let (mut tx, mut rx) = enter(&newest).unwrap();
        // Whoever asked for it simply goes on, and the new code works.
        tx.send(&ToPc::GetLog).unwrap();
        wait_for(&mut rx, |m| matches!(m, ToMac::Log(_)).then_some(()));
        assert!(enter(&newest).is_ok());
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
