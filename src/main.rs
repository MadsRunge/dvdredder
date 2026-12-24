use anyhow::{Context, Result, bail};
use clap::Parser;
use dvdredder::{
    Range, SECTOR,
    catalog::{Catalog, Entry, Status, WORK_DIR, clock, disc_name, replace},
    drive::{self, RawFile},
    pipeline::{Job, process},
    rescue,
};
use std::{
    fs::{self, File},
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

/// Redder video fra dvd'er, også dem macOS kalder tomme.
///
/// Sæt en disk i, vent til den skubbes ud, og sæt den næste i. Der skrives
/// aldrig til diskene. Skriv q og tryk Enter for at slutte.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Mappen, videoerne lægges i [standard: ~/Movies/DVD-videoer]
    #[arg(long, value_name = "MAPPE")]
    til: Option<PathBuf>,
    /// Gem kun MP4-filerne, når alt er gået godt
    #[arg(long)]
    kun_mp4: bool,
    /// Tag kun én disk
    #[arg(long)]
    en_disk: bool,
    /// Kopiér også diske, der allerede er taget
    #[arg(long)]
    igen: bool,
    /// Hvor mange minutter der højst bruges på ridsede steder pr. disk
    #[arg(long, default_value_t = 15, value_name = "MINUTTER")]
    ridser: u64,
    /// Brug en rå kopi i stedet for en disk
    #[arg(long, value_name = "FIL")]
    fra_fil: Option<PathBuf>,
}

type SharedCatalog = Arc<Mutex<Catalog>>;

fn main() -> Result<()> {
    let args = Args::parse();
    for tool in ["ffmpeg", "ffprobe"] {
        let found = Command::new(tool)
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if found.is_err() {
            bail!("{tool} mangler. Installér det med: brew install ffmpeg");
        }
    }
    let root = match &args.til {
        Some(dir) => dir.clone(),
        None => PathBuf::from(std::env::var("HOME")?).join("Movies/DVD-videoer"),
    };
    let catalog = Arc::new(Mutex::new(Catalog::open(&root)?));
    println!("Videoerne lægges i {}", root.display());

    if let Some(file) = &args.fra_fil {
        return from_file(file, &root, &catalog, &args);
    }

    // Holder Mac'en vågen, så længe programmet kører.
    let _ = Command::new("caffeinate")
        .args(["-i", "-w", &std::process::id().to_string()])
        .spawn();

    let (queue, jobs) = channel();
    resume(&root, &queue)?;
    let worker = {
        let (root, catalog, keep) = (root.clone(), catalog.clone(), !args.kun_mp4);
        thread::spawn(move || convert_all(&jobs, &root, &catalog, keep))
    };
    let result = take_discs(&args, &root, &catalog, &queue);
    drop(queue);
    if !worker.is_finished() {
        say("Gør de sidste videoer færdige ...");
    }
    let _ = worker.join();
    result
}

/// Kopierer diske, til brugeren slutter.
fn take_discs(
    args: &Args,
    root: &Path,
    catalog: &SharedCatalog,
    queue: &Sender<Job>,
) -> Result<()> {
    let quit = Arc::new(AtomicBool::new(false));
    listen_for_quit(quit.clone());
    say("Sæt en dvd i. Skriv q og tryk Enter for at slutte.");
    while !quit.load(Ordering::Relaxed) {
        let Some(media) = drive::inserted()? else {
            thread::sleep(Duration::from_secs(2));
            continue;
        };
        match take_disc(&media, args, root, catalog) {
            Ok(Some(job)) => queue.send(job).context("konverteringen er stoppet")?,
            Ok(None) => {}
            Err(e) => say(&format!("Disken blev ikke kopieret: {e:#}")),
        }
        if let Err(e) = drive::eject() {
            say(&format!("Tag selv disken ud ({e:#})"));
        }
        if args.en_disk {
            break;
        }
        while drive::inserted()?.is_some() && !quit.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_secs(2));
        }
        if !quit.load(Ordering::Relaxed) {
            say("Sæt den næste dvd i, eller skriv q og tryk Enter for at slutte.");
        }
    }
    Ok(())
}

fn take_disc(
    media: &drive::Media,
    args: &Args,
    root: &Path,
    catalog: &SharedCatalog,
) -> Result<Option<Job>> {
    if !media.kind.starts_with("DVD") {
        say(&format!("{} er ikke en dvd, springer over.", media.kind));
        return Ok(None);
    }
    let ranges = drive::tracks()?;
    if ranges.is_empty() {
        say("Disken er helt tom.");
        return Ok(None);
    }
    let disc = RawFile::open_disc(media)?;
    let fingerprint = rescue::fingerprint(&disc, &ranges);
    let number = {
        let catalog = catalog.lock().unwrap();
        if let Some(done) = catalog.find_done(&fingerprint)
            && !args.igen
        {
            let name = disc_name(done.number);
            say(&format!(
                "Disken er allerede taget som {name}, springer over."
            ));
            return Ok(None);
        }
        catalog.next_number()?
    };

    let sectors: u64 = ranges.iter().map(Range::len).sum();
    let bytes = sectors * SECTOR as u64;
    // Rå kopi, original og MP4 ligger der på samme tid, og MP4-filen til den
    // forrige disk kan stadig være undervejs.
    let needed = bytes * 4;
    let free = free_space(root)?;
    if free < needed {
        bail!(
            "der mangler plads: {} GB fri, men disken kræver {} GB undervejs",
            free / 1_000_000_000,
            needed / 1_000_000_000 + 1
        );
    }

    let name = disc_name(number);
    let work = root.join(WORK_DIR).join(&name);
    fs::create_dir_all(&work)?;
    let temp = work.join("raa.partial");
    let file = File::create(&temp)?;
    say(&format!(
        "{name}: kopierer {:.1} GB fra {}",
        bytes as f64 / 1e9,
        media.kind
    ));
    let started = Instant::now();
    let budget = Duration::from_secs(args.ridser * 60);
    let copied = rescue::copy(&disc, &ranges, &file, budget, &mut progress(&name));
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
    let lost: u64 = job.bad.iter().map(Range::len).sum();
    say(&format!(
        "{name}: kopieret på {}, {lost} ulæselige sektorer. Laver video i baggrunden.",
        clock(started.elapsed().as_secs_f64())
    ));
    Ok(Some(job))
}

