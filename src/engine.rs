//! Hele forløbet: vent på en disk, kopiér den, skub den ud, og lav videoen i
//! baggrunden. Appen og terminaludgaven viser hver især de samme hændelser.

use crate::{
    Range, SECTOR,
    catalog::{Catalog, Entry, Status, WORK_DIR, disc_name, replace},
    drive::{self, RawFile},
    pipeline::{Cancelled, Job, process},
    rescue, tools,
};
use anyhow::{Context, Result, bail};
use std::{
    collections::VecDeque,
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone)]
pub enum Event {
    /// Drevet er klar til den næste disk.
    Waiting,
    /// En disk er sat i og bliver genkendt.
    Reading,
    Copying {
        number: u32,
        done: u64,
        total: u64,
        /// `None`, til farten er kendt.
        seconds_left: Option<f64>,
    },
    /// Disken er kopieret, og videoen står i kø.
    Copied {
        number: u32,
        bad_sectors: u64,
    },
    /// En disk fra sidste gang står i kø igen.
    Resumed {
        number: u32,
    },
    Converting {
        number: u32,
        fraction: f64,
    },
    Finished(Entry),
    Note(String),
}

pub struct Options {
    pub root: PathBuf,
    pub keep_originals: bool,
    /// Tag kun én disk.
    pub once: bool,
    /// Tag også diske, der allerede er i kataloget.
    pub again: bool,
    /// Højeste tid på ridsede steder pr. disk.
    pub retry: Duration,
}

#[derive(Default)]
pub struct Control {
    /// Tag ikke flere diske, men gør de kopierede færdige.
    pub stop: AtomicBool,
    /// Afbryd også konverteringen. Den tages op igen næste gang.
    pub cancel: AtomicBool,
}

impl Control {
    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed) || self.cancel.load(Ordering::Relaxed)
    }
}

type Report<'a> = &'a (dyn Fn(Event) + Sync);

struct Engine<'a> {
    options: &'a Options,
    control: &'a Control,
    report: Report<'a>,
    catalog: Mutex<Catalog>,
    /// Holder mappen for os selv, til forløbet slutter.
    _lock: File,
}

