//! Vinduet. `View` er det, brugeren ser, og ændres kun af hændelser fra motoren.

use crate::{
    catalog::{Catalog, Entry, Status, clock, disc_name},
    engine::{self, Control, Event, Options},
    settings::Settings,
};
use eframe::egui::{
    self, Align, Button, CentralPanel, Color32, CornerRadius, FontData, FontDefinitions,
    FontFamily, Frame, Id, Layout, Margin, Modal, Panel, ProgressBar, RichText, ScrollArea, Sense,
    Stroke, TextStyle, Ui, ViewportCommand,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::Ordering,
        mpsc::{Receiver, channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Drive {
    /// Programmet tager ikke imod diske.
    #[default]
    Idle,
    Waiting,
    /// Disken bliver genkendt.
    Reading,
    Copying {
        number: u32,
        fraction: f32,
        seconds_left: Option<f64>,
        /// Der er ikke læst noget nyt i et stykke tid.
        stuck: bool,
    },
    /// Disken er kopieret og bliver skubbet ud.
    Ejecting {
        number: u32,
    },
}

#[derive(Debug, Default)]
pub struct View {
    pub drive: Drive,
    /// Diske, der skal laves til video. `None` betyder, at de står i kø.
    pub converting: Vec<(u32, Option<f32>)>,
    pub discs: Vec<Entry>,
    /// Den seneste besked til brugeren.
    pub message: Option<String>,
}

impl View {
    pub fn apply(&mut self, event: Event) {
        match event {
            Event::Waiting => self.drive = Drive::Waiting,
            Event::Reading => {
                self.message = None;
                self.drive = Drive::Reading;
            }
            Event::Copying {
                number,
                done,
                total,
                seconds_left,
            } => {
                self.drive = Drive::Copying {
                    number,
                    fraction: done as f32 / total.max(1) as f32,
                    seconds_left,
                    stuck: false,
                };
            }
            Event::Copied { number, .. } => {
                self.drive = Drive::Ejecting { number };
                self.converting.push((number, None));
            }
            Event::Resumed { number } => self.converting.push((number, None)),
            Event::Converting { number, fraction } => {
                for (n, f) in &mut self.converting {
                    if *n == number {
                        *f = Some(fraction as f32);
                    }
                }
            }
            Event::Finished(entry) => {
                self.converting.retain(|(n, _)| *n != entry.number);
                self.discs.retain(|e| e.number != entry.number);
                self.discs.push(entry);
                self.discs.sort_by_key(|e| e.number);
            }
            Event::Note(text) => self.message = Some(text),
        }
    }
}

struct Running {
    control: Arc<Control>,
    events: Receiver<Event>,
    thread: JoinHandle<anyhow::Result<()>>,
    last_event: Instant,
}

pub struct App {
    settings: Settings,
    pub view: View,
    running: Option<Running>,
    asks_to_close: bool,
    may_close: bool,
}

/// Hvad brugeren trykkede på.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Start,
    Stop,
    ChooseFolder,
    KeepOriginals(bool),
    Open(PathBuf),
}

impl App {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        style(&cc.egui_ctx);
        let mut app = Self {
            settings: Settings::load(),
            view: View::default(),
            running: None,
            asks_to_close: false,
            may_close: false,
        };
        app.load_discs();
        app
    }

    fn load_discs(&mut self) {
        match Catalog::open(&self.settings.root) {
            Ok(c) => self.view.discs = c.entries().to_vec(),
            Err(e) => {
                self.view.discs.clear();
                self.view.message = Some(format!("{e:#}"));
            }
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        let options = Options {
            root: self.settings.root.clone(),
            keep_originals: self.settings.keep_originals,
            once: false,
            again: false,
            retry: Duration::from_secs(15 * 60),
        };
        let control = Arc::new(Control::default());
        let (send, events) = channel();
        let (ctx, shared) = (ctx.clone(), control.clone());
        let thread = thread::spawn(move || {
            let report = |event| {
                let _ = send.send(event);
                ctx.request_repaint();
            };
            let result = engine::run(&options, &shared, &report);
            ctx.request_repaint();
            result
        });
        self.view.message = None;
        self.view.converting.clear();
        self.view.drive = Drive::Waiting;
        self.running = Some(Running {
            control,
            events,
            thread,
            last_event: Instant::now(),
        });
    }

    fn receive(&mut self) {
        let Some(running) = &mut self.running else {
            return;
        };
        // Spørg først, om tråden er slut, så dens sidste hændelser også kommer med.
        let ended = running.thread.is_finished();
        for event in running.events.try_iter() {
            // Konverteringen kører for sig selv og siger ikke noget om disken.
            if !matches!(event, Event::Converting { .. }) {
                running.last_event = Instant::now();
            }
            self.view.apply(event);
        }
        if let Drive::Copying { stuck, .. } = &mut self.view.drive {
            *stuck = running.last_event.elapsed() > Duration::from_secs(20);
        }
        if ended && let Some(running) = self.running.take() {
            self.view.drive = Drive::Idle;
            self.view.converting.clear();
            match running.thread.join() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => self.view.message = Some(format!("{e:#}")),
                Err(_) => self.view.message = Some("Programmet fejlede uventet".into()),
            }
        }
    }

    fn act(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Start => self.start(ctx),
            Action::Stop => {
                if let Some(r) = &self.running {
                    r.control.stop.store(true, Ordering::Relaxed);
                }
            }
            Action::ChooseFolder => {
                let dialog = rfd::FileDialog::new().set_directory(&self.settings.root);
                if let Some(folder) = dialog.pick_folder() {
                    self.settings.root = folder;
                    self.view.message = None;
                    self.load_discs();
                    self.save_settings();
                }
            }
            Action::KeepOriginals(keep) => {
                self.settings.keep_originals = keep;
                self.save_settings();
            }
            Action::Open(path) => {
                if let Err(e) = Command::new("open").arg(&path).status() {
                    self.view.message = Some(format!("Kunne ikke åbne mappen: {e}"));
                }
            }
        }
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.settings.save() {
            self.view.message = Some(format!("Valget kunne ikke gemmes: {e:#}"));
        }
    }

    fn handle_close(&mut self, ctx: &egui::Context) {
        let busy = matches!(
            self.view.drive,
            Drive::Reading | Drive::Copying { .. } | Drive::Ejecting { .. }
        ) || !self.view.converting.is_empty();
        if ctx.input(|i| i.viewport().close_requested()) && busy && !self.may_close {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.asks_to_close = true;
        }
        if !self.asks_to_close {
            return;
        }
        Modal::new(Id::unique("luk")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.label(
                RichText::new("Luk, før alt er færdigt?")
                    .strong()
                    .size(16.0),
            );
            ui.add_space(6.0);
            ui.label(
                "Diske, der er kopieret, bliver gjort færdige, næste gang du trykker Start. \
                 En disk, der er ved at blive kopieret, skal sættes i igen.",
            );
            ui.add_space(14.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Bliv her").clicked() {
                    self.asks_to_close = false;
                }
                if ui.button("Luk").clicked() {
                    self.may_close = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            });
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.receive();
        let stopping = self
            .running
            .as_ref()
            .is_some_and(|r| r.control.stop.load(Ordering::Relaxed));
        let status = match (&self.running, stopping) {
            (None, _) => Run::Off,
            (Some(_), false) => Run::On,
            (Some(_), true) => Run::Stopping,
        };
        let action = show(
            ui,
            &self.view,
            status,
            &self.settings.root,
            self.settings.keep_originals,
        );
        if let Some(action) = action {
            self.act(action, &ctx);
        }
        self.handle_close(&ctx);
        if self.running.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    /// Stopper ffmpeg, så det ikke arbejder videre uden et vindue.
    fn on_exit(&mut self) {
        if let Some(running) = &self.running {
            running.control.cancel.store(true, Ordering::Relaxed);
            let started = Instant::now();
            while !running.thread.is_finished() && started.elapsed() < Duration::from_secs(3) {
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Run {
    Off,
    On,
    /// Tager ikke flere diske, men gør de sidste færdige.
    Stopping,
}

/// Tegner hele vinduet og fortæller, hvad brugeren trykkede på.
pub fn show(ui: &mut Ui, view: &View, run: Run, root: &Path, keep: bool) -> Option<Action> {
    let mut action = None;
    // egui maler ikke selv vinduets bund.
    let background = Frame::new().fill(ui.visuals().panel_fill);
    Panel::bottom("valg")
        .frame(background.inner_margin(Margin::symmetric(24, 16)))
        .show(ui, |ui| {
            ui.add_enabled_ui(run == Run::Off, |ui| {
                split(
                    ui,
                    |ui| {
                        if ui.button("Skift mappe …").clicked() {
                            action = Some(Action::ChooseFolder);
                        }
                    },
                    |ui| {
                        let text = format!("Gemmes i {}", short_path(root));
                        ui.add(egui::Label::new(text).truncate());
                    },
                );
                let mut keep = keep;
                let text = "Gem også videoen i original kvalitet (fylder ca. det dobbelte)";
                if ui.checkbox(&mut keep, text).changed() {
                    action = Some(Action::KeepOriginals(keep));
                }
            });
        });
    CentralPanel::default()
        .frame(background.inner_margin(Margin {
            left: 24,
            right: 24,
            top: 20,
            bottom: 0,
        }))
        .show(ui, |ui| {
            drive_card(ui, view, run, &mut action);
            ui.add_space(20.0);
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                if !view.converting.is_empty() {
                    heading(ui, "Laver video");
                    card(ui, |ui| {
                        for (i, (number, fraction)) in view.converting.iter().enumerate() {
                            if i > 0 {
                                ui.separator();
                            }
                            converting_row(ui, *number, *fraction);
                        }
                    });
                    ui.add_space(20.0);
                }
                heading(ui, "Dine diske");
                card(ui, |ui| {
                    if view.discs.is_empty() {
                        ui.weak("Her kommer diskene, når de er færdige.");
                    }
                    for (i, entry) in view.discs.iter().rev().enumerate() {
                        if i > 0 {
                            ui.separator();
                        }
                        disc_row(ui, entry, root, &mut action);
                    }
                });
                ui.add_space(20.0);
            });
        });
    action
}

/// En lys flade, der samler det, der hører sammen.
fn card(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    let visuals = ui.visuals();
    Frame::new()
        .fill(card_fill(ui))
        .stroke(Stroke::new(
            1.0,
            visuals.widgets.noninteractive.bg_stroke.color,
        ))
        .corner_radius(12)
        .inner_margin(16)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui);
        });
}

