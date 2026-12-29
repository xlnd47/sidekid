//! A new version for the pc, with a signature.
//!
//! The pc only prepares and installs what is signed with the private key kept on the
//! build machine, and only if it is newer. So the pairing code alone is not enough to get
//! another program onto it.

use anyhow::{Context, Result, bail};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sidekid_lang::t;

const CONTEXT: &[u8] = b"sidekid update 1";
/// The public half of the key of whoever built this version; the secret half stays with them. `build.sh` passes it.
/// Without a key, as in a test version, no update is accepted at all.
const PUBLIC: Option<&str> = option_env!("SIDEKID_PUBLIC_KEY");

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Update {
    pub build: u64,
    pub exe: Vec<u8>,
    pub signature: Vec<u8>,
}

impl std::fmt::Debug for Update {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Update({}, {} bytes)", self.build, self.exe.len())
    }
}

fn message(build: u64, exe: &[u8]) -> Vec<u8> {
    [CONTEXT, &build.to_le_bytes(), exe].concat()
}

impl Update {
    pub fn sign(build: u64, exe: Vec<u8>, secret: &[u8; 32]) -> Self {
        let signature = SigningKey::from_bytes(secret).sign(&message(build, &exe)).to_bytes().to_vec();
        Self { build, exe, signature }
    }

    /// May this replace version `current`?
    pub fn check(&self, current: u64) -> Result<()> {
        self.check_with(current, PUBLIC.context(t!("this version does not accept updates"))?)
    }

    fn check_with(&self, current: u64, public: &str) -> Result<()> {
        let key: [u8; 32] = hex::decode(public.trim())?.try_into().ok().context(t!("the public key is not valid"))?;
        let signature = Signature::from_slice(&self.signature).ok().context(t!("the signature is damaged"))?;
        if VerifyingKey::from_bytes(&key)?.verify_strict(&message(self.build, &self.exe), &signature).is_err() {
            bail!("{}", t!("the signature is not correct"));
        }
        if self.build <= current {
            bail!("{}", t!("this version is not newer"));
        }
        Ok(())
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        Ok(postcard::to_stdvec(self)?)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Ok(postcard::from_bytes(bytes)?)
    }
}

/// The half of the key that may be known.
pub fn public_key(secret: &[u8; 32]) -> String {
    hex::encode(SigningKey::from_bytes(secret).verifying_key().to_bytes())
}

/// Creates a new key: the secret half first, then the public one.
pub fn new_key() -> Result<([u8; 32], String)> {
    let mut secret = [0u8; 32];
    getrandom::fill(&mut secret).map_err(|e| anyhow::anyhow!("no randomness available: {e}"))?;
    let public = public_key(&secret);
    Ok((secret, public))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_signed_and_newer_is_allowed() {
        let (secret, public) = new_key().unwrap();
        let good = Update::sign(7, b"program".to_vec(), &secret);
        let again = Update::from_bytes(&good.to_bytes().unwrap()).unwrap();
        assert!(again.check_with(6, &public).is_ok());
        assert!(again.check_with(7, &public).is_err(), "same version");

        let changed = Update { exe: b"something else".to_vec(), ..good.clone() };
        assert!(changed.check_with(6, &public).is_err());
        let renumbered = Update { build: 99, ..good.clone() };
        assert!(renumbered.check_with(6, &public).is_err());
        let (other, _) = new_key().unwrap();
        assert!(Update::sign(8, b"program".to_vec(), &other).check_with(6, &public).is_err());
        assert!(Update { signature: vec![], ..good }.check_with(6, &public).is_err());
    }
}
