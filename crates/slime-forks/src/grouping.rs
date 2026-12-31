//! Online path-similarity grouping for cross-world SIMD lanes (from E07).
//!
//! Packing divergent futures together wastes masked vector lanes. `group_by_key`
//! orders copies by a deterministic regime/parameter bucket key so neighbouring
//! lanes share similar control paths, and `scatter_by_perm` restores original
//! fork order without changing any copy's arithmetic bits.

/// Reversible permutation mapping packed execution order back to original indices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkPermutation {
    /// `packed_to_orig[packed_idx] == original_fork_idx`.
    pub packed_to_orig: Vec<usize>,
    /// Number of distinct bucket keys observed.
    pub distinct_buckets: usize,
}

impl ForkPermutation {
    /// Identity permutation (no reordering).
    pub fn identity(count: usize) -> Self {
        Self {
            packed_to_orig: (0..count).collect(),
            distinct_buckets: count.min(1),
        }
    }

    /// Build a stable bucket-sorted permutation from caller-supplied `(key, idx)`.
    pub fn from_keys<K: Ord>(keys: &[K]) -> Self {
        let mut order: Vec<usize> = (0..keys.len()).collect();
        order.sort_by(|&a, &b| keys[a].cmp(&keys[b]).then_with(|| a.cmp(&b)));
        let mut distinct_buckets = 0usize;
        let mut prev: Option<usize> = None;
        for &idx in &order {
            if prev.map_or(true, |p| keys[p] != keys[idx]) {
                distinct_buckets += 1;
            }
            prev = Some(idx);
        }
        Self {
            packed_to_orig: order,
            distinct_buckets,
        }
    }

    /// Reorder `src` into packed execution order according to this permutation.
    pub fn gather<T: Copy>(&self, src: &[T]) -> Vec<T> {
        let mut out = Vec::with_capacity(self.packed_to_orig.len());
        for &orig in &self.packed_to_orig {
            out.push(src[orig]);
        }
        out
    }

    /// Scatter packed results back into original fork indices.
    pub fn scatter<T: Copy>(&self, packed: &[T], default_val: T) -> Vec<T> {
        let mut out = vec![default_val; self.packed_to_orig.len()];
        for (p_idx, &orig) in self.packed_to_orig.iter().enumerate() {
            out[orig] = packed[p_idx];
        }
        out
    }
}
