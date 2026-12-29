//! The maths behind a call, without devices and therefore testable.

use sidekid_proto::{VOICE_FRAME, VOICE_RATE};
use std::collections::VecDeque;

/// This much audio is ready before we start: that absorbs small wifi hiccups.
const BUFFER: usize = VOICE_RATE as usize * 80 / 1000;
/// If it grows beyond this we skip ahead, instead of hearing what was said later and later.
const TOO_MUCH: usize = VOICE_RATE as usize * 300 / 1000;
/// From here on it counts as talking.
const LOUD: f32 = 0.015;
/// How long after the last word the other side is still "talking".
const HOLD: u32 = VOICE_RATE * 250 / 1000;

/// Converts audio to another rate, with a straight line between two points. Plenty for a voice.
struct Resample {
    step: f64,
    at: f64,
    before: f32,
    now: f32,
}

impl Resample {
    fn new(from: u32, to: u32) -> Self {
        Self { step: from as f64 / to.max(1) as f64, at: 1.0, before: 0.0, now: 0.0 }
    }

    fn pull(&mut self, mut source: impl FnMut() -> f32) -> f32 {
        while self.at >= 1.0 {
            self.before = std::mem::replace(&mut self.now, source());
            self.at -= 1.0;
        }
        let out = self.before + (self.now - self.before) * self.at as f32;
        self.at += self.step;
        out
    }

    fn push(&mut self, x: f32, mut out: impl FnMut(f32)) {
        self.before = std::mem::replace(&mut self.now, x);
        while self.at < 1.0 {
            out(self.before + (self.now - self.before) * self.at as f32);
            self.at += self.step;
        }
        self.at -= 1.0;
    }
}

/// From the microphone to pieces of 20 milliseconds.
pub struct Outgoing {
    resample: Resample,
    piece: Vec<u8>,
    /// Fades up and down, so muting does not click.
    gain: f32,
}

impl Outgoing {
    pub fn new(rate: u32) -> Self {
        Self { resample: Resample::new(rate, VOICE_RATE), piece: Vec::with_capacity(VOICE_FRAME * 2), gain: 1.0 }
    }

    pub fn push(&mut self, x: f32, quiet: bool) -> Option<Vec<u8>> {
        let (piece, gain) = (&mut self.piece, &mut self.gain);
        let mut done = None;
        self.resample.push(x, |s| {
            let goal = if quiet { 0.0 } else { 1.0 };
            *gain += (goal - *gain).clamp(-0.004, 0.004);
            let v = (s * *gain).clamp(-1.0, 1.0) * i16::MAX as f32;
            piece.extend_from_slice(&(v as i16).to_le_bytes());
            if piece.len() >= VOICE_FRAME * 2 {
                done = Some(std::mem::replace(piece, Vec::with_capacity(VOICE_FRAME * 2)));
            }
        });
        done
    }
}

/// From the line to the speaker.
pub struct Player {
    voice: VecDeque<f32>,
    tones: VecDeque<f32>,
    resample: Resample,
    filling: bool,
    loud_for: u32,
    ended: bool,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            voice: VecDeque::new(),
            tones: VecDeque::new(),
            resample: Resample::new(VOICE_RATE, VOICE_RATE),
            filling: true,
            loud_for: 0,
            ended: false,
        }
    }
}

impl Player {
    pub fn set_rate(&mut self, rate: u32) {
        self.resample = Resample::new(VOICE_RATE, rate);
    }

    pub fn push(&mut self, frame: &[u8]) {
        if self.ended {
            return;
        }
        self.voice.extend(frame.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0));
        if self.voice.len() > TOO_MUCH {
            self.voice.drain(..self.voice.len() - BUFFER);
        }
    }

    pub fn add_tones(&mut self, tones: Vec<f32>) {
        self.tones.extend(tones);
    }

    /// Nothing more from the other side, only the chime.
    pub fn hang_up(&mut self, tones: Vec<f32>) {
        self.ended = true;
        self.voice.clear();
        self.add_tones(tones);
    }

    pub fn loud(&self) -> bool {
        self.loud_for > 0
    }

    /// The next sample for the speaker, at its own rate.
    pub fn next(&mut self) -> f32 {
        let Self { voice, tones, resample, filling, loud_for, .. } = self;
        resample.pull(|| {
            if *filling && voice.len() >= BUFFER {
                *filling = false;
            }
            let v = if *filling { 0.0 } else { voice.pop_front().unwrap_or(0.0) };
            if voice.is_empty() {
                *filling = true;
            }
            *loud_for = if v.abs() > LOUD { HOLD } else { loud_for.saturating_sub(1) };
            (v + tones.pop_front().unwrap_or(0.0)).clamp(-1.0, 1.0)
        })
    }
}

