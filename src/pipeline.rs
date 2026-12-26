//! Fra rå kopi til færdige videofiler.

use crate::{
    Range, SECTOR,
    catalog::{Entry, Status, clock, disc_name},
    recordings::{Recording, Scan, Scanner, pack_time},
    tools,
};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub number: u32,
    pub fingerprint: String,
    /// De kopierede områder på disken. De ligger efter hinanden i den rå kopi.
    pub ranges: Vec<Range>,
    /// Sektorer på disken, der ikke kunne læses.
    pub bad: Vec<Range>,
}

/// Brugeren afbrød konverteringen. Den rå kopi er intakt.
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("afbrudt")
    }
}

impl std::error::Error for Cancelled {}

/// Modtager, hvor stor en del der er færdig, og svarer, om arbejdet skal fortsætte.
pub type Progress<'a> = &'a mut dyn FnMut(f64) -> bool;

/// Laver videofiler i `root/DVD nnn`. Den rå kopi røres ikke.
pub fn process(
    job: &Job,
    raw: &Path,
    root: &Path,
    keep_originals: bool,
    progress: Progress,
) -> Result<Entry> {
    if !progress(0.0) {
        bail!(Cancelled);
    }
    let name = disc_name(job.number);
    let scan = scan(raw)?;
    let mut entry = Entry {
        number: job.number,
        fingerprint: job.fingerprint.clone(),
        status: Status::Ok,
        recordings: 0,
        seconds: 0.0,
        bad_sectors: job.bad.iter().map(Range::len).sum(),
        note: String::new(),
    };
    if scan.is_copy_protected() {
        entry.status = Status::Protected;
        entry.note = "Købt film med kopibeskyttelse, sprunget over".into();
        return Ok(entry);
    }
    if scan.recordings.is_empty() {
        entry.status = Status::NoVideo;
        entry.note = "Der blev ikke fundet video på disken".into();
        return Ok(entry);
    }

    let dir = root.join(&name);
    fs::create_dir_all(&dir)?;
    let mut notes = Vec::new();
    let damaged = damaged_sectors(job, &scan);
    if damaged > 0 {
        notes.push(format!("{damaged} ulæselige sektorer i videoen"));
    }

    let total: f64 = scan.recordings.iter().map(Recording::seconds).sum();
    let mut before = 0.0;
    let mut files = Vec::new();
    for (i, recording) in scan.recordings.iter().enumerate() {
        let title = match scan.recordings.len() {
            1 => name.clone(),
            _ => format!("{name} - optagelse {}", i + 1),
        };
        let original = dir.join(format!("{title} (original).mpg"));
        let mp4 = dir.join(format!("{title}.mp4"));
        extract(raw, recording, &original)?;
        convert(&original, &mp4, &mut |seconds| {
            progress(((before + seconds) / total).min(1.0))
        })?;
        before += recording.seconds();
        let got = duration(&mp4)?;
        let want = recording.seconds();
        if (got - want).abs() > (want * 0.01).max(3.0) {
            notes.push(format!(
                "{title} blev {} lang, ventet {}",
                clock(got),
                clock(want)
            ));
        }
        entry.recordings += 1;
        entry.seconds += got;
        files.push((original, mp4));
    }
    if let Err(e) = contact_sheet(&files[0].1, &dir.join(format!("{name} - billeder.jpg"))) {
        eprintln!("{name}: billedoversigten kunne ikke laves: {e:#}");
    }

    if !notes.is_empty() {
        entry.status = Status::Check;
        entry.note = notes.join(", ");
    } else if !keep_originals {
        for (original, _) in &files {
            fs::remove_file(original)?;
        }
    }
    Ok(entry)
}

fn scan(raw: &Path) -> Result<Scan> {
    let file = File::open(raw).with_context(|| format!("kunne ikke åbne {}", raw.display()))?;
    let mut reader = BufReader::with_capacity(1 << 20, file);
    let mut sector = [0; SECTOR];
    let mut scanner = Scanner::default();
    while reader.read_exact(&mut sector).is_ok() {
        scanner.push(&sector);
    }
    Ok(scanner.finish())
}

/// Tæller ulæselige sektorer, der ligger i eller lige efter en optagelse.
fn damaged_sectors(job: &Job, scan: &Scan) -> u64 {
    let mut offset = 0;
    let mut damaged = 0;
    for range in &job.ranges {
        for bad in &job.bad {
            let start = bad.start.max(range.start);
            let end = bad.end.min(range.end);
            if start < end {
                let (from, to) = (start - range.start + offset, end - range.start + offset);
                if scan
                    .recordings
                    .iter()
                    .any(|r| from <= r.end && to > r.start)
                {
                    damaged += end - start;
                }
            }
        }
        offset += range.len();
    }
    damaged
}

