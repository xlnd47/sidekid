//! Two rooms with a line between them, to hear on a computer without sound what a call sounds like.

use crate::sound::{Outgoing, Player};
use sidekid_proto::VOICE_RATE;
use std::collections::VecDeque;
use std::f32::consts::PI;

const RATE: usize = VOICE_RATE as usize;

struct Dice(u32);

impl Dice {
    fn throw(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.0 >> 8) as f32 / 8388608.0 - 1.0
    }
}

/// From the speaker to the microphone: straight, and by way of the walls.
struct Air {
    taps: Vec<(usize, f32)>,
    past: VecDeque<f32>,
}

impl Air {
    fn new(strength: f32, delay_ms: usize, seed: u32) -> Self {
        let mut dice = Dice(seed);
        let first = RATE * delay_ms / 1000;
        let mut taps = vec![(first, strength)];
        for _ in 0..20 {
            let far = (dice.throw().abs() * 0.2 * RATE as f32) as usize;
            let left = (-(far as f32) / (0.04 * RATE as f32)).exp();
            taps.push((first + far, strength * 0.35 * dice.throw() * left));
        }
        let most = taps.iter().map(|t| t.0).max().unwrap();
        Self { taps, past: vec![0.0; most + 1].into() }
    }

    fn carry(&mut self, x: f32) -> f32 {
        self.past.push_front(x);
        self.past.pop_back();
        self.taps.iter().map(|(at, by)| self.past[*at] * by).sum()
    }
}

struct Side {
    player: Player,
    out: Outgoing,
    air: [Air; 2],
    /// Does this computer hear everything it plays, or only the call?
    overhears: bool,
    /// How much slower the clock of the microphone runs.
    drift: f64,
    slipped: f64,
    late: Vec<f32>,
    line: VecDeque<(usize, Vec<u8>)>,
    dice: Dice,
    /// What came out of the speaker from the other side, and what went onto the line.
    heard: Vec<f32>,
    sent: Vec<f32>,
    /// What the microphone picked up from the speaker.
    leak: Vec<f32>,
}

impl Side {
    /// `echo`: how loud the speaker is in the microphone.
    fn new(echo: f32, overhears: bool, drift: f64, seed: u32) -> Self {
        Self {
            player: Player::default(),
            out: Outgoing::new(VOICE_RATE),
            air: [Air::new(echo, 35, seed), Air::new(echo, 36, seed + 1)],
            overhears,
            drift,
            slipped: 0.0,
            late: vec![],
            line: VecDeque::new(),
            dice: Dice(seed + 2),
            heard: vec![],
            sent: vec![],
            leak: vec![],
        }
    }

    /// 10 milliseconds: first the speaker, then the microphone, as on a real device.
    fn step(&mut self, at: usize, voice: &[f32], game: &[[f32; 2]], other: &mut VecDeque<(usize, Vec<u8>)>) {
        while self.line.front().is_some_and(|f| f.0 <= at) {
            self.player.push(&self.line.pop_front().unwrap().1);
        }
        let call: Vec<f32> = voice.iter().map(|_| self.player.next()).collect();
        if self.overhears {
            self.late.extend(call.iter().zip(game).map(|(x, g)| x + (g[0] + g[1]) / 2.0));
            // On a busy computer nothing comes now and then, and after that a lot at once.
            if self.dice.throw() > -0.6 {
                self.player.overhear(self.late.drain(..));
            }
        }
        self.out.played(self.player.take_played());
        for (i, v) in voice.iter().enumerate() {
            let leak: f32 = (0..2).map(|side| self.air[side].carry((call[i] + game[i][side]).clamp(-1.0, 1.0) / 2.0)).sum();
            self.leak.push(leak);
            self.slipped += self.drift;
            if self.slipped >= 1.0 {
                self.slipped -= 1.0;
                continue;
            }
            if let Some(piece) = self.out.push(v + leak + self.dice.throw() * 0.0008, false) {
                self.sent.extend(piece.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0));
                other.push_back((at + RATE * 20 / 1000, piece));
            }
        }
        self.heard.extend(call);
    }
}