/// Two tones: up when the microphone opens, down when it closes.
pub fn chime(open: bool) -> Vec<f32> {
    let notes = if open { [587.0, 880.0] } else { [880.0, 587.0] };
    let len = VOICE_RATE as usize * 180 / 1000;
    notes
        .into_iter()
        .flat_map(|hz: f32| {
            (0..len).map(move |i| {
                let t = i as f32 / VOICE_RATE as f32;
                // Starts softly and dies away, like a bell.
                let shape = (t * 150.0).min(1.0) * (-t * 14.0).exp();
                (t * hz * std::f32::consts::TAU).sin() * shape * 0.35
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, secs: f32) -> impl Iterator<Item = f32> {
        (0..(rate as f32 * secs) as usize).map(move |i| (i as f32 / rate as f32 * 440.0 * std::f32::consts::TAU).sin() * 0.5)
    }

    /// Counts how often the wave crosses zero; that gives away the pitch.
    fn pitch(samples: &[f32], rate: u32) -> f32 {
        let ups = samples.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        ups as f32 / (samples.len() as f32 / rate as f32)
    }

    #[test]
    fn a_voice_has_the_same_pitch_on_every_device() {
        for (mic, speaker) in [(48_000, 48_000), (44_100, 48_000), (16_000, 44_100), (96_000, 16_000), (48_000, 192_000)] {
            let mut out = Outgoing::new(mic);
            let mut player = Player::default();
            player.set_rate(speaker);
            let mut heard = vec![];
            for x in tone(mic, 1.0) {
                if let Some(piece) = out.push(x, false) {
                    assert_eq!(piece.len(), VOICE_FRAME * 2);
                    player.push(&piece);
                    heard.extend((0..speaker / 50).map(|_| player.next()));
                }
            }
            let steady = &heard[heard.len() / 4..];
            let hz = pitch(steady, speaker);
            assert!((hz - 440.0).abs() < 6.0, "{mic} -> {speaker}: {hz} Hz");
            assert!(steady.iter().fold(0.0f32, |m, v| m.max(*v)) > 0.4, "{mic} -> {speaker}: too quiet");
        }
    }

    #[test]
    fn a_hiccup_leaves_no_lasting_delay() {
        let mut p = Player::default();
        // Two seconds of audio at once, as after a wifi dip.
        for _ in 0..100 {
            p.push(&[1; VOICE_FRAME * 2]);
        }
        assert!(p.voice.len() <= TOO_MUCH);
        // If the audio drops out it goes quiet, and later starts again cleanly.
        for _ in 0..VOICE_RATE {
            p.next();
        }
        assert!(p.filling && p.next() == 0.0);
    }

    #[test]
    fn muting_and_hearing_back() {
        let mut out = Outgoing::new(VOICE_RATE);
        let pieces: Vec<Vec<u8>> = tone(VOICE_RATE, 0.5).filter_map(|x| out.push(x, true)).collect();
        assert!(pieces.last().unwrap().iter().all(|b| *b == 0), "muted is really silent");

        let mut p = Player::default();
        let loud: Vec<u8> = tone(VOICE_RATE, 0.2).flat_map(|x| ((x * 32767.0) as i16).to_le_bytes()).collect();
        p.push(&loud);
        (0..4800).for_each(|_| _ = p.next());
        assert!(p.loud());
        (0..VOICE_RATE).for_each(|_| _ = p.next());
        assert!(!p.loud());
    }

    #[test]
    fn after_hanging_up_only_the_chime_sounds() {
        let mut p = Player::default();
        p.push(&[90; VOICE_FRAME * 20]);
        p.hang_up(chime(false));
        p.push(&[90; VOICE_FRAME * 20]);
        assert!(p.voice.is_empty());
        let peak = (0..VOICE_RATE / 5).map(|_| p.next().abs()).fold(0.0, f32::max);
        assert!((0.1..0.4).contains(&peak), "{peak}");
    }
}