/// Noget fast til højre og resten af linjen til venstre.
fn split(ui: &mut Ui, right: impl FnOnce(&mut Ui), left: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            right(ui);
            ui.with_layout(Layout::top_down(Align::Min), left);
        });
    });
}

fn drive_card(ui: &mut Ui, view: &View, run: Run, action: &mut Option<Action>) {
    let (title, detail) = drive_text(view.drive, run);
    card(ui, |ui| {
        split(
            ui,
            |ui| {
                let size = egui::vec2(96.0, 36.0);
                if run == Run::Off {
                    let text = RichText::new("Start").color(Color32::WHITE).strong();
                    let button = Button::new(text).fill(accent(ui)).min_size(size);
                    if ui.add(button).clicked() {
                        *action = Some(Action::Start);
                    }
                } else if run == Run::On && ui.add(Button::new("Stop").min_size(size)).clicked() {
                    *action = Some(Action::Stop);
                }
            },
            |ui| {
                ui.label(RichText::new(title).size(22.0).strong());
                ui.label(detail);
            },
        );
        match view.drive {
            Drive::Copying {
                fraction,
                stuck: false,
                ..
            } if fraction > 0.0 && fraction < 1.0 => {
                ui.add_space(10.0);
                bar(ui, fraction);
            }
            Drive::Reading | Drive::Copying { .. } => {
                ui.add_space(10.0);
                busy_bar(ui);
            }
            _ => {}
        }
        if let Some(message) = &view.message {
            ui.add_space(8.0);
            ui.colored_label(warning(ui), message);
        }
    });
}

