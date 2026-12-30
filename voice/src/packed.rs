//! Audio made small for the internet, with Opus: about 4 kilobytes a second instead of 96.

use sidekid_proto::{VOICE_FRAME, VOICE_RATE};
use unsafe_libopus::*;

/// Bits per second. A voice still sounds natural at this.
const BITRATE: i32 = 32_000;
/// No piece of speech comes near this.
const MOST: usize = 1275;

pub struct Packer(*mut OpusEncoder);
pub struct Unpacker(*mut OpusDecoder);

// Each belongs to one owner, who uses it from one thread at a time.
unsafe impl Send for Packer {}
unsafe impl Send for Unpacker {}

impl Packer {
    /// `None` only if there is no memory left.
    pub fn new() -> Option<Self> {
        let mut wrong = 0;
        let new = unsafe { opus_encoder_create(VOICE_RATE as i32, 1, OPUS_APPLICATION_VOIP, &mut wrong) };
        if new.is_null() || wrong != 0 {
            return None;
        }
        unsafe {
            opus_encoder_ctl!(new, OPUS_SET_BITRATE_REQUEST, BITRATE);
            opus_encoder_ctl!(new, OPUS_SET_SIGNAL_REQUEST, OPUS_SIGNAL_VOICE);
            // Half the most: the pc of the child is busy with a game.
            opus_encoder_ctl!(new, OPUS_SET_COMPLEXITY_REQUEST, 5);
        }
        Some(Self(new))
    }

    /// One piece of 20 milliseconds, as it comes from the microphone.
    pub fn pack(&mut self, frame: &[u8]) -> Option<Vec<u8>> {
        let samples: Vec<i16> = frame.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect();
        if samples.len() != VOICE_FRAME {
            return None;
        }
        let mut out = vec![0u8; MOST];
        // Safe: both buffers are as long as we say.
        let n = unsafe { opus_encode(self.0, samples.as_ptr(), VOICE_FRAME as i32, out.as_mut_ptr(), MOST as i32) };
        out.truncate(usize::try_from(n).ok().filter(|n| *n > 0)?);
        Some(out)
    }
}

impl Unpacker {
    pub fn new() -> Option<Self> {
        let mut wrong = 0;
        let new = unsafe { opus_decoder_create(VOICE_RATE as i32, 1, &mut wrong) };
        (!new.is_null() && wrong == 0).then_some(Self(new))
    }

    /// `None` for something that is not one piece of audio of the right length.
    pub fn unpack(&mut self, small: &[u8]) -> Option<Vec<u8>> {
        if small.is_empty() || small.len() > MOST {
            return None;
        }
        let mut samples = [0i16; VOICE_FRAME];
        // Safe: Opus refuses whatever does not fit in this many samples.
        let n = unsafe { opus_decode(self.0, small.as_ptr(), small.len() as i32, samples.as_mut_ptr(), VOICE_FRAME as i32, 0) };
        (n == VOICE_FRAME as i32).then(|| samples.iter().flat_map(|s| s.to_le_bytes()).collect())
    }
}

impl Drop for Packer {
    fn drop(&mut self) {
        unsafe { opus_encoder_destroy(self.0) }
    }
}

impl Drop for Unpacker {
    fn drop(&mut self) {
        unsafe { opus_decoder_destroy(self.0) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_voice_gets_small_and_comes_back_the_same() {
        let (mut packer, mut unpacker) = (Packer::new().unwrap(), Unpacker::new().unwrap());
        let mut at = 0u32;
        let (mut small, mut heard) = (0, vec![]);
        for _ in 0..100 {
            // Something like a voice: a tone with overtones that swells and fades.
            let frame: Vec<u8> = (0..VOICE_FRAME)
                .flat_map(|_| {
                    let t = at as f32 / VOICE_RATE as f32;
                    at += 1;
                    let v: f32 = (1..6).map(|h| (t * 180.0 * h as f32 * std::f32::consts::TAU).sin() / h as f32).sum();
                    (((v * 0.25 * (0.6 + 0.4 * (t * 20.0).sin())) * 32767.0) as i16).to_le_bytes()
                })
                .collect();
            let packed = packer.pack(&frame).unwrap();
            small += packed.len();
            let back = unpacker.unpack(&packed).unwrap();
            assert_eq!(back.len(), frame.len());
            heard.extend(back.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0));
        }
        // Two seconds.
        assert!(small < 12_000, "{small} bytes");
        let strength = (heard.iter().map(|v| v * v).sum::<f32>() / heard.len() as f32).sqrt();
        assert!((0.1..0.3).contains(&strength), "{strength}");
        let ups = heard[VOICE_RATE as usize..].windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        assert!((170..190).contains(&ups), "{ups} Hz");
    }

    #[test]
    fn nonsense_does_no_harm() {
        let mut unpacker = Unpacker::new().unwrap();
        assert!(unpacker.unpack(&[]).is_none() && unpacker.unpack(&[0; 2000]).is_none());
        let mut x = 1u32;
        for len in 1..600 {
            let junk: Vec<u8> = (0..len).map(|_| { x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (x >> 24) as u8 }).collect();
            if let Some(sound) = unpacker.unpack(&junk) {
                assert_eq!(sound.len(), VOICE_FRAME * 2);
            }
        }
        assert!(Packer::new().unwrap().pack(&[1, 2, 3]).is_none());
    }

    /// Real audio with mistakes in it gets much further into Opus than noise does. More rounds with `ROUNDS=1000000`.
    #[test]
    fn damaged_audio_does_no_harm() {
        let rounds: u32 = std::env::var("ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(5_000);
        let (mut packer, mut unpacker) = (Packer::new().unwrap(), Unpacker::new().unwrap());
        let mut x = std::env::var("SEED").ok().and_then(|r| r.parse().ok()).unwrap_or(1u32) | 1;
        let mut any = move |below: usize| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as usize % below
        };
        let good: Vec<Vec<u8>> = (1..40)
            .map(|i| (0..VOICE_FRAME).flat_map(|n| (((n * i * 7) % 2000) as i16 * (i as i16 % 9)).to_le_bytes()).collect::<Vec<u8>>())
            .map(|f| packer.pack(&f).unwrap())
            .collect();
        for _ in 0..rounds {
            let mut small = good[any(good.len())].clone();
            for _ in 0..=any(4) {
                let at = any(small.len());
                match any(5) {
                    0 => small.truncate(at.max(1)),
                    1 => small.extend_from_within(at..),
                    // The first byte says how the rest has to be read.
                    2 => small[0] = any(256) as u8,
                    _ => small[at] ^= 1 << any(8),
                }
            }
            if let Some(sound) = unpacker.unpack(&small) {
                assert_eq!(sound.len(), VOICE_FRAME * 2);
            }
        }
        assert!(unpacker.unpack(&good[0]).is_some(), "still works afterwards");
    }
}
