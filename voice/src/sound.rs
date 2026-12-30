//! The maths behind a call, without devices and therefore testable.

use crate::echo::{Echo, STEP};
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

/// If nothing was overheard for this long, only our own sound counts.
const DEAF: usize = VOICE_RATE as usize / 4;
/// If the sound of the speaker is late, the microphone waits for it, but no longer than this.
const WAIT: usize = VOICE_RATE as usize * 40 / 1000;

/// Converts audio to another rate, with a straight line between two points. Plenty for a voice.
pub struct Resample {
    step: f64,
    at: f64,
    before: f32,
    now: f32,
}

impl Resample {
    pub fn new(from: u32, to: u32) -> Self {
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

    pub fn push(&mut self, x: f32, mut out: impl FnMut(f32)) {
        self.before = std::mem::replace(&mut self.now, x);
        while self.at < 1.0 {
            out(self.before + (self.now - self.before) * self.at as f32);
            self.at += self.step;
        }
        self.at -= 1.0;
    }
}

/// From the microphone to pieces of 20 milliseconds, without what comes out of the speaker.
pub struct Outgoing {
    resample: Resample,
    echo: Echo,
    /// Straight from the microphone, and what the speaker played in the meantime. They go into `echo` step by step,
    /// side by side: if one of the two runs ahead, it loses track.
    mic: VecDeque<f32>,
    speaker: VecDeque<f32>,
    /// The least number of steps that were ready in `speaker` lately, and for how many steps we have been counting.
    least: usize,
    counted: usize,
    piece: Vec<u8>,
    /// Fades up and down, so muting does not click.
    gain: f32,
}

impl Outgoing {
    pub fn new(rate: u32) -> Self {
        Self {
            resample: Resample::new(rate, VOICE_RATE),
            echo: Echo::new(),
            mic: VecDeque::new(),
            speaker: VecDeque::new(),
            least: usize::MAX,
            counted: 0,
            piece: Vec::with_capacity(VOICE_FRAME * 2),
            gain: 1.0,
        }
    }

    /// This has just gone to the speaker.
    pub fn played(&mut self, sound: impl IntoIterator<Item = f32>) {
        self.speaker.extend(sound.into_iter().map(whole));
        self.speaker.drain(..self.speaker.len().saturating_sub(VOICE_RATE as usize));
    }

    pub fn push(&mut self, x: f32, muted: bool) -> Option<Vec<u8>> {
        let mic = &mut self.mic;
        self.resample.push(x, |s| mic.push_back(whole(s)));
        let ready = self.speaker.len() / STEP;
        if self.mic.len() < STEP || ready == 0 && self.mic.len() < STEP + WAIT {
            return None;
        }
        self.least = self.least.min(ready);
        self.counted += 1;
        let mut steps = ready.min(1);
        if self.counted == 100 {
            // No two clocks run equally fast. What was left over for a whole second is not needed anymore.
            steps = steps.max(self.least);
            (self.least, self.counted) = (usize::MAX, 0);
        }
        for _ in 0..steps {
            self.echo.played(&step(&mut self.speaker));
        }
        let goal = if muted { 0.0 } else { 1.0 };
        // Muted, too, it keeps learning what the room sounds like.
        for s in self.echo.clean(&step(&mut self.mic)) {
            self.gain += (goal - self.gain).clamp(-0.004, 0.004);
            let v = (s * self.gain).clamp(-1.0, 1.0) * i16::MAX as f32;
            self.piece.extend_from_slice(&(v as i16).to_le_bytes());
        }
        (self.piece.len() >= VOICE_FRAME * 2)
            .then(|| std::mem::replace(&mut self.piece, Vec::with_capacity(VOICE_FRAME * 2)))
    }
}

/// A game may play louder than loud, and a driver may hand over anything at all.
fn whole(x: f32) -> f32 {
    if x.is_finite() { x.clamp(-1.0, 1.0) } else { 0.0 }
}

fn step(from: &mut VecDeque<f32>) -> [f32; STEP] {
    let mut step = [0.0; STEP];
    step.iter_mut().zip(from.drain(..STEP)).for_each(|(to, x)| *to = x);
    step
}

/// Brings a soft voice up to a level you can hear on the small speaker of a phone, and leaves a loud one alone.
#[derive(Default)]
struct Louder {
    /// How strong the sound has been lately, squared.
    power: f32,
    gain: f32,
}

impl Louder {
    /// The average strength of a voice that is easy to follow.
    const GOAL: f32 = 0.17;
    const MOST: f32 = 12.0;
    /// Softer than this is only noise in the room, and that has to stay soft.
    const NOISE: f32 = 0.0035;

