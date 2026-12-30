//! What the part for outside and the program itself say to each other, through a pipe.

use crate::Door;
use serde::{Deserialize, Serialize};
use sidekid_proto::Bell;
use std::io::{Error, ErrorKind, Read, Result, Write};

/// One piece of a conversation is never bigger than this.
pub const PIECE: usize = 16 * 1024;
const MOST: usize = PIECE + 1024;

#[derive(Debug, Serialize, Deserialize)]
pub enum Word {
    /// The first thing the part for outside hears.
    Orders(Door),
    /// From now on these devices may come in, and nobody else.
    Allow(Vec<[u8; 32]>),
    /// Whether there is a line to the guide.
    Online(bool),
    /// Someone came in.
    Come { id: u32 },
    Data { id: u32, bytes: Vec<u8> },
    /// That conversation is over.
    Gone { id: u32 },
    /// Let this phone ring, by way of the guide.
    Ring(Bell),
    /// How that went.
    Rang { bell: Bell, how: Rang },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Rang {
    /// Apple passes it on.
    Yes,
    /// There is no Sidekid on that phone any more.
    Gone,
    /// This guide has no key of Apple.
    NoBell,
    /// The guide or Apple could not be reached, or did not want to.
    No,
}

pub fn write(to: &mut impl Write, word: &Word) -> Result<()> {
    let bytes = postcard::to_stdvec(word).map_err(|e| Error::new(ErrorKind::InvalidData, e))?;
    to.write_all(&(bytes.len() as u32).to_le_bytes())?;
    to.write_all(&bytes)?;
    to.flush()
}

/// An error means that the other side is gone, or says things that make no sense. Either way it is over.
pub fn read(from: &mut impl Read) -> Result<Word> {
    let mut len = [0; 4];
    from.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MOST {
        return Err(Error::new(ErrorKind::InvalidData, "too long"));
    }
    let mut bytes = vec![0; len];
    from.read_exact(&mut bytes)?;
    postcard::from_bytes(&bytes).map_err(|e| Error::new(ErrorKind::InvalidData, e))
}
