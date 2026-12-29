//! Send files and folders in pieces and rebuild them safely.
//!
//! The receiver trusts nothing that comes in: every path is checked and can never end up outside the
//! chosen folder, and nothing is ever overwritten.

use anyhow::{Context, Result, bail};
use sidekid_lang::t;
use sidekid_proto::files::{Entry, Folder, Piece, Place, Target};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const CHUNK: usize = 64 * 1024;
/// This much may be in flight. Enough for full speed, little enough not to disturb picture and call.
const WINDOW: u64 = 1024 * 1024;
/// How often the receiver reports how far it is.
const ACK_EVERY: u64 = 256 * 1024;
const MAX_ENTRIES: usize = 3000;

// ---------------------------------------------------------------- Sending

struct Item {
    from: PathBuf,
    path: String,
    /// `None` is a folder.
    size: Option<u64>,
    modified: i64,
}

/// Everything that has to go, counted up front.
pub struct Plan {
    items: Vec<Item>,
    pub bytes: u64,
    pub files: u32,
}

impl Plan {
    pub fn new(paths: &[PathBuf]) -> Result<Self> {
        let mut plan = Self { items: vec![], bytes: 0, files: 0 };
        let mut names: Vec<String> = vec![];
        for path in paths {
            let own = path.file_name().context(t!("that is not a file or folder"))?.to_string_lossy().into_owned();
            // From two folders at once there can be two with the same name; those must not become one.
            let taken = |name: &str| names.iter().any(|n| n.to_lowercase() == name.to_lowercase());
            let name = numbered(&own).find(|n| !taken(n)).unwrap_or(own);
            names.push(name.clone());
            plan.add(path, name)?;
        }
        if plan.items.is_empty() {
            bail!("{}", t!("there is nothing to send"));
        }
        Ok(plan)
    }

    fn add(&mut self, from: &Path, path: String) -> Result<()> {
        let meta = fs::symlink_metadata(from).with_context(|| t!("{} cannot be read", from.display()))?;
        // A link can point anywhere; it does not go along.
        if meta.is_symlink() || matches!(path.rsplit('/').next(), Some(".DS_Store" | "desktop.ini" | "Thumbs.db")) {
            return Ok(());
        }
        let modified = seconds(meta.modified().ok());
        if meta.is_dir() {
            self.items.push(Item { from: from.into(), path: path.clone(), size: None, modified });
            let mut inside: Vec<_> = fs::read_dir(from)
                .with_context(|| t!("the folder {} will not open", from.display()))?
                .collect::<std::io::Result<_>>()?;
            inside.sort_by_key(|e| e.file_name());
            for e in inside {
                self.add(&e.path(), format!("{path}/{}", e.file_name().to_string_lossy()))?;
            }
        } else if meta.is_file() {
            self.bytes += meta.len();
            self.files += 1;
            self.items.push(Item { from: from.into(), path, size: Some(meta.len()), modified });
        }
        Ok(())
    }
}

fn seconds(t: Option<SystemTime>) -> i64 {
    t.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64)
}

/// Tracks how much is in flight, so the sender does not clog the line.
#[derive(Default)]
pub struct Window {
    state: Mutex<(u64, Option<String>)>,
    changed: Condvar,
}

impl Window {
    /// The receiver has handled this much.
    pub fn got(&self, bytes: u64) {
        let mut s = self.state.lock().unwrap();
        s.0 = s.0.saturating_sub(bytes);
        self.changed.notify_all();
    }

    pub fn stop(&self, why: &str) {
        self.state.lock().unwrap().1.get_or_insert(why.into());
        self.changed.notify_all();
    }

    fn reserve(&self, bytes: u64) -> Result<()> {
        let s = self.state.lock().unwrap();
        let (mut s, late) = self
            .changed
            .wait_timeout_while(s, Duration::from_secs(20), |s| s.1.is_none() && s.0 > 0 && s.0 + bytes > WINDOW)
            .unwrap();
        if let Some(why) = &s.1 {
            bail!("{why}");
        }
        if late.timed_out() {
            bail!("{}", t!("the other side stopped responding"));
        }
        s.0 += bytes;
        Ok(())
    }
}

