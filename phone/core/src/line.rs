//! Keeps the connection open, passes on what the pc says, and holds the call.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sidekid_away::Caller;
use sidekid_lang::t;
use sidekid_proto::{BUILD, Bell, DeviceId, DeviceKey, Guide, Mode as PcMode, Offer, PORT, PROTO, PairCode, Status, ToMac, ToPc};
use sidekid_voice::Talk;
use sidekid_voice::packed::{Packer, Unpacker};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PING: Duration = Duration::from_secs(2);
const PC_SILENT: Duration = Duration::from_secs(6);
const RETRY: Duration = Duration::from_millis(700);
/// Anyone on the network can claim to be the pc, so there is an end to it.
const MAX_ADDRESSES: usize = 8;
/// Looking for home never takes longer than this in all, whoever answers there and however slowly: when there is no other
/// road, when there is one, and when we were outside a moment ago.
const HOME_ONLY: Duration = Duration::from_secs(8);
const HOME_AGAIN: Duration = Duration::from_secs(1);
/// The next address gets its chance after this, also when the one before says nothing.
const NEXT: Duration = Duration::from_millis(250);
/// How long only the home network gets a chance, before the long way round.
const HOME_FIRST: Duration = Duration::from_millis(2500);
/// How often to look whether you are home again.
const LOOK_HOME: Duration = Duration::from_secs(6);
/// After losing the line from afar we go by way of the guide for this long: some straight roads only work one way.
const DETOUR: Duration = Duration::from_secs(10 * 60);
/// The pc answers an introduction within this time, or not at all.
const ANSWER: Duration = Duration::from_secs(10);
/// A call goes on by itself if the line is back within this time.
const RESUME: Duration = Duration::from_secs(20);
/// From this version on the pc can make a phone ring.
const BELL_SINCE: u16 = 5;
/// The pc may still be busy with the call that was lost.
const ASK_AGAIN: Duration = Duration::from_secs(2);

/// For the app, as JSON.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum News {
    /// No connection, and why.
    Searching { why: String },
    /// `far`: from outside the house, and then not everything works.
    Connected { pc: String, far: bool },
    /// To be kept safe, and given back at the next start. With this the phone gets in from afar.
    Keep { road: String },
    /// The pc is only reachable at home from now on.
    Drop,
    /// This code has to be on the screen of the parent too, who then lets this phone in. Empty when that is over.
    Check { code: String },
    /// Every second.
    Status { mode: Mode, playing: Option<String>, left_secs: u32, played_secs: u32, total_secs: u32 },
    /// The child asks for more time, or that is settled.
    Asking { on: bool },
    /// `on` only once both sides can hear each other. `note` if there is something to say about it.
    Call { on: bool, note: String },
    /// Is the child calling right now? Comes after every `Connected` too, if the pc knows this.
    Ringing { on: bool },
    /// Something for on the screen, for a moment.
    Note { text: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Playing,
    Paused,
    Locked,
    /// Nothing left for today.
    TimeUp,
}

type Tell = Arc<dyn Fn(News) + Send + Sync>;

/// What the phone got at home to come in from afar.
#[derive(Clone, Serialize, Deserialize)]
struct Road {
    identity: [u8; 32],
    key: DeviceKey,
    pc: [u8; 32],
    guide: Guide,
}

pub struct Start {
    pub code: PairCode,
    /// What `News::Keep` gave before.
    pub road: Option<String>,
    /// How this phone is called on the list at home.
    pub name: String,
    /// Only for tests: by way of the guide, also if there is a straight road.
    pub roundabout: bool,
}

/// The call, shared by the line and the app. `None` if there is none.
#[derive(Default)]
struct Call {
    /// Asked for, but the pc has not said yes yet.
    wanted: bool,
    muted: bool,
    /// From afar the audio goes over the line smaller.
    small: bool,
    unpacker: Option<Unpacker>,
    /// The line dropped during the call; until then we try to go on with it.
    resume: Option<Instant>,
    talk: Option<(Talk, Instant)>,
}

