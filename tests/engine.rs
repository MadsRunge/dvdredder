use dvdredder::engine::Pace;
use std::time::{Duration, Instant};

#[test]
fn a_slow_start_does_not_ruin_the_estimate() {
    let start = Instant::now();
    let at = |s| start + Duration::from_secs(s);
    let mut pace = Pace::default();
    assert_eq!(pace.seconds_left(at(0), 0, 1000), None);
    // To et halvt minut på det første stykke, derefter 10 sektorer i sekundet.
    let mut left = None;
    for s in 0..=40 {
        left = pace.seconds_left(at(150 + s), 10 * (s + 1), 1000);
    }
    // 590 sektorer tilbage med 10 i sekundet.
    assert!((left.unwrap() - 59.0).abs() < 1.0, "{left:?}");
}
