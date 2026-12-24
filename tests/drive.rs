use dvdredder::{Range, drive::*};

const STATUS: &str = " Vendor   Product           Rev \n HL-DT-ST DVDRAM GP75N      1.02\n\n           Type: DVD+R                Name: /dev/disk4\n       Sessions: 0                  Tracks: 1 \n    Writability: appendable\n";

// Udskrift fra en rigtig dvd, som macOS meldte tom.
const TRACKS: &str = "  Track 1 info:
              trackNumber: 1
                    blank: true
        trackStartAddress: 0
      nextWritableAddress: 0 (valid)
      lastRecordedAddress: 0 (not valid)
                trackSize: 15872
               freeBlocks: 15872

  Track 2 info:
              trackNumber: 2
                    blank: false
        trackStartAddress: 15888
      nextWritableAddress: 2263536 (valid)
      lastRecordedAddress: 0 (not valid)
                trackSize: 2279216
               freeBlocks: 31568
";

#[test]
fn finds_the_inserted_disc() {
    let m = parse_status(STATUS).unwrap();
    assert_eq!(
        (m.kind.as_str(), m.device.as_str()),
        ("DVD+R", "/dev/disk4")
    );
}

#[test]
fn an_empty_drive_has_no_disc() {
    assert_eq!(
        parse_status(" Vendor   Product\n\n           Type: No Media Inserted\n"),
        None
    );
    assert_eq!(parse_status(""), None);
}

#[test]
fn only_the_written_part_of_an_unfinalized_disc_is_read() {
    assert_eq!(parse_tracks(TRACKS), [Range::new(15888, 2263536)]);
}

#[test]
fn a_finalized_track_is_read_to_its_full_size() {
    let t = "  Track 1 info:\n  blank: false\n  trackStartAddress: 0\n  nextWritableAddress: 0 (not valid)\n  trackSize: 5000\n";
    assert_eq!(parse_tracks(t), [Range::new(0, 5000)]);
}

#[test]
fn a_truly_blank_disc_has_nothing_to_read() {
    let t = "  Track 1 info:\n  blank: true\n  trackStartAddress: 0\n  nextWritableAddress: 0 (valid)\n  trackSize: 2295104\n";
    assert!(parse_tracks(t).is_empty());
}
