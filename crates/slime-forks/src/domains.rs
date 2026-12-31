//! The three additional W03 domains required alongside physics:
//! 1. Shop pricing scenario (`ShopWorld`)
//! 2. Deterministic 4-player game match (`MatchWorld`)
//! 3. Service retry/backoff policy (`RetryWorld`)
//!
//! Every domain uses exact integer/fixed-point arithmetic so standalone replay,
//! columnar batches, and multi-core runs agree bit-for-bit on every machine.

use crate::physics::{fnv_u32, XorShift64};

// ---------------------------------------------------------------------------
// 1. Shop pricing scenario (integer cents / basis points)
// ---------------------------------------------------------------------------

/// Snapshot of a shop's inventory, cost structure, and demand curve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShopWorld {
    /// Base unit price in cents.
    pub price_cents: i64,
    /// Unit cost in cents.
    pub unit_cost_cents: i64,
    /// Starting stock units.
    pub stock: i64,
    /// Demand intercept (units per tick at price 0).
    pub base_demand: i64,
    /// Price sensitivity slope (units lost per 100 cents).
    pub elasticity_per_dollar: i64,
    /// Fixed overhead per tick in cents.
    pub fixed_cost_cents: i64,
    /// Random market seed.
    pub seed: u64,
    /// Cumulative revenue in cents.
    pub revenue_cents: i64,
    /// Cumulative net profit in cents.
    pub profit_cents: i64,
    /// Total units sold.
    pub units_sold: i64,
    /// Unmet demand units after stockout.
    pub stockout_units: i64,
}

impl ShopWorld {
    /// Canonical base shop snapshot.
    pub fn base() -> Self {
        Self {
            price_cents: 1500,
            unit_cost_cents: 600,
            stock: 4000,
            base_demand: 90,
            elasticity_per_dollar: 3,
            fixed_cost_cents: 15000,
            seed: 0x51a0_0001_u64,
            revenue_cents: 0,
            profit_cents: 0,
            units_sold: 0,
            stockout_units: 0,
        }
    }

    /// Deterministic 64-bit state digest.
    pub fn state_hash(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325_u64;
        for v in [
            self.price_cents,
            self.stock,
            self.revenue_cents,
            self.profit_cents,
            self.units_sold,
            self.stockout_units,
        ] {
            let u = v as u64;
            h = fnv_u32(h, (u & 0xffff_ffff) as u32);
            h = fnv_u32(h, (u >> 32) as u32);
        }
        h
    }
}

/// Step a shop world alone for `ticks` sales intervals.
pub fn step_shop_world(w: &mut ShopWorld, ticks: u32) {
    let mut rng = XorShift64::new(w.seed);
    for _ in 0..ticks {
        let noise = ((rng.next_u64() % 11) as i64) - 5;
        let drop = (w.price_cents / 100) * w.elasticity_per_dollar;
        let raw_demand = (w.base_demand - drop + noise).max(0);
        let sold = raw_demand.min(w.stock);
        w.stock -= sold;
        w.units_sold += sold;
        w.stockout_units += raw_demand - sold;
        let rev = sold * w.price_cents;
        let cost = sold * w.unit_cost_cents + w.fixed_cost_cents;
        w.revenue_cents += rev;
        w.profit_cents += rev - cost;
    }
}

