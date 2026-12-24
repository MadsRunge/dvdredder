//! Brugerens valg, som både appen og terminaludgaven retter sig efter.

use crate::catalog::{default_root, replace};
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Mappen, videoerne lægges i.
    pub root: PathBuf,
    pub keep_originals: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            root: default_root(),
            keep_originals: true,
        }
    }
}

impl Settings {
    fn file() -> Option<PathBuf> {
        let home = std::env::home_dir()?;
        Some(home.join("Library/Application Support/dvdredder/indstillinger.json"))
    }

    pub fn load() -> Self {
        Self::file()
            .and_then(|f| fs::read(f).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        if let Some(file) = Self::file() {
            fs::create_dir_all(file.parent().unwrap_or(&file))?;
            replace(&file, &serde_json::to_vec_pretty(self)?)?;
        }
        Ok(())
    }
}
