//! Two-way talking: microphone to the line, and from the line to the speaker or headphones.
//!
//! The microphone is only open while a `Talk` exists. A chime always sounds at the start and the end,
//! so anyone nearby hears the microphone open or close.

mod echo;
pub mod packed;
#[cfg(test)]
mod room;
mod sound;

use anyhow::{Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, FromSample, Sample, SampleFormat, SizedSample, Stream};
use sidekid_lang::t;
use sound::{Outgoing, Player, chime};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// How long a microphone gets to start up before we say it passes nothing on.
const WARM_UP: Duration = Duration::from_secs(3);

/// Called once on every audio thread, to give it priority.
pub type Boost = fn();

#[derive(Default)]
struct Shared {
    /// Your microphone closed for a moment.
    muted: AtomicBool,
    /// Something other than pure silence has come out of the microphone at least once.
    mic_alive: AtomicBool,
}

pub struct Talk {
    shared: Arc<Shared>,
    player: Arc<Mutex<Player>>,
    stop: mpsc::Sender<()>,
    since: Instant,
    /// If the microphone does not work, this says why; listening still works.
    pub no_mic: Option<String>,
    /// Everything this computer plays stays out of the microphone, not only the other side of the call.
    pub overhears: bool,
}

impl Talk {
    /// Opens audio and microphone. `send` gets a piece for the line every 20 milliseconds.
    pub fn start(boost: Boost, send: impl FnMut(Vec<u8>) + Send + 'static) -> Result<Self> {
        let shared = Arc::new(Shared::default());
        let player = Arc::new(Mutex::new(Player::default()));
        let (stop, stopped) = mpsc::channel::<()>();
        let (ready_tx, ready) = mpsc::channel();
        let (s, p) = (shared.clone(), player.clone());
        // The streams have to stay on the thread where they were made.
        std::thread::Builder::new().name("call".into()).spawn(move || {
            let out = match open_output(p.clone(), boost) {
                Ok(out) => out,
                Err(e) => return drop(ready_tx.send(Err(e))),
            };
            p.lock().unwrap().add_tones(chime(true));
            // If this does not work, at least we know what we play ourselves.
            let room = overhear(p.clone(), boost).ok().flatten();
            let overhears = room.is_some();
            let mic = open_input(s, p.clone(), boost, send);
            let (mic, why) = match mic {
                Ok(mic) => (Some(mic), None),
                // Only the sentence a person understands, not the system error behind it.
                Err(e) => (None, Some(e.to_string())),
            };
            let _ = ready_tx.send(Ok((why, overhears)));
            let _ = stopped.recv();
            // Close the microphone first, then the chime that says it is over.
            drop((mic, room));
            p.lock().unwrap().hang_up(chime(false));
            std::thread::sleep(Duration::from_millis(600));
            drop(out);
        })?;
        let (no_mic, overhears) = ready.recv().context(t!("the sound did not start"))??;
        Ok(Self { shared, player, stop, since: Instant::now(), no_mic, overhears })
    }

    /// A piece of audio from the other side.
    pub fn play(&self, frame: &[u8]) {
        self.player.lock().unwrap().push(frame);
    }

    /// For a phone: its speaker is small, and it is not always against your ear.
    pub fn lift_soft_voices(&self) {
        self.player.lock().unwrap().lift_soft_voices();
    }

    pub fn mute(&self, on: bool) {
        self.shared.muted.store(on, Ordering::Relaxed);
    }

    /// Is the other side talking right now?
    pub fn hears_voice(&self) -> bool {
        self.player.lock().unwrap().loud()
    }

    /// Does the microphone give only pure silence? Then the system is usually blocking it.
    pub fn mic_is_dead(&self) -> bool {
        self.no_mic.is_none() && self.since.elapsed() > WARM_UP && !self.shared.mic_alive.load(Ordering::Relaxed)
    }
}

