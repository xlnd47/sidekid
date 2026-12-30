//! Keeps the part for outside running as long as the door is open, and stops it for good when it closes.

use crate::platform::Platform;
use sidekid_away::{Door, Keeper, Told};
use sidekid_proto::Bell;
use std::any::Any;
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const AGAIN: Duration = Duration::from_secs(5);
/// Something that keeps going wrong is not tried more often than this.
const SELDOM: Duration = Duration::from_secs(5 * 60);

/// Started by `Platform::launch_door`. Dropping the leash ends it, whether it wants to or not.
pub struct Started {
    pub orders: Box<dyn std::io::Write + Send>,
    pub words: Box<dyn std::io::Read + Send>,
    pub leash: Box<dyn Any + Send>,
}

struct Shared {
    closed: Mutex<bool>,
    door: Mutex<Door>,
    running: Mutex<Option<(Arc<Keeper>, Box<dyn Any + Send>)>>,
}

/// The door is open as long as this exists.
pub struct Gate(Arc<Shared>);

impl Gate {
    /// `come` gets every line that comes in, and `tell` hears the rest.
    pub fn open(
        platform: Arc<dyn Platform>,
        door: Door,
        come: impl Fn(TcpStream) + Send + 'static,
        tell: impl Fn(Told) + Send + 'static,
    ) -> Self {
        let shared = Arc::new(Shared { closed: Mutex::new(false), door: Mutex::new(door), running: Mutex::new(None) });
        let s = shared.clone();
        std::thread::spawn(move || {
            // A door that has been closed has nothing more to say, also not when it was just about to.
            let tell = |told| {
                let closed = s.closed.lock().unwrap();
                if !*closed {
                    tell(told);
                }
            };
            let closed = || *s.closed.lock().unwrap();
            let mut wait = AGAIN;
            while !closed() {
                let start = Instant::now();
                if let Err(e) = s.stand(&*platform, &come, &tell) {
                    crate::log(&format!("the door does not open: {e:#}"));
                }
                if start.elapsed() > SELDOM {
                    wait = AGAIN;
                }
                let until = Instant::now() + wait;
                while Instant::now() < until && !closed() {
                    std::thread::sleep(Duration::from_millis(100));
                }
                wait = (wait * 2).min(SELDOM);
            }
        });
        Self(shared)
    }

    /// Makes a phone ring. `tell` hears how it went, unless this gives `false`.
    pub fn ring(&self, bell: Bell) -> bool {
        self.0.running.lock().unwrap().as_ref().is_some_and(|(k, _)| k.ring(bell))
    }

    /// From now on only these may come in.
    pub fn allow(&self, lines: Vec<[u8; 32]>) {
        self.0.door.lock().unwrap().allowed = lines.clone();
        let mut running = self.0.running.lock().unwrap();
        if running.as_ref().is_some_and(|(k, _)| !k.allow(lines)) {
            // It starts again with the new list.
            *running = None;
        }
    }
}

impl Shared {
    /// One life of the part for outside.
    fn stand(&self, platform: &dyn Platform, come: &impl Fn(TcpStream), tell: &impl Fn(Told)) -> anyhow::Result<()> {
        let started = platform.launch_door()?;
        let keeper = {
            // Under this lock, so closing or a new list cannot slip in between.
            let mut running = self.running.lock().unwrap();
            if *self.closed.lock().unwrap() {
                return Ok(());
            }
            let door = self.door.lock().unwrap().clone();
            let keeper = Arc::new(Keeper::new(started.orders, door)?);
            *running = Some((keeper.clone(), started.leash));
            keeper
        };
        keeper.listen(started.words, come, tell);
        *self.running.lock().unwrap() = None;
        Ok(())
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        // First this, so that no new one starts after we end the one that runs now.
        *self.0.closed.lock().unwrap() = true;
        if let Some((keeper, _leash)) = self.0.running.lock().unwrap().take() {
            keeper.close();
        }
    }
}
