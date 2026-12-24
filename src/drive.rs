//! Dvd-drevet, aflæst gennem macOS' eget `drutil`.

use crate::{Range, SECTOR, rescue::SectorSource};
use anyhow::{Context, Result, bail};
use std::{fs::File, io, os::unix::fs::FileExt, process::Command};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Media {
    /// Fx `DVD+R`.
    pub kind: String,
    /// Fx `/dev/disk4`.
    pub device: String,
}

/// Finder den isatte disk i udskriften fra `drutil status`.
pub fn parse_status(text: &str) -> Option<Media> {
    let line = text.lines().find(|l| l.trim_start().starts_with("Type:"))?;
    let (kind, device) = line.trim().strip_prefix("Type:")?.split_once("Name:")?;
    Some(Media {
        kind: kind.trim().into(),
        device: device.trim().into(),
    })
}

/// Finder de beskrevne områder i udskriften fra `drutil trackinfo`.
///
/// På en disk, der ikke er finaliseret, er det sidste spor åbent: `trackSize`
/// dækker også den tomme plads, og det beskrevne slutter ved `nextWritableAddress`.
pub fn parse_tracks(text: &str) -> Vec<Range> {
    let mut tracks: Vec<Vec<(&str, &str)>> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("Track ") && line.ends_with("info:") {
            tracks.push(Vec::new());
        } else if let (Some(track), Some((key, value))) = (tracks.last_mut(), line.split_once(':'))
        {
            track.push((key.trim(), value.trim()));
        }
    }
    tracks.iter().filter_map(|t| written_part(t)).collect()
}

fn written_part(track: &[(&str, &str)]) -> Option<Range> {
    let get = |key| track.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
    let number = |v: &str| v.split_whitespace().next()?.parse::<u64>().ok();
    if get("blank") == Some("true") {
        return None;
    }
    let start = number(get("trackStartAddress")?)?;
    let open_end = get("nextWritableAddress")
        .filter(|v| v.ends_with("(valid)"))
        .and_then(number)
        .filter(|end| *end > start);
    let end = match open_end {
        Some(end) => end,
        None => start + number(get("trackSize")?)?,
    };
    (end > start).then_some(Range { start, end })
}

fn drutil(arg: &str) -> Result<String> {
    let out = Command::new("drutil")
        .arg(arg)
        .output()
        .context("kunne ikke køre drutil")?;
    if !out.status.success() {
        bail!(
            "drutil {arg} fejlede: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn inserted() -> Result<Option<Media>> {
    Ok(parse_status(&drutil("status")?))
}

pub fn tracks() -> Result<Vec<Range>> {
    Ok(parse_tracks(&drutil("trackinfo")?))
}

pub fn eject() -> Result<()> {
    drutil("eject").map(drop)
}

/// En disk eller en rå kopi, åbnet kun til læsning.
pub struct RawFile(pub File);

impl RawFile {
    pub fn open_disc(media: &Media) -> Result<Self> {
        let path = media.device.replacen("/dev/disk", "/dev/rdisk", 1);
        let file = File::open(&path).with_context(|| format!("kunne ikke åbne {path}"))?;
        Ok(Self(file))
    }
}

impl SectorSource for RawFile {
    fn read(&self, start: u64, buf: &mut [u8]) -> io::Result<()> {
        self.0.read_exact_at(buf, start * SECTOR as u64)
    }
}
