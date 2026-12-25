//! Video benchmarks, by direction and then by format.
pub mod dec;
pub mod enc;

use std::time::Duration;

/// The nearest rank in milliseconds. The values must be sorted.
fn percentile(sorted: &[Duration], percent: usize) -> f64 {
    let at = (sorted.len() * percent).div_ceil(100).max(1) - 1;
    sorted.get(at).map_or(0., |v| v.as_secs_f64() * 1e3)
}

#[test]
fn percentiles_use_the_nearest_rank() {
    let values: Vec<_> = (1..=200).map(Duration::from_millis).collect();
    assert_eq!(percentile(&values, 50), 100.);
    assert_eq!(percentile(&values, 95), 190.);
    assert_eq!(percentile(&values, 99), 198.);
    assert_eq!(percentile(&values, 100), 200.);
    assert_eq!(percentile(&[], 99), 0.);
}
