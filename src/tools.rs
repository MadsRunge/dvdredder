//! Finder ffmpeg. En app startet fra Finder får ikke terminalens søgesti med.

use anyhow::{Result, bail};
use std::{env, path::PathBuf};

pub fn find(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path)
        .chain(["/opt/homebrew/bin".into(), "/usr/local/bin".into()])
        .map(|dir| dir.join(name))
        .find(|file| file.is_file())
}

pub fn require(name: &str) -> Result<PathBuf> {
    match find(name) {
        Some(path) => Ok(path),
        None => bail!("{name} mangler. Installér det i Terminal med: brew install ffmpeg"),
    }
}
