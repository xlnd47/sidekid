//! Files between your Mac and the pc, apart from the window.

use crate::client::News;
use crate::os;
use sidekid_files::{Incoming, Plan, Step, Window};
use sidekid_proto::ToPc;
use sidekid_proto::files::{Piece, Target};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

static NEXT: AtomicU32 = AtomicU32::new(1);
static OUT: Mutex<Option<Out>> = Mutex::new(None);
static IN: Mutex<Option<In>> = Mutex::new(None);

struct Out {
    id: u32,
    window: Arc<Window>,
    done: u64,
    bytes: u64,
    said: Instant,
}

struct In {
    id: u32,
    files: Option<Incoming>,
    said: Instant,
}

pub fn new_id() -> u32 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Everything from the pc ends up here. Every file gets the mark of a download before it has its name, so also when the
/// rest never arrives.
pub fn inbox() -> PathBuf {
    if let Some(dir) = std::env::var_os("SIDEKID_DIR") {
        return PathBuf::from(dir).join("Sidekid");
    }
    os::downloads().join("Sidekid")
}

/// Counts everything and sends it, on its own thread.
pub fn upload(id: u32, paths: Vec<PathBuf>, to: Target, send: impl Fn(ToPc) + Send + 'static, news: impl Fn(News) + Send + 'static) {
    std::thread::spawn(move || {
        let plan = match Plan::new(&paths) {
            Ok(plan) => plan,
            Err(e) => return news(News::FileFailed { id, why: format!("{e:#}") }),
        };
        let window = Arc::new(Window::default());
        *OUT.lock().unwrap() = Some(Out { id, window: window.clone(), done: 0, bytes: plan.bytes, said: Instant::now() });
        news(News::FileProgress { id, done: 0, bytes: plan.bytes });
        let sent = sidekid_files::send(&plan, id, to, &window, |p| {
            send(ToPc::Piece(p));
            Ok(())
        });
        if let Err(e) = sent {
            news(News::FileFailed { id, why: format!("{e:#}") });
        }
    });
}

/// Expects something from the pc with this number.
pub fn expect(id: u32) {
    *IN.lock().unwrap() = Some(In { id, files: None, said: Instant::now() });
}

/// Stops everything, for example when the connection drops. Half files disappear.
pub fn stop(why: &str) {
    if let Some(o) = OUT.lock().unwrap().take() {
        o.window.stop(why);
    }
    *IN.lock().unwrap() = None;
}

/// The pc handled another part of what we send.
pub fn got(id: u32, bytes: u64) -> Option<News> {
    let mut out = OUT.lock().unwrap();
    let o = out.as_mut().filter(|o| o.id == id)?;
    o.window.got(bytes);
    o.done += bytes;
    worth_saying(&mut o.said).then_some(News::FileProgress { id, done: o.done, bytes: o.bytes })
}

/// A piece from the pc.
pub fn take(piece: Piece, reply: impl Fn(ToPc)) -> Option<News> {
    let id = piece.id();
    if let Piece::Cancel { why, .. } = &piece {
        let mut out = OUT.lock().unwrap();
        if let Some(o) = out.take_if(|o| o.id == id) {
            // The sender reports the rest itself.
            o.window.stop(why);
            return None;
        }
    }
    let mut slot = IN.lock().unwrap();
    let i = slot.as_mut().filter(|i| i.id == id)?;
    let result = match (piece, &mut i.files) {
        (Piece::Cancel { why, .. }, _) => {
            *slot = None;
            return Some(News::FileFailed { id, why });
        }
        (Piece::Begin { bytes, .. }, files) => Incoming::new(id, bytes, inbox()).map(|new| {
            *files = Some(new.marked_by(os::mark));
            Step::Nothing
        }),
        (piece, Some(files)) => files.take(piece),
        (_, None) => return None,
    };
    match result {
        Ok(Step::Ack(bytes)) => reply(ToPc::Got { id, bytes }),
        Ok(Step::Nothing) => {}
        Ok(Step::Finished) => {
            let tops = slot.take()?.files?.tops();
            return Some(News::Fetched { id, paths: tops });
        }
        Err(e) => {
            *slot = None;
            let why = format!("{e:#}");
            reply(ToPc::Piece(Piece::Cancel { id, why: why.clone() }));
            return Some(News::FileFailed { id, why });
        }
    }
    let files = i.files.as_ref()?;
    worth_saying(&mut i.said).then_some(News::FileProgress { id, done: files.got, bytes: files.bytes })
}

/// Ten times a second is enough for a progress bar.
fn worth_saying(last: &mut Instant) -> bool {
    let now = last.elapsed() > Duration::from_millis(100);
    if now {
        *last = Instant::now();
    }
    now
}