/// How this phone can be made to ring, shared by the line and the app. The pc hears it as soon as everything is known.
#[derive(Default)]
struct Rings {
    /// `None` as long as the app says nothing about it.
    bell: Option<Option<Bell>>,
    /// What this phone is called on the pc. Without that it only works at home, and never rings when it is closed.
    id: Option<DeviceId>,
    /// The version of the pc on the line now, or 0.
    proto: u16,
}

impl Rings {
    fn tell(&self, pc: &Sender<ToPc>) {
        if let (Some(bell), Some(id), BELL_SINCE..) = (&self.bell, self.id, self.proto) {
            let _ = pc.send(ToPc::Bell { id, bell: bell.clone() });
        }
    }
}

pub struct Phone {
    tx: Sender<ToPc>,
    found: Arc<Mutex<Vec<SocketAddr>>>,
    call: Arc<Mutex<Call>>,
    rings: Arc<Mutex<Rings>>,
    stop: Arc<AtomicBool>,
    /// May the app still be told something? Closed for good when this goes away.
    open: Arc<Mutex<bool>>,
}

impl Phone {
    pub fn start(start: Start, tell: impl Fn(News) + Send + Sync + 'static) -> Self {
        let (tx, commands) = channel();
        let open = Arc::new(Mutex::new(true));
        let phone = Self { tx: tx.clone(), found: Arc::default(), call: Arc::default(), rings: Arc::default(), stop: Arc::default(), open: open.clone() };
        let tell = move |news| {
            let open = open.lock().unwrap();
            if *open {
                tell(news);
            }
        };
        let line = Line {
            code: start.code,
            name: start.name,
            roundabout: start.roundabout,
            road: Mutex::new(start.road.and_then(|r| serde_json::from_str(&r).ok())),
            caller: Mutex::new(None),
            detour: Mutex::new(None),
            offer: Mutex::new(None),
            waiting: Mutex::new(None),
            outside: AtomicBool::new(false),
            home: AtomicBool::new(false),
            own: tx,
            found: phone.found.clone(),
            call: phone.call.clone(),
            rings: phone.rings.clone(),
            stop: phone.stop.clone(),
            tell: Arc::new(tell),
        };
        std::thread::spawn(move || line.run(&commands));
        phone
    }

    /// Here could be the pc: `10.0.0.5` or `10.0.0.5:47821`. Only the one that knows the pairing code gets a connection.
    pub fn try_address(&self, address: &str) {
        let with_port = if address.contains(':') { address.into() } else { format!("{address}:{PORT}") };
        let Ok(addresses) = with_port.to_socket_addrs() else { return };
        let mut found = self.found.lock().unwrap();
        for a in addresses {
            found.retain(|f| *f != a);
            found.insert(0, a);
        }
        found.truncate(MAX_ADDRESSES);
    }

    pub fn add_minutes(&self, minutes: i32) {
        let _ = self.tx.send(ToPc::AddMinutes(minutes));
    }

    /// Minutes, or 0 for not now.
    pub fn answer(&self, minutes: u16) {
        let _ = self.tx.send(ToPc::Answer(minutes));
    }

    /// With this the pc can make this phone ring when the app is closed. `None`: not any more.
    pub fn bell(&self, bell: Option<Bell>) {
        let mut rings = self.rings.lock().unwrap();
        rings.bell = Some(bell.filter(Bell::is_right));
        rings.tell(&self.tx);
    }

    /// Big on the screen of the child.
    pub fn say(&self, text: &str) {
        let _ = self.tx.send(ToPc::Say(text.into()));
    }

    pub fn call(&self, on: bool) {
        {
            let mut call = self.call.lock().unwrap();
            call.wanted = on;
            call.muted = false;
            call.resume = None;
            // Dropping it closes the microphone, before anything else.
            call.talk = None;
        }
        let _ = self.tx.send(ToPc::Call(on));
    }

    pub fn mute(&self, on: bool) {
        let mut call = self.call.lock().unwrap();
        call.muted = on;
        if let Some((talk, _)) = &call.talk {
            talk.mute(on);
        }
    }

