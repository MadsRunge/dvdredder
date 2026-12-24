use dvdredder::ui::App;
use eframe::egui::ViewportBuilder;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("Dvdredder")
            .with_inner_size([620.0, 640.0])
            .with_min_inner_size([480.0, 420.0]),
        ..Default::default()
    };
    eframe::run_native(
        "dvdredder",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}
