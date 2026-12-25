//! One-second fixed-work comparison for DSP wall-clock and thread-clock tails.
//! No JIT, audio, waits, allocation or I/O inside the measured interval.
//! This diagnostic does not replace any deadline test.
#[allow(unsafe_code)]
#[path = "../tests/support/callback_clock.rs"]
mod callback_clock;
use callback_clock::{thread_cpu, Events};
use std::hint::black_box;
use std::time::{Duration, Instant};

#[derive(Default, Debug, PartialEq)]
struct Counts {
    wall_over: usize,
    cpu_over: usize,
    both_over: usize,
}

impl Counts {
    fn observe(&mut self, wall: Duration, cpu: Option<Duration>, budget: Duration) {
        let late = wall > budget;
        let charged = cpu.is_some_and(|v| v > budget);
        self.wall_over += usize::from(late);
        self.cpu_over += usize::from(charged);
        self.both_over += usize::from(late && charged);
    }
}

// Keep a separately inspectable loop and a dependency between iterations.
#[inline(never)]
fn work(mut state: u64) -> u64 {
    for _ in 0..1024 {
        state = black_box(state.rotate_left(7).wrapping_add(17));
    }
    state
}

fn main() {
    let budgets = [64, 128, 256].map(|n| Duration::from_secs_f64(f64::from(n) / 48_000.0));
    let mut totals = [Counts::default(), Counts::default(), Counts::default()];
    let mut unavailable = 0;
    let mut worst = (Duration::ZERO, None, None);
    let mut count = 0;
    let mut state = 1u64;
    // Logarithmic histogram of all calls. Report the occupied median bucket
    // as an interval, without retaining an unbounded vector of durations.
    let mut bins = [0usize; 65];
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(1) {
        let before = Events::read();
        let cpu = thread_cpu();
        let t0 = Instant::now();
        state = work(state);
        let wall = t0.elapsed();
        let cpu = cpu.and_then(|t| thread_cpu()?.checked_sub(t));
        let changes = before.and_then(Events::elapsed);
        count += 1;
        unavailable += usize::from(cpu.is_none());
        let nanos = u64::try_from(wall.as_nanos()).unwrap_or(u64::MAX);
        bins[(64 - nanos.leading_zeros()) as usize] += 1;
        for (total, budget) in totals.iter_mut().zip(budgets) {
            total.observe(wall, cpu, budget);
        }
        if wall > worst.0 {
            worst = (wall, cpu, changes);
        }
    }
    let mut seen = 0;
    let median = bins
        .into_iter()
        .position(|n| {
            seen += n;
            seen * 2 >= count
        })
        .expect("at least one measurement");
    let lo = if median == 0 {
        0
    } else {
        1u128 << (median - 1)
    };
    let hi = 1u128 << median;
    println!("samples={count} unavailable_cpu={unavailable} median_wall_ns=[{lo},{hi}) counts_64_128_256={totals:?} worst(wall,cpu,events)={worst:?}");
}

#[test]
fn wall_misses_survive_short_or_unavailable_cpu_observations() {
    let mut counts = Counts::default();
    let budget = Duration::from_nanos(10);
    let late = Duration::from_nanos(11);
    counts.observe(budget, Some(budget), budget);
    counts.observe(late, None, budget);
    counts.observe(late, Some(Duration::ZERO), budget);
    counts.observe(late, Some(late), budget);
    counts.observe(budget, Some(late), budget);
    assert_eq!(
        counts,
        Counts {
            wall_over: 3,
            cpu_over: 2,
            both_over: 1
        }
    );
}