    /// Seconds in the call, whether the child is speaking now, and whether the microphone gives nothing but silence.
    pub fn now(&self) -> Option<(u64, bool, bool)> {
        self.call.lock().unwrap().talk.as_ref().map(|(t, since)| (since.elapsed().as_secs(), t.hears_voice(), t.mic_is_dead()))
    }
}

impl Drop for Phone {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // From here on nothing is told any more, also not by a thread that is still finishing.
        *self.open.lock().unwrap() = false;
        self.call.lock().unwrap().talk = None;
    }
}

type Ends = (sidekid_proto::Sender, sidekid_proto::Receiver);

struct Line {
    code: PairCode,
    name: String,
    roundabout: bool,
    road: Mutex<Option<Road>>,
    /// Kept, because making one takes a while.
    caller: Mutex<Option<Caller>>,
    /// Until then not straight, but by way of the guide.
    detour: Mutex<Option<Instant>>,
    /// We introduced ourselves and wait for the answer.
    offer: Mutex<Option<(Offer, [u8; 32], Instant)>>,
    /// We have a key, and wait until the parent lets us in.
    waiting: Mutex<Option<(DeviceKey, [u8; 32])>>,
    /// The last line came from afar, and we did not leave it to go home.
    outside: AtomicBool,
    /// While we talk from afar: the pc is here too.
    home: AtomicBool,
    own: Sender<ToPc>,
    found: Arc<Mutex<Vec<SocketAddr>>>,
    call: Arc<Mutex<Call>>,
    rings: Arc<Mutex<Rings>>,
    stop: Arc<AtomicBool>,
    tell: Tell,
}

impl Line {
    fn run(self, commands: &Receiver<ToPc>) {
        let (mut last, mut since) = (String::new(), Instant::now());
        while !self.stop.load(Ordering::SeqCst) {
            let mut was_far = false;
            let ended = self.open(since).and_then(|(line, far)| {
                last.clear();
                was_far = far;
                self.talk(line, far, commands)
            });
            let Err(e) = ended else { return };
            let outside = was_far && !self.home.load(Ordering::SeqCst);
            if was_far || last.is_empty() {
                self.outside.store(outside, Ordering::SeqCst);
            }
            if outside {
                *self.detour.lock().unwrap() = Some(Instant::now() + DETOUR);
                // Saying goodbye here also tells the pc, so it is not waiting for the old line.
                *self.caller.lock().unwrap() = None;
            }
            if last.is_empty() {
                since = Instant::now();
            }
            self.line_lost();
            self.rings.lock().unwrap().proto = 0;
            let why = format!("{e:#}");
            if why != last {
                (self.tell)(News::Searching { why: why.clone() });
                last = why;
            }
            std::thread::sleep(RETRY);
            // A tap from while there was no connection no longer counts.
            commands.try_iter().for_each(drop);
            self.give_up_in_time();
        }
    }

    /// The home network first; from afar only if that takes too long. `true` for from afar.
    fn open(&self, since: Instant) -> Result<(Ends, bool)> {
        let outside = self.outside.load(Ordering::SeqCst);
        let limit = match self.road.lock().unwrap().is_some() {
            false => HOME_ONLY,
            true if outside => HOME_AGAIN,
            true => HOME_FIRST,
        };
        let home = match self.open_at_home(limit) {
            Ok(line) => return Ok((line, false)),
            Err(e) => e,
        };
        if !outside && since.elapsed() < HOME_FIRST {
            return Err(home);
        }
        match self.open_from_afar() {
            Ok(Some(line)) => Ok((line, true)),
            Ok(None) => Err(home),
            Err(e) => Err(e.context(t!("{}'s PC is off, or you have no internet", sidekid_lang::child()))),
        }
    }

