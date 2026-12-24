//! Vinduet, som brugeren møder det: tekster, knapper og hændelser.
use dvdredder::{
    catalog::{Entry, Status},
    engine::Event,
    ui::*,
};
use eframe::egui::{self, Vec2};
use egui_kittest::{Harness, kittest::Queryable};
use std::{cell::RefCell, path::Path, rc::Rc};

fn entry(number: u32, status: Status, recordings: usize, note: &str) -> Entry {
    Entry {
        number,
        fingerprint: number.to_string(),
        status,
        recordings,
        seconds: 14424.0,
        bad_sectors: 0,
        note: note.into(),
    }
}

fn window(
    view: View,
    run: Run,
    theme: egui::Theme,
) -> (Harness<'static>, Rc<RefCell<Vec<Action>>>) {
    let actions = Rc::new(RefCell::new(Vec::new()));
    let seen = actions.clone();
    let mut styled = false;
    let harness = Harness::builder()
        .with_size(Vec2::new(620.0, 640.0))
        .with_pixels_per_point(2.0)
        .with_theme(theme)
        .wgpu()
        .build_ui(move |ui| {
            if !styled {
                style(ui.ctx());
                styled = true;
                ui.ctx().request_repaint();
                return;
            }
            seen.borrow_mut()
                .extend(show(ui, &view, run, Path::new("/film"), true));
        });
    (harness, actions)
}

fn busy() -> View {
    let mut v = View::default();
    v.apply(Event::Finished(entry(1, Status::Ok, 1, "")));
    v.apply(Event::Finished(entry(
        2,
        Status::Check,
        3,
        "32 ulæselige sektorer i videoen",
    )));
    v.apply(Event::Finished(entry(
        3,
        Status::Protected,
        0,
        "Købt film med kopibeskyttelse, sprunget over",
    )));
    v.apply(Event::Copied {
        number: 4,
        bad_sectors: 0,
    });
    v.apply(Event::Converting {
        number: 4,
        fraction: 0.62,
    });
    v.apply(Event::Copied {
        number: 5,
        bad_sectors: 0,
    });
    v.apply(Event::Copying {
        number: 6,
        done: 43,
        total: 100,
        seconds_left: Some(340.0),
    });
    v
}

#[test]
fn start_and_stop_follow_the_state() {
    let (mut h, actions) = window(View::default(), Run::Off, egui::Theme::Light);
    h.run_steps(4);
    h.get_by_label("Start").click();
    h.run_steps(4);
    assert_eq!(*actions.borrow(), [Action::Start]);

    let (mut h, actions) = window(busy(), Run::On, egui::Theme::Light);
    h.run_steps(4);
    assert!(h.query_by_label("Start").is_none());
    h.get_by_label("Skift mappe …").click();
    h.run_steps(4);
    assert!(
        actions.borrow().is_empty(),
        "mappen er låst, mens der arbejdes"
    );
    h.get_by_label("Stop").click();
    h.run_steps(4);
    assert_eq!(*actions.borrow(), [Action::Stop]);
}

#[test]
fn copying_shows_disc_and_time_left() {
    let (mut h, _) = window(busy(), Run::On, egui::Theme::Light);
    h.run_steps(4);
    h.get_by_label("Kopierer DVD 006");
    h.get_by_label("43 %, ca. 6 min. tilbage");
    h.get_by_label("62 %");
    h.get_by_label("I kø");
}

#[test]
fn a_slow_start_never_looks_dead() {
    let mut v = View::default();
    v.apply(Event::Reading);
    let (mut h, _) = window(v, Run::On, egui::Theme::Light);
    h.run_steps(4);
    h.get_by_label("Læser disken");

    let mut v = View::default();
    v.apply(Event::Copying {
        number: 3,
        done: 0,
        total: 100,
        seconds_left: None,
    });
    let (mut h, _) = window(v, Run::Stopping, egui::Theme::Light);
    h.run_steps(4);
    h.get_by_label("Kopierer DVD 003");
    h.get_by_label_contains("Stopper, når disken er kopieret");
}

#[test]
fn a_finished_disc_moves_from_the_queue_to_the_list() {
    let mut v = busy();
    v.apply(Event::Finished(entry(4, Status::Ok, 1, "")));
    assert_eq!(v.converting, [(5, None)]);
    assert_eq!(v.discs.last().unwrap().number, 4);
}

#[test]
fn a_problem_stays_visible_until_the_next_copy() {
    let mut v = View::default();
    v.apply(Event::Note("Disken er helt tom".into()));
    v.apply(Event::Waiting);
    assert_eq!(v.message.as_deref(), Some("Disken er helt tom"));
    v.apply(Event::Reading);
    v.apply(Event::Copying {
        number: 1,
        done: 0,
        total: 9,
        seconds_left: Some(0.0),
    });
    assert_eq!(v.message, None);
}

/// Vinduet har ingen baggrund i sig selv. Maler vi den ikke, bliver den sort,
/// og så er mørk tekst ulæselig.
#[test]
fn the_whole_window_has_a_background() {
    let mut h = Harness::builder()
        .with_size(Vec2::new(620.0, 640.0))
        .wgpu()
        .build_ui(|ui| {
            ui.visuals_mut().panel_fill = egui::Color32::from_rgb(255, 0, 255);
            show(ui, &View::default(), Run::Off, Path::new("/film"), true);
        });
    h.run_steps(4);
    let image = h.render().unwrap();
    for y in [400, 620] {
        assert_eq!(image.get_pixel(310, y).0, [255, 0, 255, 255], "ved y={y}");
    }
}

/// Billeder til at se på: `cargo test --test ui -- --ignored`
#[test]
#[ignore = "skriver billeder til target/billeder"]
fn draw_every_state() {
    std::fs::create_dir_all("target/billeder").unwrap();
    let waiting = || {
        let mut v = View::default();
        v.apply(Event::Waiting);
        v.apply(Event::Note("Disken er allerede taget som DVD 001".into()));
        v
    };
    let stuck = View {
        drive: Drive::Copying {
            number: 3,
            fraction: 0.0,
            seconds_left: None,
            stuck: true,
        },
        ..busy()
    };
    let states: [(&str, View, Run, egui::Theme); 5] = [
        ("svaert-sted", stuck, Run::Stopping, egui::Theme::Light),
        ("klar", View::default(), Run::Off, egui::Theme::Light),
        ("venter", waiting(), Run::On, egui::Theme::Dark),
        ("i-gang", busy(), Run::On, egui::Theme::Light),
        ("i-gang-moerk", busy(), Run::On, egui::Theme::Dark),
    ];
    for (name, view, run, theme) in states {
        let (mut h, _) = window(view, run, theme);
        h.run_steps(4);
        let image = h.render().unwrap();
        image.save(format!("target/billeder/{name}.png")).unwrap();
    }
}
