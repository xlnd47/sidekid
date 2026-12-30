//! What the Mac and the child's pc say to each other, and the encrypted line between them.

mod code;
mod device;
pub mod files;
mod link;
pub mod update;

pub use code::PairCode;
pub use device::{DeviceId, DeviceKey, Offer, introduce};
pub use link::{Receiver, Sender, accept, accept_from_afar, connect, connect_from_afar};

use serde::{Deserialize, Serialize};

pub const PORT: u16 = 47821;
/// Goes up with every new message. See `ToPc::since`.
pub const PROTO: u16 = 5;
/// Sequence number of this version, set by the build script. Zero for test builds.
pub const BUILD: u64 = parse(option_env!("SIDEKID_BUILD"));

const fn parse(text: Option<&str>) -> u64 {
    let Some(text) = text else { return 0 };
    let (digits, mut n, mut i) = (text.as_bytes(), 0, 0);
    while i < digits.len() {
        n = n * 10 + (digits[i] - b'0') as u64;
        i += 1;
    }
    n
}

pub const SERVICE: &str = "_sidekid._tcp.local.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Mode {
    #[default]
    Live,
    Pause,
    Lock,
}

/// From the Mac to the pc.
///
/// `Hello` and `Update` always stay in this position, and new messages go at the end:
/// that way a new Mac app can still update an older pc.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ToPc {
    /// Always the first message.
    Hello { proto: u16, build: u64 },
    Update(update::Update),
    /// The sign that the Mac is still there.
    Ping,
    /// Watch in this quality, or stop.
    Watch(Option<Quality>),
    /// One frame has been handled; this way the pc never sends more than the line can take.
    Seen,
    Say(String),
    AddMinutes(i32),
    SetDailyLimit(u32),
    SetMode(Mode),
    /// Take over the pc or give it back.
    Control(bool),
    /// Mouse and keyboard; only counts while the pc is taken over.
    Input(Vec<Input>),
    /// The list of processes every second, or no more.
    Processes(bool),
    /// Ask it to close nicely, or stop it right away.
    End { exe: String, force: bool },
    Block { exe: String, on: bool },
    Power(Power),
    /// Text for the pc's clipboard.
    SetClipboard(String),
    GetClipboard,
    GetLog,
    /// Move the game in front aside. Never happens by itself.
    GameAside,
    /// Operate the game itself, if it is a game where that is possible.
    PlayGame(bool),
    SetSchedule(Schedule),
    /// Asks for the numbers of the past weeks.
    GetHistory,
    /// Starts or stops a call.
    Call(bool),
    /// A piece of audio, see `VOICE_RATE`.
    Voice(Vec<u8>),
    /// Something of Windows itself. A game in front is moved aside first: whoever clicks this wants out.
    Shell(Shell),
    /// Show a folder; empty gives the places and drives.
    List(String),
    /// Send these files or folders to the Mac.
    Fetch { id: u32, paths: Vec<String> },
    /// The same, but for what is on the pc's clipboard.
    FetchClipboard { id: u32 },
    Piece(files::Piece),
    /// This many bytes of a transfer have been handled.
    Got { id: u32, bytes: u64 },
    /// All volumes every second, or no more.
    Mixer(bool),
    /// The volume of one program; empty is the volume of the whole pc.
    SetVolume { app: String, level: Level },
    /// To what percentage of normal everything else drops while you talk. 100 is not quieter.
    SetDuck(u8),
    /// The name of the child and the language, so the pc speaks like the Mac.
    Profile(Profile),
    /// Put "Call home" back on the desktop.
    Shortcut,
    /// How many more minutes the child gets after asking; 0 is not now.
    Answer(u16),
    /// Through this guide the pc can also be reached from outside the house; `None` closes that door.
    SetAway(Option<Guide>),
    /// A device that wants to be able to come in from afar too. `offer` is for its secret, `line` its public key for iroh.
    Introduce { name: String, offer: Vec<u8>, line: [u8; 32] },
    /// That device no longer gets in from afar.
    Forget(DeviceId),
    /// Devices at home may introduce themselves now, for a short while.
    LetIn,
    /// This one of those that wait may in from afar: the parent saw the same code on both screens.
    Welcome(DeviceId),
    /// Someone has the pairing code who should not: make another one. Everyone but the one who asks is out, from afar too.
    NewCode,
    /// The same as `Voice`, but small enough for the internet.
    SmallVoice(Vec<u8>),
    /// This is how that device can be made to ring when Sidekid is closed there; `None` when it no longer can.
    Bell { id: DeviceId, bell: Option<Bell> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Profile {
    pub child: String,
    /// A code such as `en` or `nl`.
    pub language: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Level {
    /// 0 to 100.
    pub percent: u8,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Mixer {
    /// What the child is listening through, as Windows calls it.
    pub device: String,
    pub master: Level,
    pub apps: Vec<AppVolume>,
    pub duck: u8,
    /// Someone is talking: the programs are temporarily quieter than shown here.
    pub ducked: bool,
    /// What is wrong, if anything is.
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AppVolume {
    pub exe: String,
    pub name: String,
    /// As it is when nobody is talking.
    pub level: Level,
    /// Making sound right now.
    pub playing: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shell {
    Desktop,
    StartMenu,
    /// All open windows, to pick one.
    Windows,
    TaskManager,
}

impl ToPc {
    /// The first protocol version that knows this message. An older pc would drop the connection on a message it
    /// does not know, and then you could not update it either. So: give every new message its own arm here.
    pub fn since(&self) -> u16 {
        match self {
            ToPc::Shortcut => 2,
            ToPc::Answer(_) => 3,
            ToPc::SetAway(_) | ToPc::Introduce { .. } | ToPc::Forget(_) | ToPc::LetIn | ToPc::Welcome(_) | ToPc::NewCode | ToPc::SmallVoice(_) => 4,
            ToPc::Bell { .. } => 5,
            _ => 1,
        }
    }

    /// May this come from outside the house? Only what the app on the phone needs is in this list. Whatever is not in it may
    /// not: watching, taking over, files, programs, updates and letting in new devices only work at home.
    pub fn works_from_afar(&self) -> bool {
        matches!(
            self,
            ToPc::Hello { .. }
                | ToPc::Ping
                | ToPc::Say(_)
                | ToPc::AddMinutes(_)
                | ToPc::Answer(_)
                | ToPc::Call(_)
                | ToPc::SmallVoice(_)
                // Only for itself, see to that.
                | ToPc::Bell { .. }
        )
    }
}

/// The server that introduces the phone and the pc to each other when they are not on the same network. It passes on
/// closed packets at most, and is not trusted with anything else.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Guide {
    pub url: String,
    /// So not everyone uses it.
    pub token: String,
}

impl std::fmt::Debug for Guide {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Guide({})", self.url)
    }
}

/// What Apple needs to know to make one phone ring. It says nothing about who that is, and only the owner of the app can do
/// anything with it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bell {
    pub token: Vec<u8>,
    /// For an app that did not come from the App Store.
    pub sandbox: bool,
}

impl Bell {
    /// Apple does not say how long they are, only that it can change. These days it is 32 bytes.
    pub fn is_right(&self) -> bool {
        (16..=100).contains(&self.token.len())
    }
}

/// Not in a log.
impl std::fmt::Debug for Bell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Bell")
    }
}