/// Build `count` pricing forks sweeping unit price across `[800, 3200]` cents.
pub fn build_shop_forks(count: usize) -> Vec<ShopWorld> {
    let base = ShopWorld::base();
    (0..count)
        .map(|i| {
            let mut w = base;
            w.price_cents = 800 + ((i as i64) * 2400) / (count.saturating_sub(1).max(1) as i64);
            w
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 2. Deterministic 4-player game match (integer-mm physics & score)
// ---------------------------------------------------------------------------

/// Snapshot of a 4-player arena match fork.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchWorld {
    /// Player X coordinates (mm).
    pub x: [i32; 4],
    /// Player Z coordinates (mm).
    pub z: [i32; 4],
    /// Player X velocities (mm/tick).
    pub vx: [i32; 4],
    /// Player Z velocities (mm/tick).
    pub vz: [i32; 4],
    /// Player scores.
    pub score: [u32; 4],
    /// Per-fork input delay (ticks) for player 0.
    pub input_delay: u32,
    /// Match RNG seed.
    pub seed: u64,
    /// Contact counter.
    pub contacts: u32,
}

impl MatchWorld {
    /// Canonical starting arena match snapshot.
    pub fn base() -> Self {
        Self {
            x: [-1500, 1500, -1500, 1500],
            z: [-1500, -1500, 1500, 1500],
            vx: [0; 4],
            vz: [0; 4],
            score: [0; 4],
            input_delay: 0,
            seed: 0x6a0e_0002_u64,
            contacts: 0,
        }
    }

    /// Deterministic 64-bit state digest.
    pub fn state_hash(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325_u64;
        for p in 0..4 {
            h = fnv_u32(h, self.x[p] as u32);
            h = fnv_u32(h, self.z[p] as u32);
            h = fnv_u32(h, self.vx[p] as u32);
            h = fnv_u32(h, self.vz[p] as u32);
            h = fnv_u32(h, self.score[p]);
        }
        fnv_u32(h, self.contacts)
    }
}

/// Step a 4-player match fork deterministically for `ticks`.
pub fn step_match_world(w: &mut MatchWorld, ticks: u32) {
    let mut rng = XorShift64::new(w.seed);
    for t in 0..ticks {
        let base_in = rng.next_u64();
        for p in 0..4 {
            let eff_t = if p == 0 { t.saturating_sub(w.input_delay) } else { t };
            let bits = (base_in >> (p * 8)) ^ u64::from(eff_t.wrapping_mul(17));
            let ax = if (bits & 1) != 0 { 16 } else { -16 };
            let az = if (bits & 2) != 0 { 16 } else { -16 };
            w.vx[p] = ((w.vx[p] * 7) / 8 + ax).clamp(-180, 180);
            w.vz[p] = ((w.vz[p] * 7) / 8 + az).clamp(-180, 180);
            w.x[p] = (w.x[p] + w.vx[p]).clamp(-4000, 4000);
            w.z[p] = (w.z[p] + w.vz[p]).clamp(-4000, 4000);
        }
        for i in 0..4 {
            for j in (i + 1)..4 {
                let ox = 700 - (w.x[i] - w.x[j]).abs();
                let oz = 700 - (w.z[i] - w.z[j]).abs();
                if ox > 0 && oz > 0 {
                    w.contacts = w.contacts.wrapping_add(1);
                    if ox <= oz {
                        if w.x[i] < w.x[j] {
                            w.x[i] -= ox / 2;
                            w.x[j] += ox / 2;
                        } else {
                            w.x[i] += ox / 2;
                            w.x[j] -= ox / 2;
                        }
                    } else if w.z[i] < w.z[j] {
                        w.z[i] -= oz / 2;
                        w.z[j] += oz / 2;
                    } else {
                        w.z[i] += oz / 2;
                        w.z[j] -= oz / 2;
                    }
                    w.score[i] = w.score[i].wrapping_add(1);
                }
            }
        }
    }
}

/// Build `count` match forks varying player 0 input delay and RNG seed.
pub fn build_match_forks(count: usize) -> Vec<MatchWorld> {
    let base = MatchWorld::base();
    (0..count)
        .map(|i| {
            let mut w = base;
            w.input_delay = (i as u32) % 12;
            w.seed = base.seed ^ ((i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
            w
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 3. Service retry/backoff policy under deterministic outage bursts
// ---------------------------------------------------------------------------

/// Snapshot of a retry-policy evaluation under simulated backend outages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryWorld {
    /// Initial backoff delay (ms).
    pub base_delay_ms: u32,
    /// Maximum retry attempts after first failure.
    pub max_retries: u32,
    /// Cap on exponential backoff delay (ms).
    pub max_delay_ms: u32,
    /// Symmetric jitter percentage `[0, 50]`.
    pub jitter_pct: u32,
    /// Request arrival seed.
    pub seed: u64,
    /// Requests that eventually succeeded.
    pub succeeded: u32,
    /// Requests that exhausted retries.
    pub exhausted: u32,
    /// Total RPC attempts sent (measures retry storm amplification).
    pub total_attempts: u64,
    /// Cumulative latency experienced across all requests (ms).
    pub total_latency_ms: u64,
}

impl RetryWorld {
    /// Canonical retry snapshot.
    pub fn base() -> Self {
        Self {
            base_delay_ms: 20,
            max_retries: 4,
            max_delay_ms: 2000,
            jitter_pct: 20,
            seed: 0x7e71_0003_u64,
            succeeded: 0,
            exhausted: 0,
            total_attempts: 0,
            total_latency_ms: 0,
        }
    }

    /// Deterministic 64-bit state digest.
    pub fn state_hash(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325_u64;
        for v in [
            self.base_delay_ms,
            self.max_retries,
            self.max_delay_ms,
            self.jitter_pct,
            self.succeeded,
            self.exhausted,
        ] {
            h = fnv_u32(h, v);
        }
        h = fnv_u32(h, (self.total_attempts & 0xffff_ffff) as u32);
        fnv_u32(h, (self.total_latency_ms & 0xffff_ffff) as u32)
    }
}

/// Simulate `requests` RPCs against a deterministic outage window.
pub fn step_retry_world(w: &mut RetryWorld, requests: u32) {
    let mut rng = XorShift64::new(w.seed);
    let outage_start = 150_u64;
    let outage_end = 450_u64;
    for r in 0..requests {
        let mut t = u64::from(r) * 10;
        let mut ok = false;
        let max_a = w.max_retries.saturating_add(1);
        for attempt in 0..max_a {
            w.total_attempts += 1;
            let in_outage = t >= outage_start && t <= outage_end;
            let drop = (rng.next_u64() % 100) < if in_outage { 80 } else { 5 };
            if !drop {
                ok = true;
                w.total_latency_ms += t - u64::from(r) * 10 + 12;
                break;
            }
            if attempt + 1 < max_a {
                let shift = attempt.min(10);
                let raw = (u64::from(w.base_delay_ms) << shift).min(u64::from(w.max_delay_ms));
                let span = (raw * u64::from(w.jitter_pct.min(50))) / 100;
                let jitter = if span > 0 { (rng.next_u64() % (span * 2 + 1)) as i64 - (span as i64) } else { 0 };
                let delay = (raw as i64 + jitter).max(1) as u64;
                t += delay;
            }
        }
        if ok {
            w.succeeded += 1;
        } else {
            w.exhausted += 1;
            w.total_latency_ms += t - u64::from(r) * 10;
        }
    }
}

/// Build `count` retry-policy forks sweeping `(base_delay, max_retries, jitter)`.
pub fn build_retry_forks(count: usize) -> Vec<RetryWorld> {
    let base = RetryWorld::base();
    (0..count)
        .map(|i| {
            let mut w = base;
            w.base_delay_ms = 10 + ((i as u32) % 25) * 10;
            w.max_retries = 1 + (((i / 25) as u32) % 6);
            w.jitter_pct = ((i / 150) as u32 % 6) * 10;
            w
        })
        .collect()
}

/// Run any integer domain across `threads` CPU cores deterministically.
pub fn run_domain_parallel<T: Copy + Send>(
    initial: &[T],
    ticks: u32,
    threads: usize,
    step_fn: fn(&mut T, u32),
) -> Vec<T> {
    if initial.is_empty() {
        return Vec::new();
    }
    let nthreads = threads.max(1).min(initial.len());
    let chunk_size = initial.len().div_ceil(nthreads);
    let mut out = initial.to_vec();
    std::thread::scope(|scope| {
        for chunk in out.chunks_mut(chunk_size) {
            scope.spawn(move || {
                for item in chunk {
                    step_fn(item, ticks);
                }
            });
        }
    });
    out
}

/// Pull out `sample_count` distinct random copies (Fisher-Yates partial shuffle)
/// and verify each matches its standalone run.
pub fn verify_domain_pullout<T: Copy + Eq>(
    initial: &[T],
    results: &[T],
    ticks: u32,
    sample_count: usize,
    seed: u64,
    step_fn: fn(&mut T, u32),
) -> Result<usize, usize> {
    assert_eq!(initial.len(), results.len());
    let n = initial.len();
    if n == 0 || sample_count == 0 {
        return Ok(0);
    }
    let mut rng = XorShift64::new(seed);
    let take = sample_count.min(n);
    let mut indices: Vec<usize> = (0..n).collect();
    for i in 0..take {
        let j = i + (rng.next_u64() as usize) % (n - i);
        indices.swap(i, j);
        let idx = indices[i];
        let mut alone = initial[idx];
        step_fn(&mut alone, ticks);
        if alone != results[idx] {
            return Err(idx);
        }
    }
    Ok(take)
}

/// Deterministically select the fork index maximizing `score_fn` (tie-break: lowest index).
pub fn select_best_fork<T>(results: &[T], score_fn: fn(&T) -> i64) -> Option<usize> {
    let mut best: Option<(usize, i64)> = None;
    for (i, item) in results.iter().enumerate() {
        let sc = score_fn(item);
        if best.map_or(true, |(_, bs)| sc > bs) {
            best = Some((i, sc));
        }
    }
    best.map(|(i, _)| i)
}
