pub mod catalog;
pub mod drive;
pub mod engine;
pub mod pipeline;
pub mod recordings;
pub mod rescue;
pub mod settings;
pub mod tools;
pub mod ui;

/// En dvd-sektor er altid 2048 bytes.
pub const SECTOR: usize = 2048;

/// Et halvåbent interval af sektorer: `start` er med, `end` er ikke.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Range {
    pub start: u64,
    pub end: u64,
}

impl Range {
    pub fn new(start: u64, end: u64) -> Self {
        Self { start, end }
    }
    pub fn len(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