    fn open_from_afar(&self) -> Result<Option<Ends>> {
        let Some(road) = self.road.lock().unwrap().clone() else { return Ok(None) };
        let detour = self.detour.lock().unwrap().is_some_and(|until| Instant::now() < until);
        let mut caller = self.caller.lock().unwrap();
        if caller.is_none() {
            *caller = Some(Caller::new(&road.identity, &road.guide, &road.pc, !self.roundabout && !detour)?);
        }
        let stream = caller.as_ref().context("no caller")?.dial()?;
        Ok(Some(sidekid_proto::connect_from_afar(stream, &road.key)?))
    }

    /// Only whoever knows the pairing code counts. The addresses come from whatever network this is, so they may lead to
    /// someone who keeps us waiting on purpose: each is tried apart, and there is one limit for all of them together.
    fn open_at_home(&self, limit: Duration) -> Result<Ends> {
        let mut rest = self.found.lock().unwrap().clone().into_iter();
        if rest.len() == 0 {
            bail!("{}", t!("Looking for {}'s PC", sidekid_lang::child()));
        }
        let end = Instant::now() + limit;
        let (say, heard) = channel();
        let (mut busy, mut refused) = (0, None);
        loop {
            if let Some(a) = rest.next() {
                let (say, code) = (say.clone(), self.code.clone());
                busy += 1;
                std::thread::spawn(move || {
                    let line = TcpStream::connect_timeout(&a, Duration::from_secs(2)).ok().map(|s| sidekid_proto::connect(s, &code));
                    // If we no longer wait for it, this closes the line again.
                    let _ = say.send(line);
                });
            }
            let left = end.saturating_duration_since(Instant::now());
            if busy == 0 || left.is_zero() {
                break;
            }
            match heard.recv_timeout(if rest.len() == 0 { left } else { left.min(NEXT) }) {
                Ok(Some(Ok(line))) => return Ok(line),
                Ok(Some(Err(e))) => (busy, refused) = (busy - 1, Some(e)),
                Ok(None) => busy -= 1,
                Err(_) => {}
            }
        }
        Err(refused.unwrap_or_else(|| anyhow::anyhow!(t!("The PC is off or not on this network"))))
    }