fn extract(raw: &Path, recording: &Recording, to: &Path) -> Result<()> {
    let mut input = File::open(raw)?;
    input.seek(SeekFrom::Start(recording.start * SECTOR as u64))?;
    let mut input = BufReader::with_capacity(1 << 20, input);
    let temp = partial(to);
    let mut output = BufWriter::with_capacity(1 << 20, File::create(&temp)?);
    let mut sector = [0; SECTOR];
    for _ in recording.start..recording.end {
        input.read_exact(&mut sector)?;
        if pack_time(&sector).is_some() {
            output.write_all(&sector)?;
        }
    }
    output
        .into_inner()
        .map_err(|e| e.into_error())?
        .sync_all()?;
    fs::rename(temp, to)?;
    Ok(())
}

/// Dvd'en gemmer 50 halvbilleder i sekundet. `bwdif=1` laver hvert af dem til et
/// helt billede, så bevægelserne bliver lige så glidende som på et tv.
fn convert(original: &Path, to: &Path, progress: Progress) -> Result<()> {
    let temp = partial(to);
    let mut child = Command::new(tools::require("ffmpeg")?)
        .args(["-v", "error", "-nostdin", "-y"])
        .args(["-progress", "pipe:1", "-stats_period", "0.5"])
        .args(["-analyzeduration", "100M", "-probesize", "100M", "-i"])
        .arg(original)
        .args(["-map", "0:v:0", "-map", "0:a:0?", "-vf", "bwdif=1"])
        .args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "19"])
        .args(["-pix_fmt", "yuv420p"])
        .args(["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"])
        .arg(&temp)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("kunne ikke starte ffmpeg")?;
    let stdout = child.stdout.take().context("ffmpeg har intet output")?;
    let mut stderr = child.stderr.take().context("ffmpeg har intet output")?;
    // Fejl læses i sin egen tråd, så ffmpeg aldrig går i stå på et fuldt rør.
    let errors = thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
        String::from_utf8_lossy(&text).into_owned()
    });
    let mut reached: f64 = 0.0;
    for line in BufReader::new(stdout).lines() {
        let line = line?;
        let Some(time) = line.strip_prefix("out_time_us=") else {
            continue;
        };
        // ffmpeg skriver N/A, når tiden er ukendt, og tallet kan falde en smule.
        if let Ok(us) = time.trim().parse::<f64>() {
            reached = reached.max(us / 1e6);
        }
        if !progress(reached) {
            child.kill()?;
            child.wait()?;
            fs::remove_file(&temp)?;
            bail!(Cancelled);
        }
    }
    let status = child.wait()?;
    let errors = errors.join().unwrap_or_default();
    if !status.success() {
        bail!("ffmpeg fejlede: {}", last_lines(&errors));
    }
    fs::rename(temp, to)?;
    Ok(())
}

fn duration(video: &Path) -> Result<f64> {
    let out = run(Command::new(tools::require("ffprobe")?)
        .args(["-v", "error", "-select_streams", "v:0"])
        .args(["-show_entries", "stream=duration", "-of", "csv=p=0"])
        .arg(video))?;
    out.trim()
        .parse()
        .with_context(|| format!("kunne ikke måle længden af {}", video.display()))
}

/// Ni billeder fordelt over videoen, så man kan se, hvad der er på disken.
fn contact_sheet(video: &Path, to: &Path) -> Result<()> {
    const IMAGES: u32 = 9;
    let length = duration(video)?;
    let mut command = Command::new(tools::require("ffmpeg")?);
    command.args(["-v", "error", "-nostdin", "-y"]);
    let mut filter = String::new();
    let mut inputs = String::new();
    for i in 0..IMAGES {
        let at = length * (f64::from(i) + 0.5) / f64::from(IMAGES);
        command.args(["-ss", &format!("{at:.2}"), "-i"]).arg(video);
        filter += &format!("[{i}:v]trim=end_frame=1,scale=480:360,setsar=1[p{i}];");
        inputs += &format!("[p{i}]");
    }
    filter += &format!("{inputs}concat=n={IMAGES}:v=1,tile=3x3[ud]");
    command.args(["-filter_complex", &filter, "-map", "[ud]"]);
    command.args(["-frames:v", "1", "-update", "1"]).arg(to);
    run(&mut command).map(drop)
}

/// `film.mp4` bliver til `film.partial.mp4`, indtil filen er færdig.
fn partial(path: &Path) -> PathBuf {
    let extension = path.extension().unwrap_or_default().to_string_lossy();
    path.with_extension(format!("partial.{extension}"))
}

fn run(command: &mut Command) -> Result<String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let out = command
        .output()
        .with_context(|| format!("kunne ikke starte {program}"))?;
    if !out.status.success() {
        let errors = String::from_utf8_lossy(&out.stderr);
        bail!("{program} fejlede: {}", last_lines(&errors));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn last_lines(text: &str) -> String {
    let last: Vec<&str> = text.lines().rev().take(3).collect();
    last.join(" / ")
}