/// Sounds like talking from afar: a buzz with some hiss, in syllables, with now and then a pause.
fn talking(pitch: f32) -> impl Fn(usize) -> f32 {
    move |i| {
        let t = i as f32 / RATE as f32;
        let syllable = (t * 3.7 * PI).sin().abs() * if t % 3.0 > 2.4 { 0.0 } else { 1.0 };
        let melody = pitch * (1.0 + 0.1 * (t * 2.3).sin());
        let buzz: f32 = (1..16).map(|h| (t * melody * h as f32 * 2.0 * PI).sin() / h as f32).sum();
        (buzz * 0.12 + Dice(i as u32).throw() * 0.02) * syllable
    }
}

/// Bangs to the left and to the right, over music.
fn game(i: usize) -> [f32; 2] {
    let (t, bang) = (i as f32 / RATE as f32, (i / (RATE * 3 / 10)) as u32);
    let music: f32 = [220.0, 277.0, 330.0].iter().map(|hz| (t * hz * 2.0 * PI).sin()).sum::<f32>() * 0.04;
    let boom = Dice(i as u32).throw() * 0.5 * (-(t % 0.3) * 18.0).exp();
    let side = Dice(bang).throw().abs();
    [music + boom * side, music * 0.8 + boom * (1.0 - side)]
}

/// The parent talks from 0 to 5 seconds, and the child from 5 to 9.
fn call(parent: &mut Side, child: &mut Side) {
    let (mother, son) = (talking(200.0), talking(300.0));
    let step = RATE / 100;
    for at in (0..9 * RATE).step_by(step) {
        let says = |voice: &dyn Fn(usize) -> f32, now: bool| (at..at + step).map(|i| if now { voice(i) } else { 0.0 }).collect::<Vec<_>>();
        parent.step(at, &says(&mother, at < 5 * RATE), &vec![[0.0; 2]; step], &mut child.line);
        child.step(at, &says(&son, at > 5 * RATE), &(at..at + step).map(game).collect::<Vec<_>>(), &mut parent.line);
    }
}

fn strength(sound: &[f32], from: usize, to: usize) -> f32 {
    let part = &sound[from * RATE..(to * RATE).min(sound.len())];
    (part.iter().map(|x| x * x).sum::<f32>() / part.len() as f32).sqrt()
}

/// Once the microphone of the parent closed as long as there was sound from the pc. With a speaker on that side, a
/// game or their own voice was enough, and the child heard nothing but ticks.
#[test]
fn both_hear_each_other_through_speakers_with_a_game_on() {
    let hear = |(echo, drift): (f32, f64)| {
        let (mut parent, mut child) = (Side::new(echo, false, 0.0, 5), Side::new(echo, true, drift, 50));
        call(&mut parent, &mut child);
        let name = format!("echo {echo}, drift {drift}");
        let (mother, son): (Vec<f32>, Vec<f32>) = (0..9 * RATE).map(|i| (talking(200.0)(i), talking(300.0)(i))).unzip();
        let through = strength(&child.heard, 1, 5) / strength(&mother, 1, 5);
        assert!((0.75..1.2).contains(&through), "{name}: the child hears {through} of the parent");
        let back = strength(&child.sent, 6, 9) / strength(&son, 6, 9);
        assert!((0.6..1.2).contains(&back), "{name}: the parent hears {back} of the child");
        // While the child is silent: the game and the voice of the parent stay in that room.
        let (leak, left) = (strength(&child.leak, 1, 5), strength(&child.sent, 1, 5));
        assert!(left < 0.001 + leak / 10.0, "{name}: {left} of {leak} comes back to the parent");
        let (leak, left) = (strength(&parent.leak, 6, 9), strength(&parent.sent, 6, 9));
        assert!(left < 0.001 + leak / 10.0, "{name}: {left} of {leak} comes back to the child");
    };
    std::thread::scope(|s| {
        for room in [(0.0, 0.0), (0.5, 0.0), (0.5, 1e-4), (1.0, 0.0)] {
            s.spawn(move || hear(room));
        }
    });
}

/// Without the sound of the whole computer the game comes along, but the voices still get through.
#[test]
fn a_computer_that_only_knows_its_own_sound_still_lets_the_voice_through() {
    let (mut parent, mut child) = (Side::new(0.5, false, 0.0, 5), Side::new(0.5, false, 0.0, 50));
    call(&mut parent, &mut child);
    let mother: Vec<f32> = (0..9 * RATE).map(talking(200.0)).collect();
    assert!(strength(&child.heard, 1, 5) > 0.7 * strength(&mother, 1, 5));
}
