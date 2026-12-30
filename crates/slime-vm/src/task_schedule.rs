//! Deterministic exploration and seeded replay of VM task dispatches.
//! A choice is an offset into the remaining ready tasks, recorded in execution
//! order. A child can itself enter a scope or park, so choices are consumed at
//! dispatch rather than precomputed for a whole scope.
use crate::VmError;

#[derive(Clone, Debug, Default)]
pub struct TaskSchedule {
    choices: Vec<(usize, usize)>,
    cursor: usize,
    seed: Option<u64>,
    rng_state: u64,
}

impl TaskSchedule {
    /// Construct a seeded schedule that chooses reproducibly among ready tasks.
    /// Running the same program with the same seed executes the exact same order.
    pub fn seeded(seed: u64) -> Self {
        Self {
            choices: Vec::new(),
            cursor: 0,
            seed: Some(seed),
            rng_state: seed ^ 0x9e37_79b9_7f4a_7c15,
        }
    }

    /// Construct a replay schedule from a previously recorded `history()`.
    pub fn from_history(history: Vec<(usize, usize)>) -> Self {
        Self {
            choices: history,
            cursor: 0,
            seed: None,
            rng_state: 0,
        }
    }

    /// Seed used for stochastic deterministic selection, if any.
    pub fn seed(&self) -> Option<u64> {
        self.seed
    }

    fn next_u64(&mut self) -> u64 {
        // SplitMix64: fast, deterministic, zero dependencies.
        self.rng_state = self.rng_state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.rng_state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub(crate) fn select(&mut self, ready: usize) -> Result<usize, VmError> {
        debug_assert!(ready > 1);
        if self.cursor == self.choices.len() {
            let pick = if self.seed.is_some() {
                (self.next_u64() as usize) % ready
            } else {
                0
            };
            self.choices.push((ready, pick));
        }
        let (expected, offset) = self.choices[self.cursor];
        if ready != expected {
            return Err(VmError::Runtime("task replay changed its ready set".into()));
        }
        self.cursor += 1;
        Ok(offset)
    }

    /// Executed (number ready, selected offset) pairs in chronological order.
    pub fn history(&self) -> &[(usize, usize)] {
        &self.choices[..self.cursor]
    }

    /// Advance the last unexhausted decision. Discard the old suffix because
    /// a different dispatch may change every subsequent choice.
    pub fn advance(&mut self) -> bool {
        let Some(i) = self.history().iter().rposition(|&(n, k)| k + 1 < n) else {
            return false;
        };
        self.choices.truncate(i + 1);
        self.choices[i].1 += 1;
        self.cursor = 0;
        true
    }

    pub(crate) fn complete(&self) -> bool {
        self.cursor == self.choices.len()
    }

    pub(crate) fn rewind(&mut self) {
        self.cursor = 0;
        if let Some(seed) = self.seed {
            self.rng_state = seed ^ 0x9e37_79b9_7f4a_7c15;
        }
    }
}
