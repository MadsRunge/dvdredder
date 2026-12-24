//! Husker, hvilke diske der er behandlet, og skriver en liste til mennesker.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

/// Mappen med halvfærdigt arbejde og kataloget.
pub const WORK_DIR: &str = ".arbejde";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Ok,
    Check,
    NoVideo,
    Protected,
    Failed,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::Check => "SE EFTER",
            Self::NoVideo => "INGEN VIDEO",
            Self::Protected => "KOPIBESKYTTET",
            Self::Failed => "FEJL",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub number: u32,
    pub fingerprint: String,
    pub status: Status,
    pub recordings: usize,
    pub seconds: f64,
    pub bad_sectors: u64,
    pub note: String,
}

/// `~/Movies/DVD-videoer`
pub fn default_root() -> PathBuf {
    std::env::home_dir()
        .unwrap_or_default()
        .join("Movies/DVD-videoer")
}

pub fn disc_name(number: u32) -> String {
    format!("DVD {number:03}")
}

pub fn clock(seconds: f64) -> String {
    let s = seconds.round() as u64;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

pub struct Catalog {
    root: PathBuf,
    entries: Vec<Entry>,
}

impl Catalog {
    pub fn open(root: &Path) -> Result<Self> {
        fs::create_dir_all(root.join(WORK_DIR))
            .with_context(|| format!("kunne ikke oprette {}", root.display()))?;
        let path = root.join(WORK_DIR).join("katalog.json");
        let entries = if path.exists() {
            serde_json::from_slice(&fs::read(&path)?)
                .with_context(|| format!("{} kan ikke læses", path.display()))?
        } else {
            Vec::new()
        };
        Ok(Self {
            root: root.into(),
            entries,
        })
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn find_done(&self, fingerprint: &str) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|e| e.fingerprint == fingerprint && e.status != Status::Failed)
    }

    /// Et nummer, som hverken kataloget, en mappe eller ufærdigt arbejde bruger.
    pub fn next_number(&self) -> Result<u32> {
        let mut highest = self.entries.iter().map(|e| e.number).max().unwrap_or(0);
        for dir in [self.root.clone(), self.root.join(WORK_DIR)] {
            for file in fs::read_dir(dir)? {
                let name = file?.file_name();
                let digits = name.to_str().and_then(|n| n.strip_prefix("DVD "));
                let number = digits.and_then(|d| d.split(' ').next()?.parse().ok());
                highest = highest.max(number.unwrap_or(0));
            }
        }
        Ok(highest + 1)
    }

    pub fn save(&mut self, entry: Entry) -> Result<()> {
        self.entries.retain(|e| e.number != entry.number);
        self.entries.push(entry);
        self.entries.sort_by_key(|e| e.number);

        let path = self.root.join(WORK_DIR).join("katalog.json");
        replace(&path, &serde_json::to_vec_pretty(&self.entries)?)?;

        // Mærket forrest får Excel til at vise æ, ø og å rigtigt.
        let mut list =
            String::from("\u{feff}Disk;Status;Optagelser;Længde;Ulæselige sektorer;Bemærkning\n");
        for e in &self.entries {
            writeln!(
                list,
                "{};{};{};{};{};{}",
                disc_name(e.number),
                e.status.label(),
                e.recordings,
                clock(e.seconds),
                e.bad_sectors,
                e.note.replace([';', '\n'], ",")
            )?;
        }
        replace(&self.root.join("oversigt.csv"), list.as_bytes())
    }
}

/// Skriver hele filen, før den gamle erstattes.
pub fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    let temp = path.with_extension("ny");
    fs::write(&temp, bytes)?;
    fs::rename(&temp, path).with_context(|| format!("kunne ikke skrive {}", path.display()))
}