fn drive_text(drive: Drive, run: Run) -> (String, String) {
    let stopping = run == Run::Stopping;
    match drive {
        Drive::Reading => ("Læser disken".into(), "Det kan tage et øjeblik.".into()),
        Drive::Copying {
            number,
            fraction,
            seconds_left,
            stuck,
        } => {
            let mut detail = if fraction >= 1.0 {
                "Prøver ridsede steder igen. Det kan tage op til et kvarter.".into()
            } else {
                let mut parts = vec![format!("{:.0} %", fraction * 100.0)];
                if stuck {
                    parts.push("et svært sted på disken, det kan tage nogle minutter".into());
                } else if let Some(seconds) = seconds_left {
                    parts.push(time_left(seconds));
                }
                parts.join(", ")
            };
            if stopping {
                detail += "\nStopper, når disken er kopieret, og videoerne er færdige.";
            }
            (format!("Kopierer {}", disc_name(number)), detail)
        }
        _ if stopping => (
            "Stopper".into(),
            "Tager ikke flere diske, men gør de sidste videoer færdige.".into(),
        ),
        Drive::Idle => (
            "Klar".into(),
            "Tryk Start, og sæt den første dvd i drevet.".into(),
        ),
        Drive::Waiting => (
            "Sæt en dvd i".into(),
            "Siger macOS, at disken er tom, så klik på Ignorer.".into(),
        ),
        Drive::Ejecting { number } => (
            format!("{} er kopieret", disc_name(number)),
            "Tag disken ud. Videoen laves i baggrunden.".into(),
        ),
    }
}

