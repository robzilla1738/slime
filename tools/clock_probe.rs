//! Linux runner timing control. Run separately from builds and timing audits.
//! rustc -O tools/clock_probe.rs -o /tmp/slime-clock && /tmp/slime-clock
//! This records pauses visible to a clock-only loop. It cannot attribute their
//! cause or replace the actual DSP or edit deadlines.
use std::time::{Duration, Instant};

fn main() {
    let duration = Duration::from_secs(5);
    let block = Duration::from_secs_f64(64.0 / 48_000.0);
    let edit = Duration::from_millis(20);
    let mut gaps = [0_u64; 2];
    let mut worst = Duration::ZERO;
    let mut readings = 0_u64;
    let start = Instant::now();
    let mut last = start;
    while last.duration_since(start) < duration {
        let now = Instant::now();
        let gap = now.duration_since(last);
        worst = worst.max(gap);
        gaps[0] += u64::from(gap > block);
        gaps[1] += u64::from(gap > edit);
        readings += 1;
        last = now;
    }
    println!(
        "readings={readings} duration={:?} worst={worst:?} over_64_frames={} over_20ms={}",
        last.duration_since(start),
        gaps[0],
        gaps[1]
    );
}
