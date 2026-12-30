//! Per-node simulated monotonic and wall clocks with drift, NTP jumps, and freeze windows.

/// Maximum clock drift rate allowed (±5% = ±50,000 ppm).
pub const MAX_DRIFT_PPM: i64 = 50_000;

/// Per-node clock view over the world's shared virtual monotonic time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeClock {
    /// Base monotonic offset added to global virtual time when reading this node's clock.
    pub mono_offset_ns: u64,
    /// Signed offset (in `i128` to avoid wrapping `u64` offsets above `i64::MAX`)
    /// applied on top of monotonic time to yield wall clock nanoseconds.
    pub wall_offset_ns: i128,
    /// Clock rate error in parts-per-million (`+10_000` = +1% fast, `-10_000` = -1% slow).
    pub drift_ppm: i64,
    /// Anchor virtual timestamp where `drift_ppm` / `wall_offset_ns` were last updated.
    anchor_real_ns: u64,
    /// Accumulated node monotonic time at `anchor_real_ns`.
    anchor_mono_ns: u64,
    /// Optional virtual timestamp until which this node is frozen (GC/VM pause).
    pub paused_until_ns: Option<u64>,
}

impl NodeClock {
    pub fn new(mono_offset_ns: u64, start_wall_ns: i64, drift_ppm: i64) -> Self {
        Self {
            mono_offset_ns,
            wall_offset_ns: i128::from(start_wall_ns).saturating_sub(i128::from(mono_offset_ns)),
            drift_ppm: drift_ppm.clamp(-MAX_DRIFT_PPM, MAX_DRIFT_PPM),
            anchor_real_ns: 0,
            anchor_mono_ns: mono_offset_ns,
            paused_until_ns: None,
        }
    }

    /// Monotonic clock reading in nanoseconds at global `virtual_now_ns`.
    pub fn mono_ns(&self, virtual_now_ns: u64) -> u64 {
        let elapsed = virtual_now_ns.saturating_sub(self.anchor_real_ns) as i128;
        let scaled = elapsed.saturating_mul(1_000_000i128 + i128::from(self.drift_ppm)) / 1_000_000;
        let delta = scaled.max(0) as u64;
        self.anchor_mono_ns.saturating_add(delta)
    }

    /// Wall clock reading in nanoseconds (may jump forward or backward on NTP skew).
    pub fn wall_ns(&self, virtual_now_ns: u64) -> i64 {
        let mono = i128::from(self.mono_ns(virtual_now_ns));
        let wall = mono.saturating_add(self.wall_offset_ns);
        wall.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }

    /// Applies an instantaneous forward or backward wall-clock jump (NTP skew).
    pub fn jump_wall_ns(&mut self, delta_ns: i64) {
        self.wall_offset_ns = self.wall_offset_ns.saturating_add(i128::from(delta_ns));
    }

    /// Changes clock drift rate continuously without causing monotonic rollback.
    pub fn set_drift_ppm(&mut self, virtual_now_ns: u64, drift_ppm: i64) {
        self.anchor_mono_ns = self.mono_ns(virtual_now_ns);
        self.anchor_real_ns = virtual_now_ns;
        self.drift_ppm = drift_ppm.clamp(-MAX_DRIFT_PPM, MAX_DRIFT_PPM);
    }

    /// Freezes this node until `virtual_now_ns + duration_ns` (extending any existing pause).
    pub fn pause_for(&mut self, virtual_now_ns: u64, duration_ns: u64) {
        let until = virtual_now_ns.saturating_add(duration_ns);
        self.paused_until_ns = Some(self.paused_until_ns.map_or(until, |cur| cur.max(until)));
    }

    /// True if this node is paused at `virtual_now_ns`.
    pub fn is_paused(&self, virtual_now_ns: u64) -> bool {
        self.paused_until_ns.is_some_and(|u| virtual_now_ns < u)
    }

    /// Clears any expired pause window.
    pub fn clear_expired_pause(&mut self, virtual_now_ns: u64) {
        if self.paused_until_ns.is_some_and(|u| virtual_now_ns >= u) {
            self.paused_until_ns = None;
        }
    }

    /// Converts a node-relative pause end or wake timestamp back to at least `virtual_now_ns`.
    pub fn resume_at(&self, virtual_now_ns: u64) -> u64 {
        self.paused_until_ns
            .map_or(virtual_now_ns, |u| u.max(virtual_now_ns))
    }
}

/// Computes simulated-to-real speedup ratio (`virtual_ns / max(wall_ns, 1)`).
pub fn speedup_ratio(virtual_ns: u64, wall_ns: u128) -> f64 {
    let denom = wall_ns.max(1) as f64;
    virtual_ns as f64 / denom
}
