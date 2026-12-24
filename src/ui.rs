//! Vinduet. `View` er det, brugeren ser, og ændres kun af hændelser fra motoren.

use crate::{
    catalog::{Catalog, Entry, Status, clock, disc_name},
    engine::{self, Control, Event, Options},
    settings::Settings,
};
use eframe::egui::{
    self, Align, Button, CentralPanel, Color32, CornerRadius, FontData, FontDefinitions,
    FontFamily, Frame, Id, Layout, Margin, Modal, Panel, ProgressBar, RichText, ScrollArea, Stroke,
    TextStyle, Ui, ViewportCommand,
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
    Copying {
        number: u32,
        fraction: f32,
        seconds_left: f64,
    },
    /// Disken er kopieret og bliver skubbet ud.
    Ejecting {
        number: u32,
    },
}

#[derive(Debug, Default)]
pub struct View {
    pub drive: Drive,
    /// Diske, der er ved at blive til video, med hvor langt de er.
    pub converting: Vec<(u32, f32)>,
    pub discs: Vec<Entry>,
    /// Den seneste besked til brugeren.
    pub message: Option<String>,
}

impl View {
    pub fn apply(&mut self, event: Event) {
        match event {
            Event::Waiting => self.drive = Drive::Waiting,
            Event::Copying {
                number,
                done,
                total,
                seconds_left,
            } => {
                self.message = None;
                self.drive = Drive::Copying {
                    number,
                    fraction: done as f32 / total.max(1) as f32,
                    seconds_left,
                };
            }
            Event::Copied { number, .. } => {
                self.drive = Drive::Ejecting { number };
                self.converting.push((number, 0.0));
            }
            Event::Resumed { number } => self.converting.push((number, 0.0)),
            Event::Converting { number, fraction } => {
                for (n, f) in &mut self.converting {
                    if *n == number {
                        *f = fraction as f32;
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
        });
    }

    fn receive(&mut self) {
        let Some(running) = &self.running else {
            return;
        };
        // Spørg først, om tråden er slut, så dens sidste hændelser også kommer med.
        let ended = running.thread.is_finished();
        for event in running.events.try_iter() {
            self.view.apply(event);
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
            Drive::Copying { .. } | Drive::Ejecting { .. }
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
    let side = Margin::symmetric(24, 14);
    Panel::bottom("valg")
        .frame(Frame::new().inner_margin(side))
        .show(ui, |ui| {
            ui.add_enabled_ui(run == Run::Off, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Skift mappe …").clicked() {
                            action = Some(Action::ChooseFolder);
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let text = format!("Gemmes i {}", short_path(root));
                            ui.add(egui::Label::new(text).truncate());
                        });
                    });
                });
                let mut keep = keep;
                let text = "Gem også videoen i original kvalitet (fylder ca. det dobbelte)";
                if ui.checkbox(&mut keep, text).changed() {
                    action = Some(Action::KeepOriginals(keep));
                }
            });
        });
    CentralPanel::default()
        .frame(Frame::new().inner_margin(Margin::symmetric(24, 20)))
        .show(ui, |ui| {
            drive_card(ui, view, run, &mut action);
            ui.add_space(18.0);
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                if !view.converting.is_empty() {
                    heading(ui, "Laver video");
                    for (number, fraction) in &view.converting {
                        converting_row(ui, *number, *fraction);
                    }
                    ui.add_space(18.0);
                }
                heading(ui, "Dine diske");
                if view.discs.is_empty() {
                    ui.weak("Her kommer diskene, når de er færdige.");
                }
                for entry in view.discs.iter().rev() {
                    disc_row(ui, entry, root, &mut action);
                }
            });
        });
    action
}

fn drive_card(ui: &mut Ui, view: &View, run: Run, action: &mut Option<Action>) {
    let (title, detail) = drive_text(view.drive, run);
    Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .corner_radius(12)
        .inner_margin(20)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    match run {
                        Run::Off => {
                            let text = RichText::new("Start").color(Color32::WHITE).strong();
                            let button = Button::new(text)
                                .fill(accent(ui))
                                .min_size(egui::vec2(96.0, 36.0));
                            if ui.add(button).clicked() {
                                *action = Some(Action::Start);
                            }
                        }
                        Run::On | Run::Stopping => {
                            let button = Button::new("Stop").min_size(egui::vec2(96.0, 36.0));
                            if ui.add_enabled(run == Run::On, button).clicked() {
                                *action = Some(Action::Stop);
                            }
                        }
                    }
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.label(RichText::new(title).size(22.0).strong());
                        ui.label(detail);
                    });
                });
            });
            if let Drive::Copying { fraction, .. } = view.drive {
                ui.add_space(12.0);
                bar(ui, fraction);
            }
            if let Some(message) = &view.message {
                ui.add_space(10.0);
                ui.colored_label(warning(ui), message);
            }
        });
}

fn drive_text(drive: Drive, run: Run) -> (String, String) {
    let stopping = run == Run::Stopping;
    match drive {
        Drive::Copying {
            number,
            fraction,
            seconds_left,
        } => {
            let detail = if fraction >= 1.0 {
                "Prøver ridsede steder igen. Det kan tage op til et kvarter.".into()
            } else {
                format!("{:.0} %, {}", fraction * 100.0, time_left(seconds_left))
            };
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

fn converting_row(ui: &mut Ui, number: u32, fraction: f32) {
    ui.horizontal(|ui| {
        ui.label(disc_name(number));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if fraction > 0.0 {
                ui.weak(format!("{:.0} %", fraction * 100.0));
            } else {
                ui.weak("I kø");
            }
        });
    });
    if fraction > 0.0 {
        bar(ui, fraction);
    }
    ui.add_space(8.0);
}

fn disc_row(ui: &mut Ui, entry: &Entry, root: &Path, action: &mut Option<Action>) {
    let name = disc_name(entry.number);
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let folder = root.join(&name);
            // Er mappen omdøbt eller aldrig lavet, vises den overordnede.
            let folder = if folder.exists() { folder } else { root.into() };
            if ui.button("Vis i Finder").clicked() {
                *action = Some(Action::Open(folder));
            }
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.horizontal(|ui| {
                    ui.strong(&name);
                    let color = match entry.status {
                        Status::Ok => success(ui),
                        Status::Check | Status::Failed => warning(ui),
                        Status::NoVideo | Status::Protected => ui.visuals().weak_text_color(),
                    };
                    ui.colored_label(color, status_text(entry.status));
                });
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
                ui.add(egui::Label::new(RichText::new(detail.join(", ")).weak()).wrap());
            });
        });
    });
    ui.separator();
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

fn short_path(path: &Path) -> String {
    match std::env::home_dir().and_then(|h| path.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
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
        let line = widgets.noninteractive.bg_stroke.color;
        widgets.noninteractive.bg_stroke = Stroke::new(1.0, line);
    });
}