/// Sends everything, on the calling thread. If something goes wrong, the receiver hears about it too.
pub fn send(plan: &Plan, id: u32, to: Target, window: &Window, mut out: impl FnMut(Piece) -> Result<()>) -> Result<()> {
    let done = (|| {
        out(Piece::Begin { id, bytes: plan.bytes, files: plan.files, to })?;
        let mut buf = vec![0u8; CHUNK];
        for item in &plan.items {
            let path = item.path.clone();
            let Some(size) = item.size else {
                window.reserve(0)?;
                out(Piece::Dir { id, path })?;
                continue;
            };
            let name = item.path.rsplit('/').next().unwrap_or_default();
            let mut file = File::open(&item.from).with_context(|| t!("{} cannot be read", name))?;
            out(Piece::File { id, path, size, modified: item.modified })?;
            let mut left = size;
            while left > 0 {
                let want = left.min(CHUNK as u64) as usize;
                window.reserve(want as u64)?;
                file.read_exact(&mut buf[..want]).with_context(|| t!("{} changed while it was being copied", name))?;
                out(Piece::Data { id, bytes: buf[..want].to_vec() })?;
                left -= want as u64;
            }
        }
        out(Piece::End { id })
    })();
    if let Err(e) = &done {
        let _ = out(Piece::Cancel { id, why: format!("{e:#}") });
    }
    done
}

// ---------------------------------------------------------------- Receiving

struct Current {
    file: File,
    part: PathBuf,
    to: PathBuf,
    left: u64,
    modified: i64,
}

pub struct Incoming {
    pub id: u32,
    pub bytes: u64,
    pub got: u64,
    root: PathBuf,
    unsaid: u64,
    current: Option<Current>,
    /// Where each top-level file or folder really ended up.
    tops: BTreeMap<String, PathBuf>,
    /// Gets every file and folder at the moment it is made, before anyone can open it.
    mark: fn(&Path),
}

pub enum Step {
    /// You may acknowledge this many bytes.
    Ack(u64),
    Nothing,
    Finished,
}

impl Incoming {
    pub fn new(id: u32, bytes: u64, root: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root).with_context(|| t!("the folder {} cannot be used", root.display()))?;
        Ok(Self { id, bytes, got: 0, root, unsaid: 0, current: None, tops: BTreeMap::new(), mark: |_| {} })
    }

    pub fn marked_by(mut self, mark: fn(&Path)) -> Self {
        self.mark = mark;
        self
    }

    pub fn take(&mut self, piece: Piece) -> Result<Step> {
        match piece {
            Piece::Begin { .. } => bail!("{}", t!("something else had already started")),
            Piece::Cancel { why, .. } => bail!("{why}"),
            Piece::Dir { path, .. } => {
                self.settled()?;
                let dir = self.place(&path)?;
                self.make_folder(&dir)?;
            }
            Piece::File { path, size, modified, .. } => {
                self.settled()?;
                let to = self.place(&path)?;
                let dir = to.parent().context("no folder")?.to_path_buf();
                self.make_folder(&dir)?;
                // Two names can become the same one here, for example when only the capitals differ.
                let name = to.file_name().context("no name")?.to_string_lossy().into_owned();
                let to = unused(&dir, &name);
                // It only gets its real name once it is complete.
                let part = unused(&dir, &format!("{name}.sidekid-part"));
                let file = File::create_new(&part).with_context(|| t!("could not save {}", to.display()))?;
                (self.mark)(&part);
                self.current = Some(Current { file, part, to, left: size, modified });
                self.finish_file()?;
            }
            Piece::Data { bytes, .. } => {
                let n = bytes.len() as u64;
                let c = self.current.as_mut().context(t!("data arrived without a file"))?;
                if n > c.left || self.got + n > self.bytes {
                    bail!("{}", t!("more arrived than announced"));
                }
                c.file.write_all(&bytes).with_context(|| t!("could not save {}", c.to.display()))?;
                c.left -= n;
                self.got += n;
                self.unsaid += n;
                self.finish_file()?;
                if self.unsaid >= ACK_EVERY || self.got == self.bytes {
                    return Ok(Step::Ack(std::mem::take(&mut self.unsaid)));
                }
            }
            Piece::End { .. } => {
                self.settled()?;
                return Ok(Step::Finished);
            }
        }
        Ok(Step::Nothing)
    }

    /// Marks every folder that was not there yet, also the ones in between.
    fn make_folder(&self, dir: &Path) -> Result<()> {
        let new: Vec<&Path> = dir.ancestors().take_while(|d| *d != self.root && !d.exists()).collect();
        fs::create_dir_all(dir)?;
        new.into_iter().for_each(|d| (self.mark)(d));
        Ok(())
    }

    /// The files and folders that are there now.
    pub fn tops(&self) -> Vec<PathBuf> {
        self.tops.values().cloned().collect()
    }

    fn settled(&self) -> Result<()> {
        if self.current.is_some() {
            bail!("{}", t!("a file did not arrive completely"));
        }
        Ok(())
    }

    fn finish_file(&mut self) -> Result<()> {
        if self.current.as_ref().is_none_or(|c| c.left > 0) {
            return Ok(());
        }
        let c = self.current.take().context("no file")?;
        if c.modified > 0 {
            let _ = c.file.set_modified(UNIX_EPOCH + Duration::from_secs(c.modified as u64));
        }
        drop(c.file);
        fs::rename(&c.part, &c.to).with_context(|| t!("could not save {}", c.to.display()))
    }

    /// From a path of the other side to a place that is certainly inside `root`.
    fn place(&mut self, path: &str) -> Result<PathBuf> {
        let (first, rest) = path.split_once('/').map_or((path, None), |(first, rest)| (first, Some(rest)));
        let top = clean(first)?;
        // Remembered by the name the other side uses: two of those can become the same one here.
        let start = match self.tops.get(first) {
            Some(p) => p.clone(),
            None => {
                let free = unused(&self.root, &top);
                self.tops.insert(first.into(), free.clone());
                free
            }
        };
        rest.into_iter().flat_map(|r| r.split('/')).try_fold(start, |p, name| Ok(p.join(clean(name)?)))
    }
}

