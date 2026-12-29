//! Files back and forth. Both directions use the same pieces.

use serde::{Deserialize, Serialize};

/// One piece of a transfer. `id` is chosen by whoever starts it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub enum Piece {
    Begin { id: u32, bytes: u64, files: u32, to: Target },
    /// Paths are always relative, separated by `/`.
    Dir { id: u32, path: String },
    File { id: u32, path: String, size: u64, modified: i64 },
    Data { id: u32, bytes: Vec<u8> },
    End { id: u32 },
    /// Either side can send this, with the reason in plain words.
    Cancel { id: u32, why: String },
}

impl Piece {
    pub fn id(&self) -> u32 {
        match self {
            Piece::Begin { id, .. }
            | Piece::Dir { id, .. }
            | Piece::File { id, .. }
            | Piece::Data { id, .. }
            | Piece::End { id }
            | Piece::Cancel { id, .. } => *id,
        }
    }
}

/// Never a whole load of bytes in a log line.
impl std::fmt::Debug for Piece {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Piece({})", self.id())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Target {
    /// A folder on the receiving side. Empty means the desktop.
    Folder(String),
    /// To paste it afterwards.
    Clipboard,
}

/// A folder on the pc. An empty path is the overview of places.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Folder {
    pub path: String,
    pub up: Option<String>,
    pub entries: Vec<Entry>,
    pub places: Vec<Place>,
    /// For example why the folder will not open.
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub dir: bool,
    pub size: u64,
    pub modified: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Place {
    pub name: String,
    pub path: String,
    /// Free and total, only for a drive.
    pub disk: Option<(u64, u64)>,
}