/// Sætter diske i kø, som var kopieret, men ikke færdige, da programmet stoppede.
fn resume(root: &Path, queue: &Sender<Job>) -> Result<()> {
    for dir in fs::read_dir(root.join(WORK_DIR))? {
        let dir = dir?.path();
        if dir.join("raa.bin").exists() {
            let job: Job = serde_json::from_slice(&fs::read(dir.join("job.json"))?)?;
            say(&format!("{}: fortsætter", disc_name(job.number)));
            queue.send(job)?;
        } else if dir.join("raa.partial").exists() {
            // En afbrudt kopi er ubrugelig, for disken skal læses forfra.
            fs::remove_dir_all(&dir)?;
        }
    }
    Ok(())
}

fn convert_all(jobs: &Receiver<Job>, root: &Path, catalog: &SharedCatalog, keep: bool) {
    for job in jobs {
        let work = root.join(WORK_DIR).join(disc_name(job.number));
        let entry = finish(&job, &work.join("raa.bin"), root, catalog, keep);
        if entry.is_some_and(|e| e.status != Status::Failed)
            && let Err(e) = fs::remove_dir_all(&work)
        {
            say(&format!("Kunne ikke rydde op i {}: {e}", work.display()));
        }
    }
}

/// Laver videoen og skriver resultatet i kataloget. `None`, hvis det ikke blev gemt.
fn finish(
    job: &Job,
    raw: &Path,
    root: &Path,
    catalog: &SharedCatalog,
    keep: bool,
) -> Option<Entry> {
    let name = disc_name(job.number);
    let entry = process(job, raw, root, keep).unwrap_or_else(|e| Entry {
        number: job.number,
        fingerprint: job.fingerprint.clone(),
        status: Status::Failed,
        recordings: 0,
        seconds: 0.0,
        bad_sectors: job.bad.iter().map(Range::len).sum(),
        note: format!("{e:#}"),
    });
    say(&format!(
        "{name}: {} - {} optagelse(r), {} {}",
        entry.status.label(),
        entry.recordings,
        clock(entry.seconds),
        entry.note
    ));
    match catalog.lock().unwrap().save(entry.clone()) {
        Ok(()) => Some(entry),
        Err(e) => {
            say(&format!("{name}: oversigten kunne ikke gemmes: {e:#}"));
            None
        }
    }
}

fn from_file(file: &Path, root: &Path, catalog: &SharedCatalog, args: &Args) -> Result<()> {
    let raw = File::open(file).with_context(|| format!("kunne ikke åbne {}", file.display()))?;
    let ranges = vec![Range::new(0, raw.metadata()?.len() / SECTOR as u64)];
    let fingerprint = rescue::fingerprint(&RawFile(raw), &ranges);
    let number = {
        let catalog = catalog.lock().unwrap();
        if let Some(done) = catalog.find_done(&fingerprint)
            && !args.igen
        {
            bail!("filen er allerede taget som {}", disc_name(done.number));
        }
        catalog.next_number()?
    };
    let job = Job {
        number,
        fingerprint,
        ranges,
        bad: Vec::new(),
    };
    match finish(&job, file, root, catalog, !args.kun_mp4) {
        Some(e) if e.status != Status::Failed => Ok(()),
        _ => bail!("filen blev ikke behandlet"),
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

fn listen_for_quit(quit: Arc<AtomicBool>) {
    thread::spawn(move || {
        for line in io::stdin().lines() {
            if line.is_ok_and(|l| l.trim().eq_ignore_ascii_case("q")) {
                say("Slutter, når den igangværende disk er kopieret.");
                quit.store(true, Ordering::Relaxed);
                return;
            }
        }
    });
}

/// Viser fremdriften på én linje i en terminal, ellers hver tiende procent.
fn progress(name: &str) -> impl FnMut(u64, u64) + use<> {
    let name = name.to_owned();
    let started = Instant::now();
    let live = io::stdout().is_terminal();
    let mut shown = 0;
    move |done, total| {
        let percent = done * 100 / total.max(1);
        let step = if live { 1 } else { 10 };
        if percent < shown + step {
            return;
        }
        shown = percent;
        let left = started.elapsed().as_secs_f64() * (total - done) as f64 / done.max(1) as f64;
        let line = format!("{name}: {percent} % kopieret, ca. {} tilbage", clock(left));
        if live {
            print!("\r\x1b[K{line}");
            let _ = io::stdout().flush();
        } else {
            println!("{line}");
        }
    }
}

fn say(text: &str) {
    if io::stdout().is_terminal() {
        print!("\r\x1b[K");
    }
    println!("{text}");
}
