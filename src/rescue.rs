//! Kopierer sektorer fra en disk, der kan have ridser.
//!
//! Først tages alt det, der er let at læse, og ridsede steder springes over.
//! Derefter snævres hvert hul ind fra begge sider, og til sidst prøves resten
//! blok for blok, så længe tidsrammen rækker.

use crate::{Range, SECTOR};
use std::{
    fs::File,
    io,
    os::unix::fs::FileExt,
    time::{Duration, Instant},
};

/// Sektorer pr. læsning, når alt går godt (1 MB).
const CHUNK: u64 = 512;
/// Dvd'ens fejlretning virker på blokke af 16 sektorer, så mindre bidder hjælper ikke.
const BLOCK: u64 = 16;
const MAX_SKIP: u64 = 8192;

const ENXIO: i32 = 6;
const ENODEV: i32 = 19;

pub trait SectorSource {
    /// Fylder hele `buf` fra sektor `start` eller fejler.
    fn read(&self, start: u64, buf: &mut [u8]) -> io::Result<()>;
}

/// Kopierer `ranges` efter hinanden til `out` og returnerer de sektorer på
/// disken, der ikke kunne læses. De står som nuller i `out`.
pub fn copy(
    src: &dyn SectorSource,
    ranges: &[Range],
    out: &File,
    retry_budget: Duration,
    progress: &mut dyn FnMut(u64, u64),
) -> io::Result<Vec<Range>> {
    let total: u64 = ranges.iter().map(Range::len).sum();
    out.set_len(total * SECTOR as u64)?;

    let mut done = 0;
    let mut holes = Vec::new();
    let mut offset = 0;
    for range in ranges {
        let mut copier = Copier {
            src,
            out,
            disc_start: range.start,
            out_start: offset,
            buf: vec![0; CHUNK as usize * SECTOR],
        };
        let found = copier.easy_parts(*range, &mut |n| progress(done + n, total))?;
        holes.push((copier, found));
        done += range.len();
        offset += range.len();
    }

    let unread: u64 = holes.iter().flat_map(|(_, h)| h).map(Range::len).sum();
    let mut narrowed = Vec::new();
    let mut lost = 0;
    for (mut copier, found) in holes {
        for hole in found {
            let rest = copier.narrow(hole)?;
            lost += rest.len();
            if !rest.is_empty() {
                narrowed.push((copier.clone(), rest));
            }
        }
    }
    if total > 0 && unread == total && lost == total {
        return Err(io::Error::other("intet på disken kunne læses"));
    }

    let started = Instant::now();
    let mut bad = Vec::new();
    for (mut copier, hole) in narrowed {
        for block in blocks(hole) {
            let give_up = started.elapsed() >= retry_budget;
            if give_up || !copier.try_copy(block)? {
                add(&mut bad, block);
            }
        }
    }
    Ok(bad)
}

#[derive(Clone)]
struct Copier<'a> {
    src: &'a dyn SectorSource,
    out: &'a File,
    disc_start: u64,
    out_start: u64,
    buf: Vec<u8>,
}

impl Copier<'_> {
    /// `false` betyder, at området ikke kunne læses. Er disken væk, er det en fejl.
    fn try_copy(&mut self, r: Range) -> io::Result<bool> {
        let buf = &mut self.buf[..r.len() as usize * SECTOR];
        match self.src.read(r.start, buf) {
            Ok(()) => {
                let at = self.out_start + r.start - self.disc_start;
                self.out.write_all_at(buf, at * SECTOR as u64)?;
                Ok(true)
            }
            Err(e) if matches!(e.raw_os_error(), Some(ENXIO | ENODEV)) => Err(e),
            Err(_) => Ok(false),
        }
    }

    fn easy_parts(
        &mut self,
        range: Range,
        progress: &mut dyn FnMut(u64),
    ) -> io::Result<Vec<Range>> {
        let mut holes = Vec::new();
        let mut skip = CHUNK;
        let mut at = range.start;
        while at < range.end {
            let chunk = Range::new(at, (at + CHUNK).min(range.end));
            if self.try_copy(chunk)? {
                at = chunk.end;
                skip = CHUNK;
            } else {
                let end = (at + skip).min(range.end);
                add(&mut holes, Range::new(at, end));
                at = end;
                skip = (skip * 2).min(MAX_SKIP);
            }
            progress(at - range.start);
        }
        Ok(holes)
    }

    /// Læser ind mod midten fra begge sider, til der er en fejl i begge ender.
    fn narrow(&mut self, hole: Range) -> io::Result<Range> {
        let blocks: Vec<Range> = blocks(hole).collect();
        let mut left = 0;
        while left < blocks.len() && self.try_copy(blocks[left])? {
            left += 1;
        }
        let mut right = blocks.len();
        while right > left + 1 && self.try_copy(blocks[right - 1])? {
            right -= 1;
        }
        Ok(match blocks.get(left) {
            Some(first) => Range::new(first.start, blocks[right - 1].end),
            None => Range::new(hole.end, hole.end),
        })
    }
}

/// Deler et område ved de grænser, som diskens fejlretning bruger.
fn blocks(r: Range) -> impl Iterator<Item = Range> {
    let mut at = r.start;
    std::iter::from_fn(move || {
        let start = at;
        at = ((start / BLOCK + 1) * BLOCK).min(r.end);
        (start < r.end).then(|| Range::new(start, at))
    })
}

fn add(list: &mut Vec<Range>, r: Range) {
    match list.last_mut() {
        Some(last) if last.end == r.start => last.end = r.end,
        _ => list.push(r),
    }
}

/// Genkender en disk ud fra længden og otte stikprøver af indholdet.
/// En disk og dens rå kopi får samme fingeraftryk.
pub fn fingerprint(src: &dyn SectorSource, ranges: &[Range]) -> String {
    const SAMPLES: u64 = 8;
    let total: u64 = ranges.iter().map(Range::len).sum();
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut eat = |bytes: &[u8]| {
        for b in bytes {
            hash = (hash ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    eat(&total.to_le_bytes());
    let mut sector = [0; SECTOR];
    for i in 0..SAMPLES {
        let mut at = total * (2 * i + 1) / (2 * SAMPLES);
        let Some(range) = ranges.iter().find(|r| {
            let inside = at < r.len();
            if !inside {
                at -= r.len();
            }
            inside
        }) else {
            continue;
        };
        match src.read(range.start + at, &mut sector) {
            Ok(()) => eat(&sector),
            Err(_) => eat(b"ulaeselig"),
        }
    }
    format!("{hash:016x}")
}