impl<'a> Engine<'a> {
    fn open(options: &'a Options, control: &'a Control, report: Report<'a>) -> Result<Self> {
        tools::require("ffmpeg")?;
        tools::require("ffprobe")?;
        let catalog = Mutex::new(Catalog::open(&options.root)?);
        let lock = File::create(options.root.join(WORK_DIR).join("i-brug"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                bail!(
                    "programmet kører allerede med mappen {}",
                    options.root.display()
                )
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        Ok(Self {
            options,
            control,
            report,
            catalog,
            _lock: lock,
        })
    }

    fn note(&self, text: impl Into<String>) {
        (self.report)(Event::Note(text.into()));
    }
}

/// Tager diske, til `control` siger stop, og gør så de sidste videoer færdige.
pub fn run(options: &Options, control: &Control, report: Report) -> Result<()> {
    let engine = Engine::open(options, control, report)?;
    let mut awake = Command::new("caffeinate")
        .args(["-i", "-w", &std::process::id().to_string()])
        .spawn()
        .ok();
    let (queue, jobs) = channel();
    let result = thread::scope(|scope| {
        scope.spawn(|| engine.convert_all(jobs));
        let result = engine
            .resume(&queue)
            .and_then(|()| engine.take_discs(&queue));
        drop(queue);
        result
    });
    if let Some(child) = &mut awake {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

/// Laver video af en rå kopi i stedet for en disk. Filen røres ikke.
pub fn run_file(file: &Path, options: &Options, control: &Control, report: Report) -> Result<()> {
    let engine = Engine::open(options, control, report)?;
    let raw = File::open(file).with_context(|| format!("kunne ikke åbne {}", file.display()))?;
    let ranges = vec![Range::new(0, raw.metadata()?.len() / SECTOR as u64)];
    let fingerprint = rescue::fingerprint(&RawFile(raw), &ranges);
    let number = match engine.number_for(&fingerprint)? {
        Ok(number) => number,
        Err(done) => bail!("filen er allerede taget som {}", disc_name(done)),
    };
    let job = Job {
        number,
        fingerprint,
        ranges,
        bad: Vec::new(),
    };
    match engine.finish(&job, file) {
        Some(e) if e.status != Status::Failed => Ok(()),
        _ => bail!("filen blev ikke behandlet"),
    }
}

impl Engine<'_> {
    fn take_discs(&self, queue: &Sender<Job>) -> Result<()> {
        while !self.control.stopping() {
            (self.report)(Event::Waiting);
            let Some(media) = self.wait_for_disc()? else {
                break;
            };
            (self.report)(Event::Reading);
            match self.take_disc(&media) {
                Ok(Some(job)) => queue.send(job).context("konverteringen er stoppet")?,
                Ok(None) => {}
                Err(e) => self.note(format!("Disken blev ikke kopieret: {e:#}")),
            }
            if let Err(e) = drive::eject() {
                self.note(format!("Tag selv disken ud ({e:#})"));
            }
            if self.options.once {
                break;
            }
            while drive::inserted()?.is_some() && !self.control.stopping() {
                thread::sleep(Duration::from_secs(1));
            }
        }
        Ok(())
    }

    fn wait_for_disc(&self) -> Result<Option<drive::Media>> {
        while !self.control.stopping() {
            if let Some(media) = drive::inserted()? {
                return Ok(Some(media));
            }
            thread::sleep(Duration::from_secs(1));
        }
        Ok(None)
    }

    /// Et nyt nummer, eller nummeret på disken, hvis den allerede er taget.
    fn number_for(&self, fingerprint: &str) -> Result<Result<u32, u32>> {
        let catalog = self.catalog.lock().unwrap();
        match catalog.find_done(fingerprint) {
            Some(done) if !self.options.again => Ok(Err(done.number)),
            _ => Ok(Ok(catalog.next_number()?)),
        }
    }

    fn take_disc(&self, media: &drive::Media) -> Result<Option<Job>> {
        if !media.kind.starts_with("DVD") {
            self.note(format!("{} er ikke en dvd, springer over", media.kind));
            return Ok(None);
        }
        let ranges = drive::tracks()?;
        if ranges.is_empty() {
            self.note("Disken er helt tom");
            return Ok(None);
        }
        let disc = RawFile::open_disc(media)?;
        let fingerprint = rescue::fingerprint(&disc, &ranges);
        let number = match self.number_for(&fingerprint)? {
            Ok(number) => number,
            Err(done) => {
                self.note(format!("Disken er allerede taget som {}", disc_name(done)));
                return Ok(None);
            }
        };
        self.check_space(&ranges)?;

        let work = self.options.root.join(WORK_DIR).join(disc_name(number));
        fs::create_dir_all(&work)?;
        let temp = work.join("raa.partial");
        let file = File::create(&temp)?;
        let mut pace = Pace::default();
        let mut shown = None;
        let mut progress = |done: u64, total: u64| {
            let seconds_left = pace.seconds_left(Instant::now(), done, total);
            let permille = done * 1000 / total.max(1);
            if shown != Some(permille) {
                shown = Some(permille);
                (self.report)(Event::Copying {
                    number,
                    done,
                    total,
                    seconds_left,
                });
            }
        };
        // Det første stykke kan være ridset og tage minutter, så meld med det samme.
        progress(0, ranges.iter().map(Range::len).sum());
        let copied = rescue::copy(&disc, &ranges, &file, self.options.retry, &mut progress);
        let bad = match copied {
            Ok(bad) => bad,
            Err(e) => {
                drop(file);
                fs::remove_dir_all(&work)?;
                return Err(e.into());
            }
        };
        file.sync_all()?;
        let job = Job {
            number,
            fingerprint,
            ranges,
            bad,
        };
        replace(&work.join("job.json"), &serde_json::to_vec_pretty(&job)?)?;
        fs::rename(&temp, work.join("raa.bin"))?;
        (self.report)(Event::Copied {
            number,
            bad_sectors: job.bad.iter().map(Range::len).sum(),
        });
        Ok(Some(job))
    }

    fn check_space(&self, ranges: &[Range]) -> Result<()> {
        let bytes = ranges.iter().map(Range::len).sum::<u64>() * SECTOR as u64;
        // Rå kopi, original og MP4 ligger der på samme tid, og MP4-filen til den
        // forrige disk kan stadig være undervejs.
        let needed = bytes * 4;
        let free = free_space(&self.options.root)?;
        if free < needed {
            bail!(
                "der mangler plads: {} GB fri, men disken kræver {} GB undervejs",
                free / 1_000_000_000,
                needed / 1_000_000_000 + 1
            );
        }
        Ok(())
    }

    /// Sætter diske i kø, som var kopieret, men ikke færdige, da programmet stoppede.
    fn resume(&self, queue: &Sender<Job>) -> Result<()> {
        for dir in fs::read_dir(self.options.root.join(WORK_DIR))? {
            let dir = dir?.path();
            if dir.join("raa.bin").exists() {
                let job: Job = serde_json::from_slice(&fs::read(dir.join("job.json"))?)?;
                (self.report)(Event::Resumed { number: job.number });
                queue.send(job)?;
            } else if dir.join("raa.partial").exists() {
                // En afbrudt kopi er ubrugelig, for disken skal læses forfra.
                fs::remove_dir_all(&dir)?;
            }
        }
        Ok(())
    }

    fn convert_all(&self, jobs: Receiver<Job>) {
        for job in jobs {
            if self.control.cancel.load(Ordering::Relaxed) {
                return;
            }
            let work = self.options.root.join(WORK_DIR).join(disc_name(job.number));
            let entry = self.finish(&job, &work.join("raa.bin"));
            if entry.is_some_and(|e| e.status != Status::Failed)
                && let Err(e) = fs::remove_dir_all(&work)
            {
                self.note(format!("Kunne ikke rydde op i {}: {e}", work.display()));
            }
        }
    }

    /// Laver videoen og skriver resultatet i kataloget. `None`, hvis der ikke er
    /// gemt noget resultat, så den rå kopi skal blive liggende.
    fn finish(&self, job: &Job, raw: &Path) -> Option<Entry> {
        let number = job.number;
        let mut progress = |fraction| {
            (self.report)(Event::Converting { number, fraction });
            !self.control.cancel.load(Ordering::Relaxed)
        };
        let options = self.options;
        let result = process(
            job,
            raw,
            &options.root,
            options.keep_originals,
            &mut progress,
        );
        let entry = match result {
            Ok(entry) => entry,
            Err(e) if e.is::<Cancelled>() => return None,
            Err(e) => Entry {
                number,
                fingerprint: job.fingerprint.clone(),
                status: Status::Failed,
                recordings: 0,
                seconds: 0.0,
                bad_sectors: job.bad.iter().map(Range::len).sum(),
                note: format!("{e:#}"),
            },
        };
        if let Err(e) = self.catalog.lock().unwrap().save(entry.clone()) {
            self.note(format!("Oversigten kunne ikke gemmes: {e:#}"));
            return None;
        }
        (self.report)(Event::Finished(entry.clone()));
        Some(entry)
    }
}

/// Beregner resttiden ud fra farten det seneste halve minut, så et langsomt
/// sted på disken ikke ødelægger skønnet for resten.
#[derive(Default)]
pub struct Pace {
    samples: VecDeque<(Instant, u64)>,
}

impl Pace {
    const WINDOW: Duration = Duration::from_secs(30);

    pub fn seconds_left(&mut self, now: Instant, done: u64, total: u64) -> Option<f64> {
        self.samples.push_back((now, done));
        while self.samples.len() > 2 && now - self.samples[1].0 >= Self::WINDOW {
            self.samples.pop_front();
        }
        let (since, before) = *self.samples.front()?;
        let elapsed = (now - since).as_secs_f64();
        if done <= before || elapsed < 3.0 {
            return None;
        }
        Some(elapsed / (done - before) as f64 * (total - done) as f64)
    }
}

fn free_space(dir: &Path) -> Result<u64> {
    let out = Command::new("df").arg("-k").arg(dir).output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let blocks = text.lines().nth(1).and_then(|l| {
        // Navnet i første kolonne kan indeholde mellemrum, så tæl fra procenttallet.
        let columns: Vec<&str> = l.split_whitespace().collect();
        let percent = columns.iter().position(|c| c.ends_with('%'))?;
        columns.get(percent.checked_sub(1)?)?.parse::<u64>().ok()
    });
    Ok(blocks.context("kunne ikke aflæse ledig plads")? * 1024)
}