impl Drop for Talk {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

macro_rules! by_format {
    ($format:expr, $build:ident($($arg:expr),*)) => {
        match $format {
            SampleFormat::F32 => $build::<f32>($($arg),*),
            SampleFormat::I16 => $build::<i16>($($arg),*),
            SampleFormat::I32 => $build::<i32>($($arg),*),
            SampleFormat::U16 => $build::<u16>($($arg),*),
            SampleFormat::F64 => $build::<f64>($($arg),*),
            other => anyhow::bail!("{}", t!("unknown audio format {}", other)),
        }
    };
}

fn open_output(player: Arc<Mutex<Player>>, boost: Boost) -> Result<Stream> {
    let device = cpal::default_host().default_output_device().context(t!("no speaker or headphones found"))?;
    let config = device.default_output_config().context(t!("the speaker does not report its settings"))?;
    let stream = by_format!(config.sample_format(), output_stream(&device, config.config(), player, boost))?;
    stream.play()?;
    Ok(stream)
}

fn output_stream<T: SizedSample + FromSample<f32>>(
    device: &Device,
    config: cpal::StreamConfig,
    player: Arc<Mutex<Player>>,
    boost: Boost,
) -> Result<Stream> {
    let (channels, rate) = (config.channels as usize, config.sample_rate);
    player.lock().unwrap().set_rate(rate);
    let mut boosted = false;
    Ok(device.build_output_stream(
        config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            if !std::mem::replace(&mut boosted, true) {
                boost();
            }
            let mut player = player.lock().unwrap();
            for frame in data.chunks_mut(channels) {
                frame.fill(T::from_sample(player.next()));
            }
        },
        |_| {},
        None,
    )?)
}

/// On Windows an app can hear what the whole computer plays. It goes nowhere: it is only there to take the game out of
/// the microphone.
#[cfg(windows)]
fn overhear(player: Arc<Mutex<Player>>, boost: Boost) -> Result<Option<Stream>> {
    let host = cpal::default_host();
    let device = host.default_output_device().context(t!("no speaker or headphones found"))?;
    // Listening in needs the device itself, not "whatever is the default".
    let device = device.id().ok().and_then(|id| host.device_by_id(&id)).unwrap_or(device);
    let config = device.default_output_config()?;
    let stream = by_format!(config.sample_format(), overhear_stream(&device, config.config(), player, boost))?;
    stream.play()?;
    Ok(Some(stream))
}

#[cfg(windows)]
fn overhear_stream<T: SizedSample>(
    device: &Device,
    config: cpal::StreamConfig,
    player: Arc<Mutex<Player>>,
    boost: Boost,
) -> Result<Stream>
where
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    let mut resample = sound::Resample::new(config.sample_rate, sidekid_proto::VOICE_RATE);
    let mut boosted = false;
    let mut sound = vec![];
    Ok(device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            if !std::mem::replace(&mut boosted, true) {
                boost();
            }
            for frame in data.chunks(channels) {
                let sum: f32 = frame.iter().map(|s| f32::from_sample(*s)).sum();
                resample.push(sum / channels as f32, |x| sound.push(x));
            }
            player.lock().unwrap().overhear(sound.drain(..));
        },
        |_| {},
        None,
    )?)
}

/// Elsewhere this needs a permission of its own, and there nobody is playing a game during the call.
#[cfg(not(windows))]
fn overhear(_: Arc<Mutex<Player>>, _: Boost) -> Result<Option<Stream>> {
    Ok(None)
}

fn open_input(
    shared: Arc<Shared>,
    player: Arc<Mutex<Player>>,
    boost: Boost,
    send: impl FnMut(Vec<u8>) + Send + 'static,
) -> Result<Stream> {
    let device = cpal::default_host().default_input_device().context(t!("no microphone found"))?;
    let config = device.default_input_config().context(t!("no microphone found"))?;
    let stream = by_format!(config.sample_format(), input_stream(&device, config.config(), shared, player, boost, send))
        .context(t!("the microphone will not open"))?;
    stream.play().context(t!("the microphone will not open"))?;
    Ok(stream)
}

fn input_stream<T: SizedSample>(
    device: &Device,
    config: cpal::StreamConfig,
    shared: Arc<Shared>,
    player: Arc<Mutex<Player>>,
    boost: Boost,
    mut send: impl FnMut(Vec<u8>) + Send + 'static,
) -> Result<Stream>
where
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    let mut outgoing = Outgoing::new(config.sample_rate);
    let mut boosted = false;
    Ok(device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            if !std::mem::replace(&mut boosted, true) {
                boost();
            }
            let muted = shared.muted.load(Ordering::Relaxed);
            let played = player.lock().unwrap().take_played();
            outgoing.played(played);
            let mut alive = false;
            for frame in data.chunks(channels) {
                let sum: f32 = frame.iter().map(|s| f32::from_sample(*s)).sum();
                alive |= sum != 0.0;
                if let Some(piece) = outgoing.push(sum / channels as f32, muted) {
                    send(piece);
                }
            }
            if alive {
                shared.mic_alive.store(true, Ordering::Relaxed);
            }
        },
        |_| {},
        None,
    )?)
}