fn time_left(seconds: f64) -> String {
    match (seconds / 60.0).ceil() as u64 {
        0 | 1 => "under et minut tilbage".into(),
        minutes => format!("ca. {minutes} min. tilbage"),
    }
}

fn converting_row(ui: &mut Ui, number: u32, fraction: Option<f32>) {
    split(
        ui,
        |ui| {
            match fraction {
                Some(f) => ui.label(format!("{:.0} %", f * 100.0)),
                None => ui.weak("I kø"),
            };
        },
        |ui| {
            ui.strong(disc_name(number));
        },
    );
    if let Some(fraction) = fraction {
        bar(ui, fraction);
    }
}

fn disc_row(ui: &mut Ui, entry: &Entry, root: &Path, action: &mut Option<Action>) {
    let name = disc_name(entry.number);
    let mut detail = Vec::new();
    if entry.recordings > 0 {
        detail.push(clock(entry.seconds));
    }
    if entry.recordings > 1 {
        detail.push(format!("{} optagelser", entry.recordings));
    }
    if !entry.note.is_empty() {
        detail.push(entry.note.clone());
    }
    split(
        ui,
        |ui| {
            let folder = root.join(&name);
            // Er mappen omdøbt eller aldrig lavet, vises den overordnede.
            let folder = if folder.exists() { folder } else { root.into() };
            if ui.button("Vis i Finder").clicked() {
                *action = Some(Action::Open(folder));
            }
        },
        |ui| {
            ui.horizontal(|ui| {
                ui.strong(&name);
                let color = match entry.status {
                    Status::Ok => success(ui),
                    Status::Check | Status::Failed => warning(ui),
                    Status::NoVideo | Status::Protected => ui.visuals().weak_text_color(),
                };
                ui.colored_label(color, status_text(entry.status));
            });
            ui.add(egui::Label::new(RichText::new(detail.join(", ")).weak()).wrap());
        },
    );
}