/// What only arrived halfway does not stay behind.
impl Drop for Incoming {
    fn drop(&mut self) {
        if let Some(c) = self.current.take() {
            drop(c.file);
            let _ = fs::remove_file(c.part);
        }
    }
}

/// Turns a name into something Windows and macOS both allow. Anything pointing a folder up is rejected.
fn clean(name: &str) -> Result<String> {
    if matches!(name, "" | "." | "..") {
        bail!("{}", t!("that path is not allowed"));
    }
    let mut out: String =
        name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).take(200).collect();
    // Windows silently drops a trailing dot or space.
    while out.ends_with(['.', ' ']) {
        out.pop();
        out.push('_');
    }
    let stem = out.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    if device {
        out.insert(0, '_');
    }
    Ok(out)
}

/// "photo.png", "photo (2).png", "photo (3).png" and so on.
fn numbered(name: &str) -> impl Iterator<Item = String> + use<> {
    let at = name.rfind('.').filter(|i| *i > 0).unwrap_or(name.len());
    let (stem, ext) = (name[..at].to_string(), name[at..].to_string());
    std::iter::once(name.to_string()).chain((2..10_000).map(move |n| format!("{stem} ({n}){ext}")))
}

/// The first of those names that is still free.
fn unused(root: &Path, name: &str) -> PathBuf {
    numbered(name).map(|n| root.join(n)).find(|p| fs::symlink_metadata(p).is_err()).unwrap_or_else(|| root.join(name))
}

// ---------------------------------------------------------------- Browsing