/// How the door to the outside stands.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Away {
    /// The address of the guide; empty if the door is closed.
    pub guide: String,
    /// Does the pc have a line to the guide right now?
    pub online: bool,
    /// May devices introduce themselves right now?
    pub letting_in: bool,
    pub devices: Vec<Device>,
    /// The ones that did, and wait for a parent.
    pub waiting: Vec<Waiting>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Waiting {
    pub id: DeviceId,
    pub name: String,
    /// The same as on the screen of that device, see `DeviceKey::check`.
    pub check: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: DeviceId,
    pub name: String,
    /// Unix seconds; 0 if it never came in from afar.
    pub last_seen: i64,
}

/// Audio goes over the line uncompressed: one channel, 48,000 samples a second, 16 bits (low byte first).
/// On a home network that is nothing, and there is no delay from encoding and decoding.
pub const VOICE_RATE: u32 = 48_000;
/// One piece lasts 20 milliseconds.
pub const VOICE_FRAME: usize = VOICE_RATE as usize / 50;

/// When and how long the child may play on one day. Times in minutes since midnight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayRule {
    pub limit_min: u16,
    pub from: u16,
    /// `DAY_END` means: no bedtime.
    pub to: u16,
}

pub const DAY_END: u16 = 24 * 60;

impl DayRule {
    /// Makes sure the result always makes sense, whatever comes in.
    pub fn tidy(self) -> Self {
        let from = self.from.min(DAY_END - 60);
        Self { limit_min: self.limit_min.min(DAY_END), from, to: self.to.clamp(from + 30, DAY_END) }
    }
}

