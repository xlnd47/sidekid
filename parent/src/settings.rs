//! The link with the pc, kept in your own folder and readable only by you.

use crate::os;
use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sidekid_proto::PairCode;
use std::path::PathBuf;

#[derive(Clone, Serialize, Deserialize)]
pub struct Pairing {
    #[serde(serialize_with = "write_code", deserialize_with = "read_code")]
    pub code: PairCode,
    /// The name of the child, as it appears in the app.
    pub child: String,
    /// An address you typed yourself; without one the app searches the network.
    #[serde(default)]
    pub address: Option<String>,
    /// To wake the pc when it is off.
    #[serde(default)]
    pub card: Option<[u8; 6]>,
    /// Rather smooth than sharp while taking over.
    #[serde(default)]
    pub fast: bool,
    /// The window stays on top, even when you do something else.
    #[serde(default)]
    pub pinned: bool,
    /// Full screen with black borders instead of stretched.
    #[serde(default)]
    pub keep_shape: bool,
    /// You turned off the picture, and with it the codec of Cisco.
    #[serde(default)]
    pub no_picture: bool,
    /// The language you chose; empty follows macOS.
    #[serde(default)]
    pub language: String,
    /// The phones that may come in from outside the house, as far as you know.
    #[serde(default)]
    pub phones: Vec<sidekid_proto::DeviceId>,
}

fn write_code<S: Serializer>(code: &PairCode, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&code.to_string())
}

fn read_code<'de, D: Deserializer<'de>>(d: D) -> Result<PairCode, D::Error> {
    PairCode::parse(&String::deserialize(d)?).map_err(serde::de::Error::custom)
}

/// Where everything of this app is kept.
pub fn folder() -> Result<PathBuf> {
    // For trying things out next to your real link.
    Ok(std::env::var_os("SIDEKID_DIR").map_or_else(os::settings_dir, PathBuf::from))
}

fn path() -> Result<PathBuf> {
    Ok(folder()?.join("pairing.json"))
}

pub fn load() -> Option<Pairing> {
    serde_json::from_slice(&std::fs::read(path().ok()?).ok()?).ok()
}

pub fn save(p: &Pairing) -> Result<()> {
    let path = path()?;
    std::fs::create_dir_all(path.parent().context("no folder")?)?;
    Ok(os::write_private(&path, &serde_json::to_vec_pretty(p)?)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_survives_saving_and_new_settings() {
        let code = PairCode::generate().unwrap();
        let old = format!(r#"{{"code":"{code}","child":"Sam"}}"#);
        let p: Pairing = serde_json::from_str(&old).unwrap();
        assert!(p.code == code && p.child == "Sam" && !p.pinned && p.language.is_empty());
        let again: Pairing = serde_json::from_slice(&serde_json::to_vec(&Pairing { fast: true, ..p }).unwrap()).unwrap();
        assert!(again.fast && again.code == code);
    }
}
