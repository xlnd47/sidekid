//! Finds the pc, keeps the connection open and passes on what comes in.

use crate::settings::Pairing;
use anyhow::{Context, Result, bail};
use sidekid_proto::files::Folder;
use sidekid_proto::{
    BUILD, Cursor, DayStat, Game, Input, Mixer, PORT, PROTO, PcInfo, Profile, Quality, SERVICE, Schedule, Snapshot, Status, ToMac, ToPc,
};
use mdns_sd::{ServiceDaemon, ServiceEvent};
use sidekid_lang::t;
use sidekid_codec::openh264::decoder::Decoder;
use sidekid_codec::openh264::formats::YUVSource;
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PING: Duration = Duration::from_secs(2);
const PC_SILENT: Duration = Duration::from_secs(6);
const MAX_ADDRESSES: usize = 16;
const RETRY: Duration = Duration::from_secs(2);

pub enum News {
    Searching(String),
    Connected { build: u64, pc: PcInfo },
    Status(Status),
    Frame(SharedPixelBuffer<Rgba8Pixel>),
    Cursor(Cursor),
    Processes(Snapshot),
    Note(String),
    Updating(String),
    Clipboard(String),
    Log(String),
    NoFrame(String),
    Shown(String),
    ControlNote(String),
    Game(Option<Game>),
    Schedule(Schedule),
    History(Vec<DayStat>),
    Call { on: bool, note: String },
    Ring,
    /// Someone answered, or it took too long.
    RingOver,
    /// The child asks for more time, or that is settled.
    Asking(bool),
    /// Whether the pc can be reached from outside the house, and by whom.
    Away(sidekid_proto::Away),
    NewCode(String),
    Folder(Folder),
    ClipboardFiles { files: u32, bytes: u64 },
    Mixer(Mixer),
    FileProgress { id: u32, done: u64, bytes: u64 },
    FileFailed { id: u32, why: String },
    /// Is on the pc.
    Stored { id: u32, paths: Vec<String> },
    /// Is on your Mac.
    Fetched { id: u32, paths: Vec<std::path::PathBuf> },
}

/// The line to the connection thread.
#[derive(Clone)]
pub struct Client {
    tx: Sender<ToPc>,
    stop: Arc<AtomicBool>,
    /// Where the pc was the last time we got through.
    at: Arc<Mutex<Option<SocketAddr>>>,
}