/// A folder to show: folders first, then by name. `hidden` says what we skip.
pub fn list(path: &str, places: Vec<Place>, hidden: impl Fn(&fs::Metadata, &str) -> bool) -> Folder {
    let mut folder = Folder { path: path.into(), places, ..Default::default() };
    if path.is_empty() {
        return folder;
    }
    let dir = Path::new(path);
    // A place has no parent folder you would want to see, and neither does a drive.
    let is_place = folder.places.iter().any(|p| p.path == path);
    folder.up = dir.parent().filter(|_| !is_place).map(|p| p.to_string_lossy().into_owned());
    let inside = match fs::read_dir(dir) {
        Ok(inside) => inside,
        Err(e) => {
            folder.note = match e.kind() {
                std::io::ErrorKind::PermissionDenied => t!("You are not allowed to open this folder."),
                std::io::ErrorKind::NotFound => t!("This folder no longer exists."),
                _ => t!("This folder will not open."),
            };
            return folder;
        }
    };
    for e in inside.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(meta) = e.metadata() else { continue };
        if meta.is_symlink() || hidden(&meta, &name) {
            continue;
        }
        folder.entries.push(Entry {
            path: e.path().to_string_lossy().into_owned(),
            dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified: seconds(meta.modified().ok()),
            name,
        });
    }
    folder.entries.sort_by_cached_key(|e| (!e.dir, e.name.to_lowercase()));
    if folder.entries.len() > MAX_ENTRIES {
        folder.note = t!("These are the first {} of {}.", MAX_ENTRIES, folder.entries.len());
        folder.entries.truncate(MAX_ENTRIES);
    }
    folder
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn temp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("sidekid-files-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    /// Sends and receives on two threads, with real acknowledgements, and returns what is at the top.
    fn copy(paths: &[PathBuf], to: &Path) -> Result<Vec<PathBuf>> {
        let plan = Plan::new(paths)?;
        let window = Arc::new(Window::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let w = window.clone();
        let t = std::thread::spawn(move || send(&plan, 7, Target::Folder(String::new()), &w, |p| Ok(tx.send(p)?)));
        let mut incoming = None;
        for piece in rx {
            if let Piece::Begin { id, bytes, .. } = piece {
                incoming = Some(Incoming::new(id, bytes, to.into())?);
                continue;
            }
            match incoming.as_mut().unwrap().take(piece)? {
                Step::Ack(n) => window.got(n),
                Step::Nothing => {}
                Step::Finished => break,
            }
        }
        t.join().unwrap()?;
        let done = incoming.unwrap();
        assert_eq!(done.got, done.bytes);
        Ok(done.tops())
    }

    #[test]
    fn two_files_with_the_same_name_both_arrive() {
        let dir = std::env::temp_dir().join(format!("sidekid-same-{}", std::process::id()));
        let (one, two, to) = (dir.join("one"), dir.join("two"), dir.join("to"));
        for d in [&one, &two, &to] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(one.join("photo.png"), b"first").unwrap();
        fs::write(two.join("Photo.png"), b"second").unwrap();
        let plan = Plan::new(&[one.join("photo.png"), two.join("Photo.png")]).unwrap();
        let mut incoming = Incoming::new(1, plan.bytes, to.clone()).unwrap();
        let window = Window::default();
        window.got(u64::MAX / 2);
        send(&plan, 1, Target::Folder(String::new()), &window, |piece| {
            if !matches!(piece, Piece::Begin { .. }) {
                incoming.take(piece)?;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(fs::read(to.join("photo.png")).unwrap(), b"first");
        assert_eq!(fs::read(to.join("Photo (2).png")).unwrap(), b"second");

        // The other side may not be ours: names that only become the same here do not overwrite each other either.
        let mut incoming = Incoming::new(2, 2, to.clone()).unwrap();
        for name in ["a?b/x*.txt", "a?b/x?.txt"] {
            incoming.take(Piece::File { id: 2, path: name.into(), size: 1, modified: 0 }).unwrap();
            incoming.take(Piece::Data { id: 2, bytes: name.as_bytes()[5..6].to_vec() }).unwrap();
        }
        assert_eq!(fs::read(to.join("a_b/x_.txt")).unwrap(), b"*");
        assert_eq!(fs::read(to.join("a_b/x_ (2).txt")).unwrap(), b"?");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn folders_and_large_files_arrive_intact_and_nothing_is_overwritten() {
        let (a, b) = (temp("from"), temp("to"));
        let big: Vec<u8> = (0..5_000_003u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        fs::create_dir_all(a.join("World/empty")).unwrap();
        fs::write(a.join("World/big.bin"), &big).unwrap();
        fs::write(a.join("World/nothing.txt"), b"").unwrap();
        fs::write(a.join("World/.DS_Store"), b"x").unwrap();
        fs::write(a.join("photo é.png"), b"picture").unwrap();
        let paths = [a.join("World"), a.join("photo é.png")];

        assert_eq!(copy(&paths, &b).unwrap(), [b.join("World"), b.join("photo é.png")]);
        assert!(fs::read(b.join("World/big.bin")).unwrap() == big);
        assert!(b.join("World/empty").is_dir() && b.join("World/nothing.txt").is_file());
        assert!(!b.join("World/.DS_Store").exists());
        let time = |p: PathBuf| seconds(fs::metadata(p).unwrap().modified().ok());
        assert_eq!(time(a.join("photo é.png")), time(b.join("photo é.png")));

        fs::write(b.join("photo é.png"), b"already here").unwrap();
        assert_eq!(copy(&paths, &b).unwrap(), [b.join("World (2)"), b.join("photo é (2).png")]);
        assert_eq!(fs::read(b.join("photo é.png")).unwrap(), b"already here");
        assert!(fs::read(b.join("World (2)/big.bin")).unwrap() == big);
    }

    #[test]
    fn nothing_escapes_the_folder() {
        let root = temp("safe");
        for path in ["../gone.txt", "a/../../gone.txt", "/etc/gone", "..", "", "a//b", "a/./b"] {
            let mut i = Incoming::new(1, 1, root.clone()).unwrap();
            assert!(i.take(Piece::File { id: 1, path: path.into(), size: 1, modified: 0 }).is_err(), "{path}");
        }
        for (bad, good) in [("a:b?.txt", "a_b_.txt"), ("C:\\Windows\\x", "C__Windows_x"), ("nul.txt", "_nul.txt"), ("COM1", "_COM1"), ("dot.", "dot_")] {
            assert_eq!(clean(bad).unwrap(), good);
        }
        assert_eq!(clean("Common.txt").unwrap(), "Common.txt");
    }

    #[test]
    fn aborting_leaves_no_partial_files() {
        let root = temp("half");
        let mut i = Incoming::new(1, 100, root.clone()).unwrap();
        i.take(Piece::File { id: 1, path: "game.exe".into(), size: 100, modified: 0 }).unwrap();
        i.take(Piece::Data { id: 1, bytes: vec![1; 40] }).unwrap();
        assert!(i.take(Piece::End { id: 1 }).is_err(), "incomplete");
        assert!(i.take(Piece::Data { id: 1, bytes: vec![1; 61] }).is_err(), "too much");
        drop(i);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    }

    #[test]
    fn the_sender_waits_for_the_receiver_and_can_stop() {
        let a = temp("brake");
        fs::write(a.join("big"), vec![0; 4 << 20]).unwrap();
        let plan = Plan::new(&[a.join("big")]).unwrap();
        let window = Arc::new(Window::default());
        let sent = Arc::new(Mutex::new((0usize, String::new())));
        let (w, s) = (window.clone(), sent.clone());
        let t = std::thread::spawn(move || {
            send(&plan, 1, Target::Clipboard, &w, |p| {
                match p {
                    Piece::Data { bytes, .. } => s.lock().unwrap().0 += bytes.len(),
                    Piece::Cancel { why, .. } => s.lock().unwrap().1 = why,
                    _ => {}
                }
                Ok(())
            })
        });
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(sent.lock().unwrap().0 as u64, WINDOW, "no more than may be in flight");
        window.stop("you stopped it");
        assert!(t.join().unwrap().is_err());
        assert_eq!(sent.lock().unwrap().1, "you stopped it");
    }

    #[test]
    fn browsing_shows_folders_first_and_says_what_goes_wrong() {
        let a = temp("browse");
        fs::create_dir(a.join("summer")).unwrap();
        fs::write(a.join("Apple.txt"), b"12345").unwrap();
        fs::write(a.join(".secret"), b"").unwrap();
        let path = a.to_string_lossy().into_owned();
        let f = list(&path, vec![], |_, n| n.starts_with('.'));
        assert_eq!(f.entries.iter().map(|e| (e.name.as_str(), e.dir, e.size)).collect::<Vec<_>>(), [("summer", true, 0), ("Apple.txt", false, 5)]);
        assert!(f.up.is_some() && f.note.is_empty());
        let place = Place { name: "Desktop".into(), path: path.clone(), disk: None };
        assert!(list(&path, vec![place], |_, _| false).up.is_none());
        assert!(list("/does/not/exist", vec![], |_, _| false).note.contains("no longer exists"));
    }
}
