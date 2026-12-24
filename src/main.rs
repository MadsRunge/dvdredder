use anyhow::Result;
use clap::Parser;
use dvdredder::{
    catalog::{clock, disc_name},
    engine::{self, Control, Event, Options},
    settings::Settings,
};
use std::{
    io::{self, IsTerminal, Write},
    path::PathBuf,
    sync::{Arc, Mutex, atomic::Ordering},
    thread,
    time::Duration,
};

/// Redder video fra dvd'er, også dem macOS kalder tomme.
///
/// Sæt en disk i, vent til den skubbes ud, og sæt den næste i. Der skrives
/// aldrig til diskene. Skriv q og tryk Enter for at slutte.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Mappen, videoerne lægges i [standard: mappen valgt i appen]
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

fn main() -> Result<()> {
    let args = Args::parse();
    let options = Options {
        root: args.til.unwrap_or_else(|| Settings::load().root),
        keep_originals: !args.kun_mp4,
        once: args.en_disk,
        again: args.igen,
        retry: Duration::from_secs(args.ridser * 60),
    };
    println!("Videoerne lægges i {}", options.root.display());
    let control = Arc::new(Control::default());
    let screen = Mutex::new(Screen::default());
    let report = |event| screen.lock().unwrap().show(event);
    match &args.fra_fil {
        Some(file) => engine::run_file(file, &options, &control, &report),
        None => {
            listen_for_quit(control.clone());
            engine::run(&options, &control, &report)
        }
    }
}

fn listen_for_quit(control: Arc<Control>) {
    thread::spawn(move || {
        for line in io::stdin().lines() {
            if line.is_ok_and(|l| l.trim().eq_ignore_ascii_case("q")) {
                println!("Slutter, når de sidste diske er færdige.");
                control.stop.store(true, Ordering::Relaxed);
                return;
            }
        }
    });
}

/// Viser fremdriften på én linje i en terminal, ellers hver tiende procent.
#[derive(Default)]
struct Screen {
    copying: Option<(u32, u64)>,
}

impl Screen {
    fn show(&mut self, event: Event) {
        match event {
            Event::Waiting => say("Sæt en dvd i. Skriv q og tryk Enter for at slutte."),
            Event::Reading => say("Læser disken ..."),
            Event::Copying {
                number,
                done,
                total,
                seconds_left,
            } => {
                let live = io::stdout().is_terminal();
                let percent = done * 100 / total.max(1);
                let step = (number, if live { percent } else { percent / 10 });
                if self.copying.replace(step) == Some(step) {
                    return;
                }
                let name = disc_name(number);
                let left = seconds_left.map(|s| format!(", ca. {} tilbage", clock(s)));
                let line = format!("{name}: {percent} % kopieret{}", left.unwrap_or_default());
                if live {
                    print!("\r\x1b[K{line}");
                    let _ = io::stdout().flush();
                } else {
                    println!("{line}");
                }
            }
            Event::Copied {
                number,
                bad_sectors,
            } => say(&format!(
                "{}: kopieret, {bad_sectors} ulæselige sektorer. Laver video i baggrunden.",
                disc_name(number)
            )),
            Event::Resumed { number } => say(&format!("{}: fortsætter", disc_name(number))),
            Event::Converting { .. } => {}
            Event::Finished(e) => say(&format!(
                "{}: {} - {} optagelse(r), {} {}",
                disc_name(e.number),
                e.status.label(),
                e.recordings,
                clock(e.seconds),
                e.note
            )),
            Event::Note(text) => say(&text),
        }
    }
}

fn say(text: &str) {
    if io::stdout().is_terminal() {
        print!("\r\x1b[K");
    }
    println!("{text}");
}
