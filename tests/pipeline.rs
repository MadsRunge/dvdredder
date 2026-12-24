//! Hele vejen fra rå kopi til MP4 på en kunstig dvd. Kræver ffmpeg.
use dvdredder::{Range, catalog::*, pipeline::*};
use std::{fs, path::Path, process::Command};

fn clip(dir: &Path, name: &str, secs: u32) -> Vec<u8> {
    let f = dir.join(name);
    let ok = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i"])
        .arg(format!("testsrc=s=352x576:r=25:d={secs}"))
        .args(["-f", "lavfi", "-i"])
        .arg(format!("sine=d={secs}"))
        .args([
            "-target", "pal-dvd", "-s", "352x576", "-aspect", "4:3", "-b:v", "2M",
        ])
        .arg(&f)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    fs::read(f).unwrap()
}

/// Tom plads, 8 sekunders optagelse, 5 sekunders optagelse, tom plads.
fn fake_disc(dir: &Path) -> (std::path::PathBuf, u64) {
    let mut raw = vec![0; 20 * 2048];
    raw.extend(clip(dir, "a.mpg", 8));
    raw.extend(clip(dir, "b.mpg", 5));
    raw.extend(vec![0; 20 * 2048]);
    assert_eq!(raw.len() % 2048, 0);
    let path = dir.join("raa.bin");
    fs::write(&path, &raw).unwrap();
    (path, raw.len() as u64 / 2048)
}

fn job(sectors: u64, bad: Vec<Range>) -> Job {
    // Disken begynder ved sektor 1000, så fejl angives i diskens egne tal.
    Job {
        number: 7,
        fingerprint: "abc".into(),
        ranges: vec![Range::new(1000, 1000 + sectors)],
        bad,
    }
}

fn seconds(p: &Path) -> f64 {
    let o = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(p)
        .output()
        .unwrap();
    String::from_utf8(o.stdout).unwrap().trim().parse().unwrap()
}

fn frame_rate(p: &Path) -> String {
    let o = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0"])
        .args(["-show_entries", "stream=avg_frame_rate", "-of", "csv=p=0"])
        .arg(p)
        .output()
        .unwrap();
    String::from_utf8(o.stdout).unwrap().trim().into()
}

#[test]
fn each_recording_becomes_a_playable_mp4_with_its_original() {
    let t = tempfile::tempdir().unwrap();
    let (raw, n) = fake_disc(t.path());
    let e = process(&job(n, vec![]), &raw, t.path(), true, &mut |_| true).unwrap();
    assert_eq!((e.status, e.recordings), (Status::Ok, 2), "{}", e.note);
    let d = t.path().join("DVD 007");
    for (i, want) in [(1, 8.0), (2, 5.0)] {
        let mp4 = d.join(format!("DVD 007 - optagelse {i}.mp4"));
        assert!((seconds(&mp4) - want).abs() < 1.0);
        assert_eq!(frame_rate(&mp4), "50/1", "begge halvbilleder skal med");
        assert!(
            d.join(format!("DVD 007 - optagelse {i} (original).mpg"))
                .exists()
        );
    }
    assert!(d.join("DVD 007 - billeder.jpg").exists());
    assert!(
        !fs::read_dir(&d).unwrap().any(|f| f
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("partial"))
    );
}

#[test]
fn originals_can_be_left_out() {
    let t = tempfile::tempdir().unwrap();
    let (raw, n) = fake_disc(t.path());
    process(&job(n, vec![]), &raw, t.path(), false, &mut |_| true).unwrap();
    let names: Vec<_> = fs::read_dir(t.path().join("DVD 007"))
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(names.iter().all(|n| !n.ends_with(".mpg")), "{names:?}");
}

#[test]
fn damage_inside_a_recording_is_flagged_and_keeps_the_original() {
    let t = tempfile::tempdir().unwrap();
    let (raw, n) = fake_disc(t.path());
    let e = process(
        &job(n, vec![Range::new(1100, 1116)]),
        &raw,
        t.path(),
        false,
        &mut |_| true,
    )
    .unwrap();
    assert_eq!((e.status, e.bad_sectors), (Status::Check, 16));
    assert!(
        t.path()
            .join("DVD 007/DVD 007 - optagelse 1 (original).mpg")
            .exists()
    );
}

#[test]
fn damage_in_empty_space_is_not_a_problem() {
    let t = tempfile::tempdir().unwrap();
    let (raw, n) = fake_disc(t.path());
    let e = process(
        &job(n, vec![Range::new(1000, 1008)]),
        &raw,
        t.path(),
        false,
        &mut |_| true,
    )
    .unwrap();
    assert_eq!(e.status, Status::Ok);
}

#[test]
fn a_disc_without_video_is_reported_as_such() {
    let t = tempfile::tempdir().unwrap();
    let raw = t.path().join("raa.bin");
    fs::write(&raw, vec![0; 100 * 2048]).unwrap();
    let e = process(&job(100, vec![]), &raw, t.path(), true, &mut |_| true).unwrap();
    assert_eq!((e.status, e.recordings), (Status::NoVideo, 0));
}

#[test]
fn the_catalog_remembers_discs_and_writes_a_readable_list() {
    let t = tempfile::tempdir().unwrap();
    let entry = |number, fp: &str, status| Entry {
        number,
        fingerprint: fp.into(),
        status,
        recordings: 1,
        seconds: 14424.0,
        bad_sectors: 0,
        note: String::new(),
    };
    let mut c = Catalog::open(t.path()).unwrap();
    assert_eq!(c.next_number().unwrap(), 1);
    c.save(entry(1, "aa", Status::Ok)).unwrap();
    c.save(entry(2, "bb", Status::Failed)).unwrap();
    fs::create_dir(t.path().join("DVD 005")).unwrap();

    let mut c = Catalog::open(t.path()).unwrap();
    assert_eq!(c.find_done("aa").unwrap().number, 1);
    assert!(
        c.find_done("bb").is_none(),
        "en fejlet disk skal kunne prøves igen"
    );
    assert_eq!(c.next_number().unwrap(), 6);
    c.save(entry(2, "bb", Status::Ok)).unwrap();
    let list = fs::read_to_string(t.path().join("oversigt.csv")).unwrap();
    assert_eq!(list.lines().count(), 3);
    assert!(list.contains("DVD 001;OK;1;4:00:24;0;"), "{list}");
}

#[test]
fn progress_is_reported_and_a_cancelled_job_leaves_no_video() {
    let t = tempfile::tempdir().unwrap();
    let (raw, n) = fake_disc(t.path());
    let mut seen = Vec::new();
    process(&job(n, vec![]), &raw, t.path(), true, &mut |f| {
        seen.push(f);
        true
    })
    .unwrap();
    assert!(seen.is_sorted() && *seen.last().unwrap() > 0.95, "{seen:?}");

    let t2 = tempfile::tempdir().unwrap();
    let e = process(&job(n, vec![]), &raw, t2.path(), true, &mut |f| f == 0.0).unwrap_err();
    assert!(e.is::<Cancelled>());
    let left = fs::read_dir(t2.path().join("DVD 007")).unwrap();
    assert!(
        !left
            .into_iter()
            .any(|f| f.unwrap().path().extension().unwrap() == "mp4")
    );
}