/// Monday first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub days: [DayRule; 7],
    /// Weekdays then follow the Saturday rule.
    pub vacation: bool,
}

impl Schedule {
    pub fn every_day(limit_min: u16) -> Self {
        Self { days: [DayRule { limit_min, from: 0, to: DAY_END }; 7], vacation: false }
    }
    pub fn rule(&self, weekday: usize) -> DayRule {
        self.days[if self.vacation && weekday < 5 { 5 } else { weekday.min(6) }]
    }
}

/// One day in the overview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DayStat {
    /// Days since year 1, as `chrono` counts them.
    pub day: i32,
    /// Name and seconds, most played first.
    pub apps: Vec<(String, u32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Quality {
    /// Watching: a small picture, twice a second. The game must not notice,
    /// so the pc never gives more than this to someone who has not taken it over.
    Look,
    /// Smooth control, even when the wifi is a bit weaker.
    Fast,
    /// Full resolution and as sharp as it gets.
    Sharp,
}

impl Quality {
    pub fn fps(self) -> u32 {
        if self == Quality::Look { 2 } else { 60 }
    }
    pub fn max_width(self) -> u32 {
        match self {
            Quality::Look => 1280,
            Quality::Fast => 1920,
            Quality::Sharp => 3440,
        }
    }
    /// The lower, the sharper.
    pub fn qp(self) -> u8 {
        match self {
            Quality::Look => 26,
            Quality::Fast => 24,
            Quality::Sharp => 15,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Power {
    Off,
    Restart,
    Sleep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Input {
    /// 0..=65535 across the width and height of the picture.
    Move { x: u16, y: u16 },
    Button { button: MouseButton, down: bool },
    /// In pixels, `dy` positive downwards.
    Wheel { dx: f32, dy: f32 },
    /// A key by its position, with its web name (`KeyC`, `ArrowUp`).
    Key { code: String, down: bool },
    /// Literal text, whatever keyboard the pc has.
    Text(String),
}

/// From the pc to the Mac. Here too `Hello` stays first and new messages go at the end.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ToMac {
    Hello { proto: u16, build: u64, pc: PcInfo },
    /// How the update is going, in words.
    Updating(String),
    Status(Status),
    /// One piece of H.264; with `key` you can start watching.
    Video { key: bool, data: Vec<u8> },
    /// The pc cannot show its screen right now, with the reason.
    NoFrame(String),
    Cursor(Cursor),
    /// This message has been put on the child's screen.
    Shown(String),
    /// Something you need to know while you have taken over.
    ControlNote(String),
    Processes(Snapshot),
    /// A short notice after a command.
    Note(String),
    Clipboard(String),
    Log(String),
    /// Which game is in front while you have taken over (from version 3 of the Mac).
    Game(Option<Game>),
    /// From version 4: after the greeting and at every change.
    Schedule(Schedule),
    /// Oldest day first, today last.
    History(Vec<DayStat>),
    /// Is there a call, and is there something to say about it?
    Call { on: bool, note: String },
    Voice(Vec<u8>),
    /// The child is calling. For an app with `PROTO` 4 or lower; the others get `Ringing`.
    Ring,
    /// From version 6.
    Folder(files::Folder),
    Piece(files::Piece),
    Got { id: u32, bytes: u64 },
    /// Everything of this transfer is on the pc, at these places.
    Stored { id: u32, paths: Vec<String> },
    /// The pc's clipboard holds files instead of text.
    ClipboardFiles { files: u32, bytes: u64 },
    /// From version 7, and only on request.
    Mixer(Mixer),
    /// The child would like to play longer, or that question is settled. Only for an app with `PROTO` 3 or higher.
    Asking(bool),
    /// After the greeting and at every change. Only at home, and from `PROTO` 4 on.
    Away(Away),
    /// The answer to `Introduce`. Not in yet: that is up to a parent.
    Introduced { id: DeviceId, answer: Vec<u8> },
    /// A parent let you in. This is where to go, and `pc` is its public key there.
    Welcomed { pc: [u8; 32], guide: Guide },
    /// The answer to `NewCode`, only for the one who asked.
    NewCode(String),
    /// Instead of `Voice`, to a device that came in from afar.
    SmallVoice(Vec<u8>),
    /// Whether the child is calling now: after the greeting and at every change. It is over when someone answers, or when
    /// it takes too long. From `PROTO` 5 on.
    Ringing(bool),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Game {
    pub name: String,
    /// No anticheat: then you may also operate it yourself.
    pub playable: bool,
    /// You are doing that right now.
    pub playing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PcInfo {
    pub name: String,
    /// Network address of the adapter itself, to be able to wake the pc.
    pub mac: Option<[u8; 6]>,
}

/// What the mouse pointer looks like on the pc.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Cursor {
    #[default]
    Arrow,
    Text,
    Hand,
    SizeWE,
    SizeNS,
    SizeNWSE,
    SizeNESW,
    Move,
    Wait,
    Cross,
    No,
    Hidden,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Snapshot {
    /// 0 to 100, across all cores together.
    pub cpu: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    pub disk_free: u64,
    pub disk_total: u64,
    pub uptime_secs: u64,
    pub groups: Vec<Group>,
}

/// All processes of one program together, as in Task Manager.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Group {
    pub exe: String,
    pub name: String,
    pub count: u32,
    pub cpu: f32,
    pub mem: u64,
    /// The title of the window, if one is open.
    pub title: Option<String>,
    /// Part of Windows or of us: cannot be closed.
    pub system: bool,
    pub blocked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Status {
    pub pc_name: String,
    pub mode: Mode,
    /// What is open now and since when (Unix seconds).
    pub now: Option<Running>,
    pub played_secs: u32,
    pub daily_limit_min: u32,
    pub extra_min: i32,
    pub left_secs: u32,
    /// Someone is operating the pc remotely; play time stands still.
    pub controlled: bool,
    /// Newest first.
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Running {
    pub name: String,
    pub since: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub at: i64,
    pub name: String,
    pub kind: EventKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum EventKind {
    PcOn,
    /// Seconds played, and whether it is still running.
    App { secs: u32, running: bool },
    Said,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// This is how version 3 sees these messages. If anything changes here, a new Mac app can no longer understand a pc
    /// that has not been updated yet, and so cannot update it either.
    #[test]
    fn old_messages_stay_readable() {
        let status = Status {
            pc_name: "Pc".into(),
            mode: Mode::Pause,
            now: Some(Running { name: "Roblox".into(), since: 5 }),
            played_secs: 1,
            daily_limit_min: 2,
            extra_min: -1,
            left_secs: 3,
            controlled: true,
            events: vec![Event { at: 4, name: "x".into(), kind: EventKind::Said }],
        };
        let hello = ToMac::Hello { proto: 3, build: 9, pc: PcInfo { name: "Pc".into(), mac: None } };
        let bytes = |m: &ToMac| postcard::to_stdvec(m).unwrap();
        assert_eq!(bytes(&hello), [0, 3, 9, 2, 80, 99, 0]);
        assert_eq!(bytes(&ToMac::Updating("a".into())), [1, 1, 97]);
        assert_eq!(
            bytes(&ToMac::Status(status)),
            [2, 2, 80, 99, 1, 1, 6, 82, 111, 98, 108, 111, 120, 10, 1, 2, 1, 3, 1, 1, 8, 1, 120, 2]
        );
        assert_eq!(bytes(&ToMac::Game(None)), [12, 0]);
        let update = update::Update { build: 7, exe: vec![1], signature: vec![2] };
        assert_eq!(postcard::to_stdvec(&ToPc::Update(update)).unwrap(), [1, 7, 1, 1, 1, 2]);
        assert_eq!(postcard::to_stdvec(&ToPc::GetLog).unwrap(), [17]);
        assert_eq!(postcard::to_stdvec(&ToPc::Got { id: 1, bytes: 2 }).unwrap(), [29, 1, 2]);
        assert_eq!(postcard::to_stdvec(&ToPc::Mixer(true)).unwrap(), [30, 1]);
        assert_eq!(postcard::to_stdvec(&ToPc::Shortcut).unwrap(), [34]);
        assert_eq!(postcard::to_stdvec(&ToPc::Answer(15)).unwrap(), [35, 15]);
        assert!(ToPc::Bell { id: [0; 16], bell: None }.since() == PROTO && ToPc::Forget([0; 16]).since() == 4 && ToPc::Answer(0).since() == 3 && ToPc::Shortcut.since() == 2 && ToPc::GetLog.since() == 1);
        assert_eq!(bytes(&ToMac::ClipboardFiles { files: 1, bytes: 2 }), [22, 1, 2]);
        assert_eq!(bytes(&ToMac::Asking(true)), [24, 1]);
        assert_eq!(postcard::to_stdvec(&ToPc::SetAway(None)).unwrap(), [36, 0]);
        assert_eq!(bytes(&ToMac::Away(Away::default())), [25, 0, 0, 0, 0, 0]);
        assert_eq!(postcard::to_stdvec(&ToPc::SmallVoice(vec![7])).unwrap(), [42, 1, 7]);
        assert_eq!(postcard::to_stdvec(&ToPc::Bell { id: [9; 16], bell: None }).unwrap()[..2], [43, 9]);
        assert_eq!(bytes(&ToMac::Ringing(true)), [30, 1]);
    }

    #[test]
    fn from_afar_nothing_dangerous_works() {
        let update = update::Update { build: 7, exe: vec![], signature: vec![] };
        let guide = Some(Guide { url: String::new(), token: String::new() });
        let no = [
            ToPc::Update(update),
            ToPc::Control(true),
            ToPc::Input(vec![]),
            ToPc::List(String::new()),
            ToPc::Fetch { id: 1, paths: vec![] },
            ToPc::FetchClipboard { id: 1 },
            ToPc::GetClipboard,
            ToPc::SetClipboard(String::new()),
            ToPc::End { exe: String::new(), force: true },
            ToPc::Power(Power::Off),
            ToPc::Shell(Shell::Desktop),
            ToPc::GetLog,
            ToPc::SetAway(guide),
            ToPc::Introduce { name: String::new(), offer: vec![], line: [0; 32] },
            ToPc::Forget([0; 16]),
            ToPc::LetIn,
            ToPc::Welcome([0; 16]),
            ToPc::NewCode,
            ToPc::Watch(None),
            ToPc::SetMode(Mode::Lock),
            ToPc::Voice(vec![]),
        ];
        assert!(no.iter().all(|m| !m.works_from_afar()));
        assert!([ToPc::Ping, ToPc::Call(true), ToPc::AddMinutes(15), ToPc::Answer(0)].iter().all(ToPc::works_from_afar));
    }

    #[test]
    fn schedule_stays_sensible() {
        let r = DayRule { limit_min: 9999, from: 1439, to: 3 }.tidy();
        assert!(r.from < r.to && r.to <= DAY_END && r.limit_min <= DAY_END);
        let mut s = Schedule::every_day(120);
        s.days[5].limit_min = 180;
        assert_eq!((s.rule(0).limit_min, s.rule(5).limit_min), (120, 180));
        s.vacation = true;
        assert_eq!((s.rule(0).limit_min, s.rule(6).limit_min), (180, 120));
    }
}