    fn next(&mut self, x: f32) -> f32 {
        /// How much of the way to go per sample, to be nearly there after this many seconds.
        const fn pace(secs: f32) -> f32 {
            1.0 / (secs * VOICE_RATE as f32)
        }
        self.power += (x * x - self.power) * pace(0.06);
        let now = self.power.sqrt();
        let goal = if now > Self::NOISE { (Self::GOAL / now).clamp(1.0, Self::MOST) } else { 1.0 };
        let speed = match () {
            // Too loud hurts, so that goes fast.
            _ if goal < self.gain && now > Self::NOISE => pace(0.02),
            // Between two words it hardly changes; only after a longer silence.
            _ if goal < self.gain => pace(1.5),
            _ => pace(0.12),
        };
        self.gain += (goal - self.gain) * speed;
        soften(x * self.gain.max(1.0))
    }
}

/// Bends the highest peaks instead of cutting them off, because that crackles.
fn soften(x: f32) -> f32 {
    const FROM: f32 = 0.7;
    let over = (x.abs() - FROM).max(0.0) / (1.0 - FROM);
    if over == 0.0 { x } else { (FROM + (1.0 - FROM) * over.tanh()).copysign(x) }
}

/// From the line to the speaker.
pub struct Player {
    voice: VecDeque<f32>,
    tones: VecDeque<f32>,
    resample: Resample,
    filling: bool,
    loud_for: u32,
    ended: bool,
    louder: Option<Louder>,
    /// The voice does not run on here: a gap begins or ends, or we skip ahead. What is left of that jump dies away
    /// in a few milliseconds, because otherwise you hear a tick.
    cut: bool,
    last: f32,
    jump: f32,
    /// What went to the speaker since the microphone last asked.
    played: Vec<f32>,
    /// The same, with everything else the computer plays.
    overheard: Vec<f32>,
    deaf_for: usize,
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
            louder: None,
            cut: false,
            last: 0.0,
            jump: 0.0,
            played: vec![],
            overheard: vec![],
            deaf_for: DEAF,
        }
    }
}

impl Player {
    pub fn set_rate(&mut self, rate: u32) {
        self.resample = Resample::new(VOICE_RATE, rate);
    }

    /// For a small speaker.
    pub fn lift_soft_voices(&mut self) {
        self.louder = Some(Louder::default());
    }