    /// Until the connection ends, or `Ok` when the app no longer wants it.
    fn talk(&self, (mut tx, mut rx): Ends, far: bool, commands: &Receiver<ToPc>) -> Result<()> {
        rx.set_timeout(PC_SILENT)?;
        tx.send(&ToPc::Hello { proto: PROTO, build: BUILD })?;
        let ToMac::Hello { proto, pc, .. } = rx.recv::<ToMac>()? else { bail!("{}", t!("The PC gives a strange answer")) };
        *self.offer.lock().unwrap() = None;
        self.stop_waiting();
        self.home.store(false, Ordering::SeqCst);
        (self.tell)(News::Connected { pc: pc.name, far });
        self.known_as(self.road.lock().unwrap().as_ref().map(|r| r.key.id), Some(proto));
        {
            let mut call = self.call.lock().unwrap();
            call.small = far;
            if call.resume.is_some() {
                let _ = self.own.send(ToPc::Call(true));
            }
        }
        let alive = AtomicBool::new(true);
        let left = || !alive.load(Ordering::SeqCst) || self.stop.load(Ordering::SeqCst);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while let Ok(message) = rx.recv::<ToMac>() {
                    self.hear(message);
                }
                alive.store(false, Ordering::SeqCst);
            });
            // Apart, so the talking goes on meanwhile.
            scope.spawn(|| {
                let mut looked = Instant::now();
                while far && !left() && !self.home.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(100));
                    if looked.elapsed() > LOOK_HOME && !self.call.lock().unwrap().wanted {
                        self.home.store(self.open_at_home(HOME_AGAIN).is_ok(), Ordering::SeqCst);
                        looked = Instant::now();
                    }
                }
            });
            let ended = loop {
                if self.stop.load(Ordering::SeqCst) {
                    break Ok(());
                }
                if !alive.load(Ordering::SeqCst) {
                    break Err(anyhow::anyhow!(t!("The connection was lost")));
                }
                // Home again? Then the short way, with everything that only works there. Not in the middle of a call.
                if self.home.load(Ordering::SeqCst) && !self.call.lock().unwrap().wanted {
                    break Err(anyhow::anyhow!(t!("The connection was lost")));
                }
                let next = match commands.recv_timeout(PING) {
                    Ok(c) if c.since() > proto => {
                        (self.tell)(News::Note { text: t!("The PC does not know this yet. Update it first.") });
                        continue;
                    }
                    Ok(c) => c,
                    Err(RecvTimeoutError::Timeout) => ToPc::Ping,
                    Err(RecvTimeoutError::Disconnected) => break Ok(()),
                };
                if tx.send(&next).is_err() {
                    break Err(anyhow::anyhow!(t!("The connection was lost")));
                }
            };
            // This also ends the threads that listen and look.
            tx.close();
            ended
        })
    }

    /// At home, and the pc can be reached from outside: make sure that this phone can too, if the parent lets it in now.
    fn introduce(&self, away: &sidekid_proto::Away) {
        let mut road = self.road.lock().unwrap();
        let known = road.as_ref().is_some_and(|r| away.devices.iter().any(|d| d.id == r.key.id) && r.guide.url == away.guide);
        if known {
            return;
        }
        // Turned off, moved, or this phone was taken off the list.
        if road.take().is_some() {
            self.known_as(None, None);
            *self.caller.lock().unwrap() = None;
            (self.tell)(News::Drop);
        }
        // Waiting for the parent: that can end with a no, or because it took too long.
        let id = self.waiting.lock().unwrap().as_ref().map(|(k, _)| k.id);
        if let Some(id) = id {
            if away.waiting.iter().any(|w| w.id == id) || away.devices.iter().any(|d| d.id == id) {
                return;
            }
            self.stop_waiting();
        }
        let mut offered = self.offer.lock().unwrap();
        // The answer may still be on its way, while the list already changed.
        if !away.letting_in || offered.as_ref().is_some_and(|(.., since)| since.elapsed() < ANSWER) {
            return;
        }
        let (Ok(offer), identity) = (Offer::new(), sidekid_away::new_identity()) else { return };
        let message = ToPc::Introduce { name: self.name.clone(), offer: offer.public.clone(), line: sidekid_away::public(&identity) };
        *offered = Some((offer, identity, Instant::now()));
        let _ = self.own.send(message);
    }

    /// The pc knows us now. The parent still has to see that we are the right phone.
    fn introduced(&self, id: sidekid_proto::DeviceId, answer: &[u8]) {
        let Some((offer, identity, _)) = self.offer.lock().unwrap().take() else { return };
        let Ok(key) = offer.introduced(id, answer) else { return };
        let code = key.check();
        *self.waiting.lock().unwrap() = Some((key, identity));
        (self.tell)(News::Check { code });
    }

    fn known_as(&self, id: Option<DeviceId>, proto: Option<u16>) {
        let mut rings = self.rings.lock().unwrap();
        rings.id = id;
        rings.proto = proto.unwrap_or(rings.proto);
        rings.tell(&self.own);
    }

    fn stop_waiting(&self) {
        if self.waiting.lock().unwrap().take().is_some() {
            (self.tell)(News::Check { code: String::new() });
        }
    }

    fn welcomed(&self, pc: [u8; 32], guide: Guide) {
        let Some((key, identity)) = self.waiting.lock().unwrap().take() else { return };
        self.known_as(Some(key.id), None);
        let road = Road { identity, key, pc, guide };
        let kept = serde_json::to_string(&road).unwrap_or_default();
        *self.road.lock().unwrap() = Some(road);
        *self.caller.lock().unwrap() = None;
        (self.tell)(News::Check { code: String::new() });
        (self.tell)(News::Keep { road: kept });
    }

    fn hear(&self, message: ToMac) {
        let news = match message {
            // Straight to the ear, without a detour through the app.
            ToMac::Voice(frame) => {
                if let Some((talk, _)) = &self.call.lock().unwrap().talk {
                    talk.play(&frame);
                }
                return;
            }
            ToMac::SmallVoice(small) => {
                let mut call = self.call.lock().unwrap();
                let frame = call.unpacker.as_mut().and_then(|u| u.unpack(&small));
                if let (Some(frame), Some((talk, _))) = (frame, &call.talk) {
                    talk.play(&frame);
                }
                return;
            }
            ToMac::Status(s) => status(&s),
            ToMac::Asking(on) => News::Asking { on },
            ToMac::Ringing(on) => News::Ringing { on },
            ToMac::Away(away) => return self.introduce(&away),
            ToMac::Introduced { id, answer } => return self.introduced(id, &answer),
            ToMac::Welcomed { pc, guide } => return self.welcomed(pc, guide),
            ToMac::Shown(text) => News::Note { text: t!("On their screen: {}", text) },
            ToMac::Note(text) => News::Note { text },
            ToMac::Call { on: true, note } => return self.start_call(note),
            ToMac::Call { on: false, note } => return self.refused(note),
            // Everything else is for the big app.
            _ => return,
        };
        (self.tell)(news);
    }

    /// The pc is ready: only now does our microphone open.
    fn start_call(&self, note: String) {
        let mut call = self.call.lock().unwrap();
        if !call.wanted {
            // Hung up while the pc was still starting.
            drop(self.own.send(ToPc::Call(false)));
            return;
        }
        let mut note = note;
        if call.talk.is_none() {
            let own = self.own.clone();
            let mut packer = if call.small { Packer::new() } else { None };
            call.unpacker = Unpacker::new();
            let send = move |frame: Vec<u8>| {
                let _ = match &mut packer {
                    Some(p) => p.pack(&frame).map_or(Ok(()), |f| own.send(ToPc::SmallVoice(f))),
                    None => own.send(ToPc::Voice(frame)),
                };
            };
            match Talk::start(|| {}, send) {
                Ok(talk) => {
                    talk.mute(call.muted);
                    talk.lift_soft_voices();
                    if let Some(why) = &talk.no_mic {
                        note = t!("You can hear {}, but {} cannot hear you: {}.", sidekid_lang::child(), sidekid_lang::child(), why);
                    }
                    call.resume = None;
                    call.talk = Some((talk, Instant::now()));
                }
                Err(e) => {
                    drop(call);
                    let _ = self.own.send(ToPc::Call(false));
                    return self.hang_up(t!("The sound on your phone does not start: {}.", format!("{e:#}")));
                }
            }
        }
        drop(call);
        (self.tell)(News::Call { on: true, note });
    }

    /// The microphone closes at once. The call itself waits a little: the line may be back soon.
    fn line_lost(&self) {
        let mut call = self.call.lock().unwrap();
        if call.wanted && call.resume.is_none() {
            call.resume = Some(Instant::now() + RESUME);
        }
        call.talk = None;
    }

    fn give_up_in_time(&self) {
        if self.call.lock().unwrap().resume.is_some_and(|until| Instant::now() > until) {
            self.hang_up(t!("The call dropped."));
        }
    }

    fn refused(&self, note: String) {
        let again = self.call.lock().unwrap().resume.is_some_and(|until| Instant::now() < until);
        if !again {
            return self.hang_up(note);
        }
        let own = self.own.clone();
        std::thread::spawn(move || {
            std::thread::sleep(ASK_AGAIN);
            let _ = own.send(ToPc::Call(true));
        });
    }

    fn hang_up(&self, note: String) {
        let was = {
            let mut call = self.call.lock().unwrap();
            call.resume = None;
            let was = std::mem::take(&mut call.wanted) | call.talk.is_some();
            call.talk = None;
            was
        };
        if was || !note.is_empty() {
            (self.tell)(News::Call { on: false, note });
        }
    }
}

