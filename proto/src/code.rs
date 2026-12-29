use anyhow::{Result, bail};
use sha2::{Digest, Sha256};
use sidekid_lang::t;
use std::fmt;

/// No I, L, O or U: too easy to misread.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const LEN: usize = 20;

/// The pairing code: 20 characters, 100 bits. Without it there is no connection.
#[derive(Clone, PartialEq, Eq)]
pub struct PairCode([u8; LEN]);

impl PairCode {
    pub fn generate() -> Result<Self> {
        let mut raw = [0u8; LEN];
        getrandom::fill(&mut raw).map_err(|e| anyhow::anyhow!("no randomness available: {e}"))?;
        // 256 is a multiple of 32, so this is evenly distributed.
        Ok(Self(raw.map(|b| ALPHABET[(b % 32) as usize])))
    }

    pub fn parse(text: &str) -> Result<Self> {
        let mut out = Vec::with_capacity(LEN);
        for c in text.chars() {
            let c = match c.to_ascii_uppercase() {
                ' ' | '-' | '\t' | '\r' | '\n' => continue,
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            if !c.is_ascii() || !ALPHABET.contains(&(c as u8)) {
                bail!("{}", t!("The character '{}' does not belong in a pairing code.", c));
            }
            out.push(c as u8);
        }
        match <[u8; LEN]>::try_from(out) {
            Ok(code) => Ok(Self(code)),
            Err(out) => bail!("{}", t!("The code has {} characters, this one has {}.", LEN, out.len())),
        }
    }

    pub(crate) fn key(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"sidekid pairing 1");
        h.update(self.0);
        h.finalize().into()
    }
}

impl fmt::Display for PairCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, group) in self.0.chunks(4).enumerate() {
            if i > 0 {
                f.write_str("-")?;
            }
            f.write_str(std::str::from_utf8(group).expect("ASCII only"))?;
        }
        Ok(())
    }
}

/// Never the code itself in a log line.
impl fmt::Debug for PairCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairCode(…)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_back_what_it_shows() {
        let code = PairCode::generate().unwrap();
        assert_eq!(PairCode::parse(&code.to_string()).unwrap(), code);
        assert_eq!(PairCode::parse(&code.to_string().to_lowercase().replace('-', " ")).unwrap(), code);
    }

    #[test]
    fn forgives_confusing_letters() {
        let a = PairCode::parse("OIL0-0000-0000-0000-0000").unwrap();
        let b = PairCode::parse("0110-0000-0000-0000-0000").unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn rejects_wrong_codes() {
        assert!(PairCode::parse("ABCD").is_err());
        assert!(PairCode::parse("ABCD-ABCD-ABCD-ABCD-ABC!").is_err());
        assert!(PairCode::parse("ABCD-ABCD-ABCD-ABCD-ABCÉ").is_err());
    }
}
