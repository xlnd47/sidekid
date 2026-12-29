//! The codec for the picture: H.264, with OpenH264 of Cisco.
//!
//! Its source is free, but in some countries there are patents on H.264. Cisco pays for those, as long as everyone gets
//! the codec from Cisco itself, can turn it off, and sees that it comes from Cisco. So the ready-made downloads (feature
//! `cisco`) do not contain it: each computer fetches it once. Whoever builds Sidekid themselves has it inside (`source`).

use anyhow::Result;
pub use openh264;
use openh264::OpenH264API;
use openh264::decoder::{Decoder, DecoderConfig};
use openh264::encoder::{Encoder, EncoderConfig};

#[cfg(feature = "cisco")]
mod cisco;
#[cfg(feature = "cisco")]
pub use cisco::{prepare, problem};

/// Does the codec have to come from Cisco?
pub const FROM_CISCO: bool = cfg!(feature = "cisco");
/// Cisco asks for exactly this text, next to the button to turn it off.
pub const CREDIT: &str = "OpenH264 Video Codec provided by Cisco Systems, Inc.";

/// Makes sure the codec is in this folder. Only administrators should be able to write there if the program has their
/// rights. `log` hears it when something goes wrong.
#[cfg(not(feature = "cisco"))]
pub fn prepare(_folder: std::path::PathBuf, _log: fn(&str)) {}

/// Why there can be no picture yet, for on the screen.
#[cfg(not(feature = "cisco"))]
pub fn problem() -> Option<String> {
    None
}

fn api() -> Result<OpenH264API> {
    #[cfg(feature = "cisco")]
    return cisco::api();
    #[cfg(not(feature = "cisco"))]
    Ok(OpenH264API::from_source())
}

pub fn encoder(config: EncoderConfig) -> Result<Encoder> {
    Ok(Encoder::with_api_config(api()?, config)?)
}

pub fn decoder() -> Result<Decoder> {
    Ok(Decoder::with_api_config(api()?, DecoderConfig::new())?)
}