fn status(s: &Status) -> News {
    let total = (s.daily_limit_min as i64 + s.extra_min as i64).max(0) as u32 * 60;
    let mode = match s.mode {
        PcMode::Pause => Mode::Paused,
        PcMode::Lock => Mode::Locked,
        PcMode::Live if s.left_secs == 0 => Mode::TimeUp,
        PcMode::Live => Mode::Playing,
    };
    let playing = s.now.as_ref().map(|n| n.name.clone());
    News::Status { mode, playing, left_secs: s.left_secs, played_secs: s.played_secs, total_secs: total }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sidekid_proto::{PcInfo, Receiver as Rx, Running, Sender as Tx};
    use std::net::TcpListener;
    use std::sync::mpsc;

    fn at_home(code: &PairCode) -> Start {
        Start { code: code.clone(), road: None, name: "phone".into(), roundabout: false }
    }

    /// A pc that does exactly what the test says.
    fn pc(listener: &TcpListener, code: &PairCode) -> (Tx, Rx) {
        let (tx, rx, hello) = sidekid_proto::accept::<ToPc>(listener.accept().unwrap().0, code).unwrap();
        assert_eq!(hello, ToPc::Hello { proto: PROTO, build: BUILD });
        let mut tx = tx;
        tx.send(&ToMac::Hello { proto: PROTO, build: 0, pc: PcInfo { name: "Test".into(), mac: None } }).unwrap();
        (tx, rx)
    }

    fn until<T>(rx: &mut Rx, mut f: impl FnMut(ToPc) -> Option<T>) -> T {
        loop {
            if let Some(t) = f(rx.recv().unwrap()) {
                return t;
            }
        }
    }

    #[test]
    fn finds_the_pc_and_comes_back_after_a_break() {
        let (code, listener) = (PairCode::generate().unwrap(), TcpListener::bind("127.0.0.1:0").unwrap());
        let (tell, news) = mpsc::channel();
        let tell = Mutex::new(tell);
        let phone = Phone::start(at_home(&code), move |n| drop(tell.lock().unwrap().send(n)));
        let next = || news.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(matches!(next(), News::Searching { .. }));
        // Someone else who answers first, and does not know the code.
        let stranger = TcpListener::bind("127.0.0.1:0").unwrap();
        phone.try_address(&listener.local_addr().unwrap().to_string());
        phone.try_address(&stranger.local_addr().unwrap().to_string());
        std::thread::spawn(move || while stranger.accept().is_ok() {});

        let (mut tx, mut rx) = pc(&listener, &code);
        let connected = || loop {
            match next() {
                News::Connected { pc, .. } => break pc,
                News::Searching { .. } => {}
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(connected(), "Test");
        let now = Some(Running { name: "Minecraft".into(), since: 5 });
        let s = Status { now, played_secs: 60, daily_limit_min: 120, extra_min: 15, left_secs: 30, ..Default::default() };
        tx.send(&ToMac::Status(s)).unwrap();
        let playing = Some("Minecraft".into());
        assert_eq!(next(), News::Status { mode: Mode::Playing, playing, left_secs: 30, played_secs: 60, total_secs: 8100 });
        tx.send(&ToMac::Status(Status::default())).unwrap();
        assert!(matches!(next(), News::Status { mode: Mode::TimeUp, .. }));
        tx.send(&ToMac::Asking(true)).unwrap();
        assert_eq!(next(), News::Asking { on: true });
        phone.answer(15);
        assert_eq!(until(&mut rx, |m| if let ToPc::Answer(m) = m { Some(m) } else { None }), 15);

        // The pc restarts: the phone finds it again by itself.
        drop((tx, rx));
        let (_tx, mut rx) = pc(&listener, &code);
        connected();
        phone.add_minutes(-15);
        assert_eq!(until(&mut rx, |m| if let ToPc::AddMinutes(m) = m { Some(m) } else { None }), -15);
        // And when the app goes away, so does the line.
        drop(phone);
        while rx.recv::<ToPc>().is_ok() {}
    }

    #[test]
    fn a_call_goes_on_when_the_line_comes_back() {
        let (code, listener) = (PairCode::generate().unwrap(), TcpListener::bind("127.0.0.1:0").unwrap());
        let (tell, news) = mpsc::channel();
        let tell = Mutex::new(tell);
        let phone = Phone::start(at_home(&code), move |n| drop(tell.lock().unwrap().send(n)));
        phone.try_address(&listener.local_addr().unwrap().to_string());
        let calls = |rx: &mut Rx| until(rx, |m| if let ToPc::Call(on) = m { Some(on) } else { None });
        let (tx, mut rx) = pc(&listener, &code);
        phone.call(true);
        assert!(calls(&mut rx));
        // The line drops. Nobody has to tap again, also not if the pc is still busy with the old call.
        drop((tx, rx));
        let (mut tx, mut rx) = pc(&listener, &code);
        assert!(calls(&mut rx));
        tx.send(&ToMac::Call { on: false, note: "busy".into() }).unwrap();
        assert!(calls(&mut rx), "asks once more");
        assert!(news.try_iter().all(|n| !matches!(n, News::Call { .. })), "for the parent the call just goes on");
        // Hanging up is still hanging up.
        phone.call(false);
        while calls(&mut rx) {}
        drop((tx, rx));
        let (_tx, mut rx) = pc(&listener, &code);
        rx.set_timeout(Duration::from_secs(4)).unwrap();
        while let Ok(m) = rx.recv::<ToPc>() {
            assert!(!matches!(m, ToPc::Call(_)));
            if m == ToPc::Ping {
                break;
            }
        }
    }

    #[test]
    fn a_call_that_the_pc_refuses_never_opens_the_microphone() {
        let (code, listener) = (PairCode::generate().unwrap(), TcpListener::bind("127.0.0.1:0").unwrap());
        let (tell, news) = mpsc::channel();
        let tell = Mutex::new(tell);
        let phone = Phone::start(at_home(&code), move |n| drop(tell.lock().unwrap().send(n)));
        phone.try_address(&listener.local_addr().unwrap().to_string());
        let (mut tx, mut rx) = pc(&listener, &code);
        phone.call(true);
        assert!(until(&mut rx, |m| if let ToPc::Call(on) = m { Some(on) } else { None }));
        tx.send(&ToMac::Call { on: false, note: "busy".into() }).unwrap();
        let call = || loop {
            if let News::Call { on, note } = news.recv_timeout(Duration::from_secs(10)).unwrap() {
                break (on, note);
            }
        };
        assert_eq!((call(), phone.now()), ((false, "busy".into()), None));
        // Hung up before the pc was ready: then the pc has to close its microphone too, and ours stays shut.
        phone.call(true);
        phone.call(false);
        tx.send(&ToMac::Call { on: true, note: String::new() }).unwrap();
        let mut seen = vec![];
        while seen != [true, false, false] {
            seen.push(until(&mut rx, |m| if let ToPc::Call(on) = m { Some(on) } else { None }));
        }
        assert!(phone.now().is_none());
    }

    /// A strange network can lead us to as many addresses as it likes, that all pick up and say nothing.
    #[test]
    fn nobody_can_keep_the_phone_waiting() {
        let (code, listener) = (PairCode::generate().unwrap(), TcpListener::bind("127.0.0.1:0").unwrap());
        let (tell, news) = mpsc::channel();
        let tell = Mutex::new(tell);
        let phone = Phone::start(at_home(&code), move |n| drop(tell.lock().unwrap().send(n)));
        let silent: Vec<_> = (0..MAX_ADDRESSES - 1).map(|_| TcpListener::bind("127.0.0.1:0").unwrap()).collect();
        // The real one is the last that gets a chance.
        phone.try_address(&listener.local_addr().unwrap().to_string());
        silent.iter().for_each(|s| phone.try_address(&s.local_addr().unwrap().to_string()));
        let start = Instant::now();
        let _line = pc(&listener, &code);
        while !matches!(news.recv_timeout(Duration::from_secs(10)).unwrap(), News::Connected { .. }) {}
        assert!(start.elapsed() < Duration::from_secs(4), "{:?}", start.elapsed());
    }
}
