use dvdredder::recordings::*;

fn zero() -> Vec<u8> {
    vec![0; 2048]
}

/// Et MPEG-2-pack med tidskoden `secs`.
fn pack(secs: f64) -> Vec<u8> {
    let t = (secs * 90000.0) as u64;
    let mut s = zero();
    s[..4].copy_from_slice(&[0, 0, 1, 0xba]);
    s[4] = 0x44 | ((t >> 27) & 0x38) as u8 | ((t >> 28) & 3) as u8;
    s[5] = (t >> 20) as u8;
    s[6] = ((t >> 12) & 0xf8) as u8 | 4 | ((t >> 13) & 3) as u8;
    s[7] = (t >> 5) as u8;
    s[8] = ((t << 3) & 0xf8) as u8 | 4;
    s[14..18].copy_from_slice(&[0, 0, 1, 0xe0]);
    s[20] = 0x80;
    s
}

/// En film, der varer fra `from` til `to`, med to packs i sekundet.
fn film(from: u32, to: u32) -> Vec<Vec<u8>> {
    (from * 2..=to * 2)
        .map(|i| pack(f64::from(i) / 2.0))
        .collect()
}

fn scan(sectors: impl IntoIterator<Item = Vec<u8>>) -> Scan {
    let mut s = Scanner::default();
    for x in sectors {
        s.push(&x)
    }
    s.finish()
}

#[test]
fn reads_the_time_code_of_a_real_pack() {
    // Hovedet fra sektor 1.500.000 paa en rigtig disk, ca. 2 t 37 min inde.
    let mut a = pack(0.0);
    a[4..10].copy_from_slice(&[0x47, 0x2a, 0x55, 0x84, 0x94, 0xab]);
    let r = scan([a.clone(), a]);
    let t = r.dropped[0].first_time;
    assert!((t - 9440.0).abs() < 5.0, "{t}");
}

#[test]
fn one_continuous_recording_ignores_filler_around_it() {
    let r = scan([vec![zero(), zero()], film(0, 10), vec![zero()]].concat());
    assert_eq!(r.recordings.len(), 1);
    let x = &r.recordings[0];
    assert_eq!((x.start, x.end, x.packs), (2, 23, 21));
    assert!((x.seconds() - 10.0).abs() < 0.01);
}

#[test]
fn a_clock_restart_begins_a_new_recording() {
    let r = scan([film(0, 60), film(0, 30)].concat());
    let v: Vec<_> = r.recordings.iter().map(|x| (x.start, x.end)).collect();
    assert_eq!(v, [(0, 121), (121, 182)]);
}

#[test]
fn an_unreadable_hole_does_not_split_a_recording() {
    let r = scan([film(0, 10), vec![zero(), zero()], film(20, 30)].concat());
    assert_eq!(r.recordings.len(), 1);
    assert_eq!(r.recordings[0].packs, 42);
}

#[test]
fn menu_fragments_are_reported_but_not_kept() {
    let r = scan([film(0, 60), vec![pack(0.0), pack(0.05)]].concat());
    assert_eq!((r.recordings.len(), r.dropped.len()), (1, 1));
}

/// Set på en rigtig disk: Menuens ur nåede kun 0,13 sekunder, før filmen begyndte.
#[test]
fn a_menu_shorter_than_a_blink_is_not_part_of_the_film() {
    let r = scan([vec![pack(0.105), pack(0.129)], film(0, 30)].concat());
    let v: Vec<_> = r.recordings.iter().map(|x| (x.start, x.end)).collect();
    assert_eq!(v, [(2, 63)]);
    assert_eq!(r.dropped.len(), 1);
}

/// Set på en rigtig disk: En løs sektor fra en gammel optagelse lå efter menuen,
/// så uret sprang 3,5 timer frem.
#[test]
fn loose_sectors_far_apart_in_time_are_not_a_recording() {
    let r = scan([vec![pack(0.0), pack(0.129), pack(12733.482)], film(0, 30)].concat());
    let v: Vec<_> = r.recordings.iter().map(|x| (x.start, x.end)).collect();
    assert_eq!(v, [(3, 64)]);
    assert_eq!(r.dropped.len(), 1);
}

#[test]
fn scrambled_video_is_recognised_as_copy_protected() {
    let mut p = pack(0.0);
    p[20] = 0xb0;
    assert!(scan([p.clone(), p]).is_copy_protected());
    assert!(!scan([pack(0.0), pack(9.0)]).is_copy_protected());
    assert!(!scan([zero()]).is_copy_protected());
}
