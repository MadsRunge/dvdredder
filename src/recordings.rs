//! Finder optagelserne i en strøm af dvd-sektorer uden at bruge diskens
//! indholdsfortegnelse, som mangler på diske, der ikke er finaliseret.

/// Kortere stumper end dette er menuer og stillbilleder, ikke optagelser.
const MIN_SECONDS: f64 = 2.0;

/// En dvd-optagelse har mindst ét navigationspack i sekundet foruden billede og lyd.
/// Færre betyder løse sektorer, hvis tidskoder tilfældigt ligger langt fra hinanden.
const MIN_PACKS_PER_SECOND: f64 = 1.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    /// Første sektor, talt fra begyndelsen af strømmen.
    pub start: u64,
    /// Sektoren efter den sidste.
    pub end: u64,
    /// Antal sektorer med video, lyd eller navigation.
    pub packs: u64,
    pub first_time: f64,
    pub last_time: f64,
}

impl Recording {
    pub fn seconds(&self) -> f64 {
        self.last_time - self.first_time
    }

    fn is_film(&self) -> bool {
        self.seconds() >= MIN_SECONDS && self.packs as f64 >= self.seconds() * MIN_PACKS_PER_SECOND
    }
}

#[derive(Debug, Default)]
pub struct Scan {
    pub recordings: Vec<Recording>,
    /// Stumper, der er for korte eller for spredte til at være optagelser.
    pub dropped: Vec<Recording>,
    pub packs: u64,
    pub scrambled: u64,
}

impl Scan {
    pub fn is_copy_protected(&self) -> bool {
        self.scrambled * 100 > self.packs
    }
}

#[derive(Default)]
pub struct Scanner {
    position: u64,
    current: Option<Recording>,
    scan: Scan,
}

impl Scanner {
    /// Modtager den næste sektor i strømmen.
    pub fn push(&mut self, sector: &[u8]) {
        let position = self.position;
        self.position += 1;
        let Some(time) = pack_time(sector) else {
            return;
        };
        self.scan.packs += 1;
        self.scan.scrambled += u64::from(is_scrambled(sector));
        match &mut self.current {
            Some(r) if time >= r.last_time => {
                r.end = position + 1;
                r.packs += 1;
                r.last_time = time;
            }
            _ => {
                self.close();
                self.current = Some(Recording {
                    start: position,
                    end: position + 1,
                    packs: 1,
                    first_time: time,
                    last_time: time,
                });
            }
        }
    }

    pub fn finish(mut self) -> Scan {
        self.close();
        self.scan
    }

    fn close(&mut self) {
        if let Some(r) = self.current.take() {
            if r.is_film() {
                self.scan.recordings.push(r);
            } else {
                self.scan.dropped.push(r);
            }
        }
    }
}

/// Tidskoden (SCR) i sekunder, hvis sektoren er et MPEG-2-pack.
pub fn pack_time(s: &[u8]) -> Option<f64> {
    if s.len() < 14 || s[..4] != [0, 0, 1, 0xba] || s[4] & 0xc4 != 0x44 {
        return None;
    }
    let b = |i: usize| u64::from(s[i]);
    let ticks = (b(4) & 0x38) << 27
        | (b(4) & 0x03) << 28
        | b(5) << 20
        | (b(6) & 0xf8) << 12
        | (b(6) & 0x03) << 13
        | b(7) << 5
        | b(8) >> 3;
    Some(ticks as f64 / 90_000.0)
}

/// Er indholdet krypteret (CSS), som på købte film?
fn is_scrambled(s: &[u8]) -> bool {
    let has_flags = |id: u8| id == 0xbd || (0xc0..=0xef).contains(&id);
    s.len() > 20
        && s[14..17] == [0, 0, 1]
        && has_flags(s[17])
        && s[20] & 0xc0 == 0x80
        && s[20] & 0x30 != 0
}
