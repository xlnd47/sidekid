//! Takes out of the microphone what the speaker of the same device plays: the other side of the call, and on the pc
//! the game as well. Without this you would hear yourself back as soon as somebody wears no headphones.

use sidekid_proto::VOICE_RATE;
use sonora::config::{EchoCanceller, MaxProcessingRate, Pipeline};
use sonora::{AudioProcessing, Config, StreamConfig};

/// It works in steps of 10 milliseconds.
pub const STEP: usize = VOICE_RATE as usize / 100;

pub struct Echo(AudioProcessing);

impl Echo {
    pub fn new() -> Self {
        let one = StreamConfig::new(VOICE_RATE, 1);
        let config = Config {
            pipeline: Pipeline { maximum_internal_processing_rate: MaxProcessingRate::Rate48kHz, ..Default::default() },
            echo_canceller: Some(EchoCanceller::default()),
            ..Default::default()
        };
        Self(AudioProcessing::builder().config(config).capture_config(one).render_config(one).build())
    }

    /// This has just gone to the speaker.
    pub fn played(&mut self, sound: &[f32; STEP]) {
        // What comes back is the same sound: the speaker itself plays on unchanged.
        let _ = self.0.process_render_f32(&[sound], &mut [&mut [0.0; STEP]]);
    }

    /// One step from the microphone, without the echo.
    pub fn clean(&mut self, mic: &[f32; STEP]) -> [f32; STEP] {
        let mut out = [0.0; STEP];
        match self.0.process_capture_f32(&[mic], &mut [&mut out]) {
            Ok(()) => out,
            Err(_) => *mic,
        }
    }
}