    pub fn push(&mut self, frame: &[u8]) {
        if self.ended {
            return;
        }
        self.voice.extend(frame.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0));
        if self.voice.len() > TOO_MUCH {
            self.voice.drain(..self.voice.len() - BUFFER);
            self.cut = true;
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

    /// Everything the computer plays, our own sound included.
    #[cfg(any(windows, test))]
    pub fn overhear(&mut self, sound: impl Iterator<Item = f32>) {
        self.overheard.extend(sound);
        self.deaf_for = 0;
    }

    /// What the microphone can hear from the speaker, since the last time.
    pub fn take_played(&mut self) -> Vec<f32> {
        let own = std::mem::take(&mut self.played);
        let all = std::mem::take(&mut self.overheard);
        self.deaf_for = if all.is_empty() { (self.deaf_for + own.len()).min(DEAF) } else { 0 };
        if self.deaf_for < DEAF { all } else { own }
    }

    pub fn loud(&self) -> bool {
        self.loud_for > 0
    }

    /// The next sample for the speaker, at its own rate.
    pub fn next(&mut self) -> f32 {
        let Self { voice, tones, resample, filling, loud_for, louder, cut, last, jump, played, .. } = self;
        resample.pull(|| {
            if *filling && voice.len() >= BUFFER {
                (*filling, *cut) = (false, true);
            }
            let next = if *filling { 0.0 } else { voice.pop_front().unwrap_or(0.0) };
            *jump = if std::mem::take(cut) { *last - next } else { *jump * 0.985 };
            if jump.abs() < 1e-4 {
                *jump = 0.0;
            }
            let v = next + *jump;
            *last = v;
            if voice.is_empty() && !*filling {
                (*filling, *cut) = (true, true);
            }
            *loud_for = if v.abs() > LOUD { HOLD } else { loud_for.saturating_sub(1) };
            let heard = louder.as_mut().map_or(v, |l| l.next(v));
            let out = (heard + tones.pop_front().unwrap_or(0.0)).clamp(-1.0, 1.0);
            // Without a microphone nobody comes to fetch this.
            if played.len() < VOICE_RATE as usize {
                played.push(out);
            }
            out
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

    /// The greatest jump between two samples, for a tone of 0.5 at 440 Hz. By itself that is 0.03.
    fn jump(sound: &[f32]) -> f32 {
        sound.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn a_gap_in_the_line_does_not_tick() {
        let mut p = Player::default();
        let (mut heard, mut held) = (vec![], vec![]);
        for (i, piece) in tone(VOICE_RATE, 4.0).collect::<Vec<_>>().chunks(VOICE_FRAME).enumerate() {
            held.extend(piece.iter().flat_map(|x| ((x * 32767.0) as i16).to_le_bytes()));
            // Now and then nothing arrives for half a second, and then everything at once.
            if i % 60 >= 25 {
                p.push(&std::mem::take(&mut held));
            }
            heard.extend(piece.iter().map(|_| p.next()));
        }
        assert!(heard.windows(4800).any(|w| w.iter().all(|x| *x == 0.0)), "there really were gaps");
        assert!(jump(&heard) < 0.05, "{}", jump(&heard));
    }

    #[test]
    fn if_the_computer_goes_deaf_its_own_sound_counts() {
        let mut p = Player::default();
        let second = |p: &mut Player| (0..VOICE_RATE).for_each(|_| _ = p.next());
        second(&mut p);
        assert_eq!(p.take_played().len(), VOICE_RATE as usize);
        p.overhear([0.5; 100].into_iter());
        assert_eq!(p.take_played(), [0.5; 100]);
        // One missed turn is nothing: the rest is still coming.
        (0..480).for_each(|_| _ = p.next());
        assert!(p.take_played().is_empty());
        second(&mut p);
        assert_eq!(p.take_played().len(), VOICE_RATE as usize);
    }

    #[test]
    fn broken_sound_does_no_harm() {
        let odd = [f32::NAN, f32::INFINITY, -9.0, 1e-40, 0.0, 1.0, -1.0, f32::MAX];
        let mut out = Outgoing::new(44_100);
        let mut dice = 1u32;
        for turn in 0..400 {
            dice = dice.wrapping_mul(1664525).wrapping_add(1013904223);
            // Any amount at a time, and for a while nothing at all.
            let much = if turn % 100 > 80 { 0 } else { dice as usize >> 21 };
            out.played((0..much).map(|i| odd[(i * turn) % odd.len()]));
            for i in 0..(dice >> 8) as usize % 900 {
                if let Some(piece) = out.push(odd[(i + turn) % odd.len()], turn % 7 == 0) {
                    assert_eq!(piece.len(), VOICE_FRAME * 2);
                }
            }
        }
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

    /// The strongest and the average sound that comes out for a tone this strong, once it has settled.
    fn lifted(strength: f32) -> (f32, f32) {
        let mut p = Player::default();
        p.lift_soft_voices();
        let mut out = vec![];
        for piece in tone(VOICE_RATE, 1.5).collect::<Vec<_>>().chunks(VOICE_FRAME) {
            p.push(&piece.iter().flat_map(|x| ((x * 2.0 * strength * 32767.0) as i16).to_le_bytes()).collect::<Vec<u8>>());
            out.extend(piece.iter().map(|_| p.next()));
        }
        let steady = &out[out.len() / 2..];
        let average = (steady.iter().map(|v| v * v).sum::<f32>() / steady.len() as f32).sqrt();
        (steady.iter().fold(0.0, |m, v| v.abs().max(m)), average)
    }

    #[test]
    fn a_soft_voice_gets_louder_and_a_loud_one_does_not_crackle() {
        // As soft as someone who sits a bit away from their microphone.
        let (_, soft) = lifted(0.03);
        assert!(soft > 0.14, "still too soft: {soft}");
        let (_, normal) = lifted(0.25);
        assert!((0.14..0.2).contains(&normal), "{normal}");
        let (peak, loud) = lifted(1.0);
        assert!(peak < 1.0 && loud < 0.75, "{peak} {loud}");
        // The hum of a room stays a hum.
        let (_, room) = lifted(0.003);
        assert!(room < 0.003, "{room}");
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
