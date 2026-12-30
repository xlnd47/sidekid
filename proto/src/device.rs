//! A device that may also come in from afar. It gets its own secret at home, over the line that is already safe there.
//!
//! That secret is agreed with ML-KEM, so someone who records everything now and has a quantum computer later still does
//! not know it. Every connection from afar then makes a fresh key: from this secret, a new ML-KEM exchange and the
//! X25519 exchange in Noise together. All three have to be broken to listen in.

use anyhow::{Context, Result};
use hkdf::Hkdf;
use ml_kem::kem::{Decapsulate, Encapsulate, Generate, KeyExport, TryKeyInit};
use ml_kem::ml_kem_768::{DecapsulationKey, EncapsulationKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;

pub type DeviceId = [u8; 16];

/// The sizes of ML-KEM-768.
pub(crate) const OFFER: usize = 1184;
pub(crate) const ANSWER: usize = 1088;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceKey {
    pub id: DeviceId,
    secret: [u8; 32],
}

impl DeviceKey {
    /// Six digits to compare on two screens. They tell nothing about the secret itself.
    pub fn check(&self) -> String {
        let mut four = [0; 4];
        Hkdf::<Sha256>::new(Some(&self.id), &self.secret).expand(b"sidekid check", &mut four).expect("4 bytes is fine");
        let n = u32::from_be_bytes(four) % 1_000_000;
        format!("{:03} {:03}", n / 1000, n % 1000)
    }
}

/// Never in a log.
impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceKey({})", hex::encode(self.id))
    }
}

/// Half of an exchange: waits for the answer of the other side.
pub struct Offer {
    private: DecapsulationKey,
    pub public: Vec<u8>,
}

impl Offer {
    pub fn new() -> Result<Self> {
        let private = DecapsulationKey::try_generate().map_err(|_| anyhow::anyhow!("no randomness available"))?;
        let public = private.encapsulation_key().to_bytes().to_vec();
        Ok(Self { private, public })
    }

    /// The key that only the two sides know. `about` is everything both sides have to agree on.
    fn accept(self, answer: &[u8], own: &[u8], about: &[u8]) -> Result<[u8; 32]> {
        let shared = self.private.decapsulate_slice(answer).ok().context("a strange answer")?;
        Ok(mix(&shared, own, &[about, &self.public, answer]))
    }

    /// On the phone, at home: this is the key from now on.
    pub fn introduced(self, id: DeviceId, answer: &[u8]) -> Result<DeviceKey> {
        Ok(DeviceKey { id, secret: self.accept(answer, b"", &about("introduce", &id))? })
    }

    pub(crate) fn from_afar(self, key: &DeviceKey, answer: &[u8]) -> Result<[u8; 32]> {
        self.accept(answer, &key.secret, &about("afar", &key.id))
    }
}

/// The answer to an offer, and the key.
fn answer(offer: &[u8], own: &[u8], about: &[u8]) -> Result<(Vec<u8>, [u8; 32])> {
    // This also checks that it is a proper key.
    let public = EncapsulationKey::new_from_slice(offer).ok().context("a strange offer")?;
    let (answer, shared) = public.encapsulate();
    let key = mix(&shared, own, &[about, offer, &answer]);
    Ok((answer.to_vec(), key))
}

/// On the pc, at home: a new device, and what it needs to know to have the same key.
pub fn introduce(offer: &[u8]) -> Result<(DeviceKey, Vec<u8>)> {
    let mut id = DeviceId::default();
    getrandom::fill(&mut id).map_err(|e| anyhow::anyhow!("no randomness available: {e}"))?;
    let (answer, secret) = answer(offer, b"", &about("introduce", &id))?;
    Ok((DeviceKey { id, secret }, answer))
}

/// For someone we do not know there is a key too, one that nobody has: then an outsider cannot tell the difference.
pub(crate) fn answer_from_afar(id: &DeviceId, known: Option<DeviceKey>, offer: &[u8]) -> Result<(Vec<u8>, [u8; 32])> {
    let mut nobody = [0; 32];
    getrandom::fill(&mut nobody).map_err(|e| anyhow::anyhow!("no randomness available: {e}"))?;
    answer(offer, &known.map_or(nobody, |k| k.secret), &about("afar", id))
}

fn about(what: &str, id: &DeviceId) -> Vec<u8> {
    [b"sidekid 1 ", what.as_bytes(), b" ", &id[..]].concat()
}

/// As strong as the strongest of the two. Everything that crossed the line counts too, so nobody can swap a part.
fn mix(shared: &[u8], own: &[u8], line: &[&[u8]]) -> [u8; 32] {
    let mut seen = Sha256::new();
    for part in line {
        seen.update((part.len() as u32).to_be_bytes());
        seen.update(part);
    }
    let mut key = [0; 32];
    // `shared` always has the same length, so the two cannot run into each other.
    Hkdf::<Sha256>::new(Some(&seen.finalize()), &[shared, own].concat()).expand(b"sidekid key", &mut key).expect("32 bytes is fine");
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_get_the_same_key_and_nobody_else() {
        let offer = Offer::new().unwrap();
        assert_eq!(offer.public.len(), OFFER);
        let (pc, answer) = introduce(&offer.public).unwrap();
        assert_eq!(answer.len(), ANSWER);
        let phone = offer.introduced(pc.id, &answer).unwrap();
        assert!(phone == pc && !format!("{pc:?}").contains(&hex::encode(pc.secret)));
        assert!(phone.check() == pc.check() && pc.check().len() == 7);
        assert!(DeviceKey { id: [1; 16], ..pc.clone() }.check() != pc.check());

        // A changed answer, or another id, gives another key: ML-KEM does not complain, the line after it does.
        let offer = Offer::new().unwrap();
        let (pc, mut answer) = introduce(&offer.public).unwrap();
        answer[7] ^= 1;
        assert!(offer.introduced(pc.id, &answer).unwrap() != pc);
        let offer = Offer::new().unwrap();
        let (pc, answer) = introduce(&offer.public).unwrap();
        assert!(offer.introduced([1; 16], &answer).unwrap().secret != pc.secret);
        assert!(introduce(&[255; OFFER]).is_err() && introduce(b"short").is_err());
    }

    #[test]
    fn every_connection_has_a_fresh_key() {
        let offer = Offer::new().unwrap();
        let (key, answer) = introduce(&offer.public).unwrap();
        let phone = offer.introduced(key.id, &answer).unwrap();
        let connect = |known: Option<DeviceKey>| {
            let offer = Offer::new().unwrap();
            let (answer, pc) = answer_from_afar(&key.id, known, &offer.public).unwrap();
            (offer.from_afar(&phone, &answer).unwrap(), pc)
        };
        let (a, b) = (connect(Some(key.clone())), connect(Some(key.clone())));
        assert!(a.0 == a.1 && b.0 == b.1 && a.0 != b.0);
        let stranger = connect(None);
        assert!(stranger.0 != stranger.1);
    }
}
