//! The Mac's side of the call with your child.

use sidekid_voice::Talk;
use std::sync::Mutex;
use std::time::Instant;

struct Current {
    talk: Talk,
    since: Instant,
}

static CURRENT: Mutex<Option<Current>> = Mutex::new(None);

/// Opens the microphone and the sound. Returns what is wrong with the microphone, if anything is.
pub fn start(headphones: bool, send: impl FnMut(Vec<u8>) + Send + 'static) -> anyhow::Result<Option<String>> {
    let talk = Talk::start(!headphones, || {}, send)?;
    let problem = talk.no_mic.clone();
    *CURRENT.lock().unwrap() = Some(Current { talk, since: Instant::now() });
    Ok(problem)
}

pub fn stop() {
    // Let go of the lock first, then drop: dropping closes the microphone.
    let old = CURRENT.lock().unwrap().take();
    drop(old);
}

pub fn hear(frame: &[u8]) {
    if let Some(c) = &*CURRENT.lock().unwrap() {
        c.talk.play(frame);
    }
}

pub fn mute(on: bool) {
    if let Some(c) = &*CURRENT.lock().unwrap() {
        c.talk.mute(on);
    }
}

pub fn headphones(on: bool) {
    if let Some(c) = &*CURRENT.lock().unwrap() {
        c.talk.set_guard(!on);
    }
}

pub struct Now {
    pub secs: u64,
    pub child_speaks: bool,
    /// macOS gives an app without consent no error, only silence.
    pub mic_blocked: bool,
}

pub fn now() -> Option<Now> {
    CURRENT.lock().unwrap().as_ref().map(|c| {
        let secs = c.since.elapsed().as_secs();
        Now { secs, child_speaks: c.talk.hears_voice(), mic_blocked: secs >= 3 && c.talk.mic_is_dead() }
    })
}