fn status_text(status: Status) -> &'static str {
    match status {
        Status::Ok => "Færdig",
        Status::Check => "Se den efter",
        Status::NoVideo => "Ingen video",
        Status::Protected => "Kopibeskyttet",
        Status::Failed => "Fejlede",
    }
}

fn heading(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(15.0).strong());
    ui.add_space(6.0);
}

fn bar(ui: &mut Ui, fraction: f32) {
    let fill = accent(ui);
    ui.scope(|ui| {
        // Bjælkens bund skal kunne ses på både kortet og vinduet.
        ui.visuals_mut().extreme_bg_color = ui.visuals().widgets.inactive.weak_bg_fill;
        ui.add(ProgressBar::new(fraction).desired_height(8.0).fill(fill));
    });
}

/// En bjælke, der bevæger sig, når vi arbejder uden at vide, hvor langt vi er.
fn busy_bar(ui: &mut Ui) {
    let size = egui::vec2(ui.available_width(), 8.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let track = ui.visuals().widgets.inactive.weak_bg_fill;
    ui.painter().rect_filled(rect, 4.0, track);
    let phase = (ui.input(|i| i.time) * 1.6).sin() as f32 * 0.5 + 0.5;
    let width = rect.width() * 0.3;
    let left = rect.left() + (rect.width() - width) * phase;
    let part = egui::Rect::from_min_size(egui::pos2(left, rect.top()), egui::vec2(width, 8.0));
    ui.painter().rect_filled(part, 4.0, accent(ui));
    ui.ctx().request_repaint();
}

fn short_path(path: &Path) -> String {
    match std::env::home_dir().and_then(|h| path.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

fn card_fill(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_gray(38)
    } else {
        Color32::WHITE
    }
}

fn accent(_ui: &Ui) -> Color32 {
    Color32::from_rgb(0x1f, 0x6f, 0xd6)
}

fn success(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(0x6c, 0xcf, 0x8e)
    } else {
        Color32::from_rgb(0x1a, 0x7a, 0x3e)
    }
}

fn warning(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(0xf2, 0xb0, 0x5e)
    } else {
        Color32::from_rgb(0x9a, 0x55, 0x00)
    }
}

/// Mac'ens egen skrift og lidt mere luft end egui har som standard.
pub fn style(ctx: &egui::Context) {
    if let Ok(font) = fs::read("/System/Library/Fonts/SFNS.ttf") {
        let mut fonts = FontDefinitions::default();
        fonts
            .font_data
            .insert("mac".into(), Arc::new(FontData::from_owned(font)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "mac".into());
        ctx.set_fonts(fonts);
    }
    ctx.all_styles_mut(|style| {
        for (kind, size) in [(TextStyle::Body, 14.0), (TextStyle::Button, 14.0)] {
            if let Some(font) = style.text_styles.get_mut(&kind) {
                font.size = size;
            }
        }
        let dark = style.visuals.dark_mode;
        style.visuals.weak_text_color = Some(Color32::from_gray(if dark { 170 } else { 95 }));
        style.visuals.panel_fill = Color32::from_gray(if dark { 24 } else { 243 });
        style.visuals.widgets.noninteractive.bg_stroke.color =
            Color32::from_gray(if dark { 58 } else { 220 });
        // Brødtekst skal kunne læses uden anstrengelse.
        style.visuals.widgets.noninteractive.fg_stroke.color =
            Color32::from_gray(if dark { 215 } else { 50 });
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        let widgets = &mut style.visuals.widgets;
        for w in [
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
        ] {
            w.corner_radius = CornerRadius::same(7);
        }
    });
}
