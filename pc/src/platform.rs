//! What the program needs from the computer. There are two implementations:
//! the real one (Windows) and a simulated one to test with on a Mac.

use crate::asks::Ask;
use crate::engine::Cover;
use crate::takeover::Raw as RawInput;
use anyhow::Result;
use sidekid_proto::files::Place;
use std::path::PathBuf;
use sidekid_proto::{Cursor, Power, Shell, Snapshot};

/// What the badge on the child's screen says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Badge {
    Watching,
    Controlling,
    /// A call is running and the child's microphone is open.
    Talking,
}

/// A running call. Dropping it hangs up, and closes the microphone.
pub trait Voice: Send {
    fn play(&self, frame: &[u8]);
    /// What is wrong with the microphone, if anything is.
    fn problem(&self) -> Option<String>;
}

pub type SendVoice = Box<dyn FnMut(Vec<u8>) + Send>;

/// A screen picture as it comes in: blue, green, red, unused.
pub struct Raw<'a> {
    pub w: u32,
    pub h: u32,
    /// Bytes per row, sometimes more than `w * 4`.
    pub stride: usize,
    pub bgra: &'a [u8],
}

/// A program that can make sound. Volumes go from 0 to 1.
#[derive(Debug, Clone, PartialEq)]
pub struct Sound {
    pub exe: String,
    pub title: String,
    pub volume: f32,
    pub muted: bool,
    pub playing: bool,
}

/// The sounds of Windows itself belong to no program.
pub const WINDOWS_SOUNDS: &str = "windows";

/// Everything in the volume mixer, except ourselves.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sounds {
    pub device: String,
    pub volume: f32,
    pub muted: bool,
    pub apps: Vec<Sound>,
}

pub trait Platform: Send + Sync + 'static {
    /// The name of the game or program that is in front and being used.
    fn active_app(&self) -> Option<String>;
    /// Created and used on the capture thread, and only while someone is watching.
    fn open_screen(&self) -> Result<Box<dyn Screen>>;
    fn cursor(&self) -> Cursor;
    /// Priority for the game: this program only gets what is left over.
    fn calm(&self, on: bool);
    /// A message on the child's screen. `false` if it has to wait until the child leaves a game in
    /// exclusive full screen: a window over it would minimise that game.
    fn toast(&self, text: &str) -> bool;
    /// The play time is nearly over: a message with a button to ask for more, if that is possible now.
    fn warn(&self, text: &str);
    /// Can the child ask for more time, and how is that going?
    fn asking(&self, ask: Ask);
    fn cover(&self, cover: Option<Cover>);
    /// The badge on screen saying someone is watching or has taken over.
    fn badge(&self, badge: Option<Badge>);
    /// The eye next to the clock turns red as long as someone is watching, talking or taking over.
    /// It covers nothing, so it can always be there, during a game too.
    fn live(&self, on: bool);
    /// The text of the icon next to the clock.
    fn tray_text(&self, text: &str);

    /// The game in front, if there is one. Simulated input never goes to it.
    fn game_in_front(&self) -> Option<String>;
    /// Minimises what is in front. Only at the parent's explicit request.
    fn put_aside(&self);
    /// No game is in front at this moment.
    fn shell(&self, what: Shell) -> Result<()>;
    /// Restores what `put_aside` moved aside.
    fn bring_back(&self);
    /// Is a window with administrator rights in front? Windows silently blocks our clicks there.
    fn admin_in_front(&self) -> bool;
    fn inject(&self, events: &[RawInput]);
    /// At the start and end of taking over: may the secure screen of Windows come along?
    fn shield_access(&self, on: bool);
    /// Is Windows asking for consent right now, or is the sign-in screen up?
    fn is_shielded(&self) -> bool;

    /// Everything that is running. Usage is measured since the previous time.
    fn processes(&self) -> Result<Snapshot>;
    /// Which of these programs (lower case) are running now.
    fn running(&self, exes: &[String]) -> Vec<String>;
    fn end(&self, exe: &str, force: bool) -> Result<()>;
    fn power(&self, power: Power) -> Result<()>;
    fn set_clipboard(&self, text: &str) -> Result<()>;
    fn clipboard(&self) -> Result<String>;
    /// Desktop, Downloads, drives. The desktop comes first.
    fn places(&self) -> Vec<Place>;
    /// Files that Windows itself does not show either.
    fn is_hidden(&self, meta: &std::fs::Metadata, name: &str) -> bool;
    fn clipboard_files(&self) -> Vec<PathBuf>;
    fn set_clipboard_files(&self, files: &[PathBuf]) -> Result<()>;
    fn log_text(&self) -> String;
    /// Puts "Call home" on the desktop, also if it was thrown away.
    fn put_shortcut(&self) -> Result<()>;
    fn talk(&self, send: SendVoice) -> Result<Box<dyn Voice>>;
    /// Until the result is dropped, this thread has the ordinary rights of whoever is signed in. Files are always
    /// handled like that: with administrator rights, a link in the wrong place could lead anywhere.
    fn as_the_user(&self) -> Result<Box<dyn std::any::Any>>;
    fn sounds(&self) -> Result<Sounds>;
    /// Of one program, or of the whole pc.
    fn set_sound(&self, exe: Option<&str>, volume: f32, muted: Option<bool>) -> Result<()>;
    /// Turns our own voice all the way up: the overall volume decides how loud that is.
    fn own_voice_full(&self) -> Result<()>;
    /// What has to happen when the child clicks the icon to call.
    fn on_ring(&self, ring: Box<dyn Fn() + Send + Sync>);
    /// The same for the button to ask for more time.
    fn on_ask(&self, ask: Box<dyn Fn() + Send + Sync>);
    /// From now on this is the pairing code, also after a restart.
    fn keep_code(&self, code: &sidekid_proto::PairCode) -> Result<()>;
    /// Starts the part for outside the house, with as few rights as possible.
    fn launch_door(&self) -> Result<crate::gate::Started>;
    /// Prepares a checked new version and has it installed.
    fn install_update(&self, bytes: &[u8]) -> Result<()>;
}

pub trait Screen {
    /// Gives the new picture to `take`. `false` if nothing changed since the previous time.
    fn grab(&mut self, take: &mut dyn FnMut(&Raw) -> Result<()>) -> Result<bool>;
}