impl Client {
    pub fn start(pairing: Pairing, news: impl Fn(News) + Send + Clone + 'static) -> Self {
        let (tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let own = tx.clone();
        let at: Arc<Mutex<Option<SocketAddr>>> = Arc::default();
        let place = at.clone();
        std::thread::spawn(move || run(pairing, rx, own, news, stopped, &place));
        Self { tx, stop, at }
    }

    pub fn send(&self, message: ToPc) {
        let _ = self.tx.send(message);
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub fn address(&self) -> Option<SocketAddr> {
        *self.at.lock().unwrap()
    }
}

fn run(
    pairing: Pairing,
    commands: Receiver<ToPc>,
    own: Sender<ToPc>,
    news: impl Fn(News) + Send + Clone + 'static,
    stop: Arc<AtomicBool>,
    at: &Mutex<Option<SocketAddr>>,
) {
    let found: Arc<Mutex<Vec<SocketAddr>>> = Arc::default();
    let _daemon = pairing.address.is_none().then(|| browse(found.clone()));
    let mut watching = None;
    while !stop.load(Ordering::SeqCst) {
        match open(&pairing, &found, at).and_then(|s| talk(s, &commands, &own, &mut watching, &news, &stop)) {
            Ok(()) => return,
            Err(e) => news(News::Searching(format!("{e:#}"))),
        }
        std::thread::sleep(RETRY);
        // Clicks from while there was no connection no longer count; whether you are watching does.
        for c in commands.try_iter() {
            if let ToPc::Watch(on) = c {
                watching = on;
            }
        }
    }
}

/// Sends the signal that wakes a sleeping pc on a network cable.
pub fn wake(card: [u8; 6]) -> Result<()> {
    let packet: Vec<u8> = [0xFF; 6].into_iter().chain(card.into_iter().cycle().take(16 * 6)).collect();
    let socket = std::net::UdpSocket::bind("0.0.0.0:0")?;
    socket.set_broadcast(true)?;
    for port in [9, 7] {
        socket.send_to(&packet, ("255.255.255.255", port))?;
    }
    Ok(())
}

fn browse(found: Arc<Mutex<Vec<SocketAddr>>>) -> Result<ServiceDaemon> {
    let daemon = ServiceDaemon::new()?;
    let events = daemon.browse(SERVICE)?;
    std::thread::spawn(move || {
        while let Ok(event) = events.recv() {
            if let ServiceEvent::ServiceResolved(pc) = event {
                // Anyone on the network can claim to be the pc. So keep every address, newest first: only the one
                // that knows the pairing code gets a connection.
                let mut f = found.lock().unwrap();
                for addr in pc.get_addresses_v4().into_iter().map(|ip| SocketAddr::from((ip, pc.port))) {
                    f.retain(|a| *a != addr);
                    f.insert(0, addr);
                }
                f.truncate(MAX_ADDRESSES);
            }
        }
    });
    Ok(daemon)
}

fn open(pairing: &Pairing, found: &Mutex<Vec<SocketAddr>>, at: &Mutex<Option<SocketAddr>>) -> Result<Line> {
    let addrs: Vec<SocketAddr> = match &pairing.address {
        Some(a) => {
            let with_port = if a.contains(':') { a.clone() } else { format!("{a}:{PORT}") };
            with_port.to_socket_addrs().with_context(|| t!("The address {} does not exist", a))?.collect()
        }
        None => found.lock().unwrap().clone(),
    };
    if addrs.is_empty() {
        bail!("{}", t!("Looking for {}'s PC", sidekid_lang::child()));
    }
    let mut refused = None;
    for a in &addrs {
        let Ok(stream) = TcpStream::connect_timeout(a, Duration::from_secs(2)) else { continue };
        match sidekid_proto::connect(stream, &pairing.code) {
            Ok(line) => {
                *at.lock().unwrap() = Some(*a);
                return Ok(line);
            }
            Err(e) => refused = Some(e),
        }
    }
    if let Some(e) = refused {
        return Err(e);
    }
    bail!("{}", t!("The PC is off or not on this network"))
}

type Line = (sidekid_proto::Sender, sidekid_proto::Receiver);

fn talk(
    (mut tx, mut rx): Line,
    commands: &Receiver<ToPc>,
    own: &Sender<ToPc>,
    watching: &mut Option<Quality>,
    news: &(impl Fn(News) + Send + Clone + 'static),
    stop: &AtomicBool,
) -> Result<()> {
    rx.set_timeout(PC_SILENT)?;
    tx.send(&ToPc::Hello { proto: PROTO, build: BUILD })?;
    let ToMac::Hello { proto, build, pc } = rx.recv::<ToMac>()? else { bail!("{}", t!("The PC gives a strange answer")) };
    tx.send(&ToPc::Profile(Profile { child: sidekid_lang::child(), language: sidekid_lang::current().into() }))?;
    news(News::Connected { build, pc });
    if watching.is_some() {
        tx.send(&ToPc::Watch(*watching))?;
    }

    let alive = Arc::new(AtomicBool::new(true));
    let (reader_alive, reader_news) = (alive.clone(), news.clone());
    // Every frame is confirmed at once; the pc waits for that before sending the next.
    let seen = own.clone();
    let reader = std::thread::spawn(move || {
        let mut decoder = None;
        while let Ok(message) = rx.recv::<ToMac>() {
            reader_news(match message {
                ToMac::Hello { .. } => continue,
                ToMac::Status(s) => News::Status(s),
                ToMac::Shown(t) => News::Shown(t),
                ToMac::ControlNote(t) => News::ControlNote(t),
                ToMac::Game(g) => News::Game(g),
                ToMac::Schedule(s) => News::Schedule(s),
                ToMac::History(h) => News::History(h),
                ToMac::Call { on, note } => News::Call { on, note },
                ToMac::Ring | ToMac::Ringing(true) => News::Ring,
                ToMac::Ringing(false) => News::RingOver,
                ToMac::Asking(on) => News::Asking(on),
                ToMac::Away(away) => News::Away(away),
                ToMac::NewCode(code) => News::NewCode(code),
                // For a phone.
                ToMac::Introduced { .. } | ToMac::Welcomed { .. } | ToMac::SmallVoice(_) => continue,
                ToMac::Folder(f) => News::Folder(f),
                ToMac::ClipboardFiles { files, bytes } => News::ClipboardFiles { files, bytes },
                ToMac::Mixer(m) => News::Mixer(m),
                ToMac::Stored { id, paths } => News::Stored { id, paths },
                ToMac::Got { id, bytes } => match crate::xfer::got(id, bytes) {
                    Some(news) => news,
                    None => continue,
                },
                ToMac::Piece(piece) => match crate::xfer::take(piece, |m| drop(seen.send(m))) {
                    Some(news) => news,
                    None => continue,
                },
                ToMac::Voice(frame) => {
                    // Straight to the speaker, without a detour through the window.
                    crate::talk::hear(&frame);
                    continue;
                }
                ToMac::NoFrame(why) => News::NoFrame(why),
                ToMac::Cursor(c) => News::Cursor(c),
                ToMac::Processes(s) => News::Processes(s),
                ToMac::Note(t) => News::Note(t),
                ToMac::Updating(t) => News::Updating(t),
                ToMac::Clipboard(t) => News::Clipboard(t),
                ToMac::Log(t) => News::Log(t),
                ToMac::Video { key, data } => {
                    let frame = decode(&mut decoder, key, &data);
                    let _ = seen.send(ToPc::Seen);
                    match frame {
                        Ok(Some(frame)) => News::Frame(frame),
                        Ok(None) => continue,
                        Err(e) => News::NoFrame(format!("{e:#}")),
                    }
                }
            });
        }
        reader_alive.store(false, Ordering::SeqCst);
    });

    let mut ahead = None;
    let ended = loop {
        if stop.load(Ordering::SeqCst) {
            break Ok(());
        }
        if !alive.load(Ordering::SeqCst) {
            break Err(anyhow::anyhow!(t!("The connection was lost")));
        }
        let next = match ahead.take() {
            Some(c) => Ok(c),
            None => commands.recv_timeout(PING),
        };
        if next.as_ref().is_ok_and(|c| c.since() > proto) {
            news(News::Note(t!("The PC does not know this yet. Update it first.")));
            continue;
        }
        let sent = match next {
            Ok(ToPc::Input(mut inputs)) => {
                // Take along what is waiting by now; of a run of movements only the last one counts.
                while ahead.is_none() {
                    match commands.try_recv() {
                        Ok(ToPc::Input(more)) => {
                            for i in more {
                                if let (Some(Input::Move { .. }), Input::Move { .. }) = (inputs.last(), &i) {
                                    inputs.pop();
                                }
                                inputs.push(i);
                            }
                        }
                        Ok(other) => ahead = Some(other),
                        Err(_) => break,
                    }
                }
                tx.send(&ToPc::Input(inputs))
            }
            Ok(c) => {
                if let ToPc::Watch(on) = c {
                    *watching = on;
                }
                tx.send(&c)
            }
            Err(RecvTimeoutError::Timeout) => tx.send(&ToPc::Ping),
            Err(RecvTimeoutError::Disconnected) => break Ok(()),
        };
        if sent.is_err() {
            break Err(anyhow::anyhow!(t!("The connection was lost")));
        }
    };
    tx.close();
    let _ = reader.join();
    ended
}

fn decode(decoder: &mut Option<Decoder>, key: bool, data: &[u8]) -> Result<Option<SharedPixelBuffer<Rgba8Pixel>>> {
    use yuv::{YuvPlanarImage, YuvRange, YuvStandardMatrix, yuv420_to_rgba};
    // A new stream starts with a full frame; a fresh decoder then has no old leftovers.
    if key {
        *decoder = Some(sidekid_codec::decoder()?);
    }
    let Some(d) = decoder else { return Ok(None) };
    let yuv = match d.decode(data) {
        Ok(Some(yuv)) => yuv,
        Ok(None) => return Ok(None),
        Err(e) => {
            *decoder = None;
            return Err(e.into());
        }
    };
    let (w, h) = yuv.dimensions();
    let (sy, su, sv) = yuv.strides();
    let planes = YuvPlanarImage {
        y_plane: yuv.y(),
        y_stride: sy as u32,
        u_plane: yuv.u(),
        u_stride: su as u32,
        v_plane: yuv.v(),
        v_stride: sv as u32,
        width: w as u32,
        height: h as u32,
    };
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(w as u32, h as u32);
    yuv420_to_rgba(&planes, out.make_mut_bytes(), w as u32 * 4, YuvRange::Limited, YuvStandardMatrix::Bt709)?;
    Ok(Some(out))
}
