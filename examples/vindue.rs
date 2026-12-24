//! Åbner det rigtige vindue, gemmer et billede af det og lukker igen.
//! `cargo run --example vindue -- fil.png`
use dvdredder::ui::App;
use eframe::egui::{ScreenshotCallback, Ui, ViewportBuilder, ViewportCommand};

struct Photo {
    app: App,
    frames: u32,
    file: String,
}

impl eframe::App for Photo {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.app.ui(ui, frame);
        self.frames += 1;
        if self.frames == 20 {
            let (file, window) = (self.file.clone(), ctx.clone());
            let save = ScreenshotCallback::new(move |shot| {
                let [w, h] = shot.resolution().map(|n| n as u32);
                image::save_buffer(&file, shot.as_raw(), w, h, image::ColorType::Rgba8)
                    .expect("billedet kunne ikke gemmes");
                window.send_viewport_cmd(ViewportCommand::Close);
            });
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(save));
        }
        ctx.request_repaint();
    }
}

fn main() -> eframe::Result {
    let file = std::env::args().nth(1).unwrap_or("vindue.png".into());
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default().with_inner_size([620.0, 640.0]),
        ..Default::default()
    };
    eframe::run_native(
        "dvdredder-billede",
        options,
        Box::new(|cc| {
            let app = App::new(cc);
            Ok(Box::new(Photo {
                app,
                frames: 0,
                file,
            }))
        }),
    )
}
