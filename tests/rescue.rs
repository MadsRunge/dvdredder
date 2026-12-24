use dvdredder::{Range, rescue::*};
use std::{collections::HashSet, fs, io, time::Duration};

struct Disc {
    bad: HashSet<u64>,
    gone: bool,
}
impl SectorSource for Disc {
    fn read(&self, start: u64, buf: &mut [u8]) -> io::Result<()> {
        if self.gone {
            return Err(io::Error::from_raw_os_error(6));
        }
        for (i, s) in buf.chunks_mut(2048).enumerate() {
            let n = start + i as u64;
            if self.bad.contains(&n) {
                return Err(io::Error::from_raw_os_error(5));
            }
            s.fill((n % 251) as u8 + 1);
        }
        Ok(())
    }
}
fn disc(bad: impl IntoIterator<Item = u64>) -> Disc {
    Disc {
        bad: bad.into_iter().collect(),
        gone: false,
    }
}

fn run(d: &Disc, ranges: &[Range], budget: u64) -> io::Result<(Vec<Range>, Vec<u8>)> {
    let f = tempfile::NamedTempFile::new()?;
    let bad = copy(
        d,
        ranges,
        f.as_file(),
        Duration::from_secs(budget),
        &mut |_, _| {},
    )?;
    Ok((bad, fs::read(f.path())?))
}

#[test]
fn copies_every_range_back_to_back() {
    let (bad, out) = run(
        &disc([]),
        &[Range::new(100, 103), Range::new(2000, 2001)],
        9,
    )
    .unwrap();
    assert!(bad.is_empty());
    let first: Vec<u8> = out.chunks(2048).map(|c| c[0]).collect();
    assert_eq!(first, [101, 102, 103, 244]);
    assert_eq!(out.len(), 4 * 2048);
}

#[test]
fn a_scratch_costs_only_the_blocks_it_touches() {
    let (bad, out) = run(&disc([5005]), &[Range::new(0, 20000)], 9).unwrap();
    assert_eq!(bad, [Range::new(4992, 5008)]);
    for (n, s) in out.chunks(2048).enumerate() {
        let want = if (4992..5008).contains(&n) {
            0
        } else {
            (n % 251) as u8 + 1
        };
        assert!(s.iter().all(|b| *b == want), "sektor {n}");
    }
}

#[test]
fn readable_parts_between_two_scratches_are_recovered() {
    let (bad, _) = run(&disc([1000, 1500]), &[Range::new(0, 9000)], 9).unwrap();
    assert_eq!(bad, [Range::new(992, 1008), Range::new(1488, 1504)]);
}

#[test]
fn when_time_runs_out_the_rest_is_reported_as_unread() {
    let (bad, _) = run(&disc([1000, 1500]), &[Range::new(0, 9000)], 0).unwrap();
    assert_eq!(bad, [Range::new(992, 1504)]);
}

#[test]
fn a_removed_disc_stops_the_copy() {
    assert!(
        run(
            &Disc {
                bad: HashSet::new(),
                gone: true
            },
            &[Range::new(0, 100)],
            9
        )
        .is_err()
    );
}

#[test]
fn a_disc_where_nothing_can_be_read_is_an_error() {
    assert!(run(&disc(0..100), &[Range::new(0, 100)], 9).is_err());
}

#[test]
fn a_disc_and_its_copy_have_the_same_fingerprint() {
    struct Shifted(Disc, u64);
    impl SectorSource for Shifted {
        fn read(&self, s: u64, b: &mut [u8]) -> io::Result<()> {
            self.0.read(s + self.1, b)
        }
    }
    let a = fingerprint(&disc([]), &[Range::new(500, 90500)]);
    assert_eq!(
        a,
        fingerprint(&Shifted(disc([]), 500), &[Range::new(0, 90000)])
    );
    assert_ne!(a, fingerprint(&disc([]), &[Range::new(501, 90501)]));
}
