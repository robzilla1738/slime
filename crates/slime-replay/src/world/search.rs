//! Coverage-guided and rare-state multiverse search for [`World`] simulations.
//!
//! Combines:
//! - swarm-testing seed exploration (`World::new` varies fault-family subsets per seed),
//! - inverse-frequency rarity tracking over world/service state features and real
//!   `slime_vm::Vm` MIR branch edges, and
//! - a prioritized corpus that replays high-rarity seeds (and optionally forks from
//!   saved [`WorldSnapshot`] states with targeted fault bursts).

use std::collections::BTreeMap;

use crate::prop::SeededRng;
use crate::sim::world::clock::speedup_ratio;
use crate::sim::world::engine::{WorldFailure, WorldMetrics};

/// Opaque hash identifying one observed rare-state feature (topology, service state, or MIR edge).
pub type FeatureKey = u64;

/// Tracks cumulative hit counts across all runs and scores novel/rare states higher.
#[derive(Clone, Debug, Default)]
pub struct RareStateTracker {
    hits: BTreeMap<FeatureKey, u64>,
}

impl RareStateTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn unique_features(&self) -> usize {
        self.hits.len()
    }

    pub fn hit_count(&self, key: FeatureKey) -> u64 {
        self.hits.get(&key).copied().unwrap_or(0)
    }

    /// Records `features` and returns `(newly_discovered, rarity_score)`.
    pub fn observe(&mut self, features: &[FeatureKey]) -> (usize, f64) {
        let mut novel = 0usize;
        let mut score = 0.0f64;
        for &k in features {
            let entry = self.hits.entry(k).or_insert(0);
            if *entry == 0 {
                novel += 1;
            }
            *entry = entry.saturating_add(1);
            score += 1.0 / (*entry as f64);
        }
        (novel, score)
    }

    /// Scores `features` without mutating hit counts (used to re-rank corpus entries).
    pub fn rarity_score(&self, features: &[FeatureKey]) -> f64 {
        features
            .iter()
            .map(|k| 1.0 / (self.hits.get(k).copied().unwrap_or(1).max(1) as f64))
            .sum()
    }
}

/// Configuration for [`search_world`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldSearchConfig {
    pub base_seed: u64,
    pub max_seeds: usize,
    pub max_corpus_size: usize,
    /// Stop as soon as the first reproducible failure is found.
    pub stop_on_failure: bool,
}

impl Default for WorldSearchConfig {
    fn default() -> Self {
        Self {
            base_seed: 1,
            max_seeds: 256,
            max_corpus_size: 64,
            stop_on_failure: true,
        }
    }
}

#[derive(Clone, Debug)]
struct CorpusItem {
    seed: u64,
    features: Vec<FeatureKey>,
}

/// Outcome returned by [`search_world`].
#[derive(Clone, Debug)]
pub struct WorldSearchReport {
    pub seeds_run: usize,
    pub total_virtual_time_ns: u64,
    pub total_wall_time_ns: u128,
    pub unique_features: usize,
    pub unique_mir_edges: usize,
    pub corpus_size: usize,
    pub failure: Option<WorldFailure>,
}

impl WorldSearchReport {
    pub fn aggregate_speedup(&self) -> f64 {
        speedup_ratio(self.total_virtual_time_ns, self.total_wall_time_ns)
    }
}

/// Drives deterministic rare-state-guided exploration over candidate seeds.
///
/// `eval_seed` runs a full simulation from `seed` and returns:
/// `(failure_opt, metrics, observed_features)`.
/// Seeds discovering rare/novel state features enter the corpus and steer derived
/// candidate seeds (via deterministic `SeededRng::fork` mutations) toward adjacent
/// rare states while keeping **every** discovered failure reproducible from its
/// single returned `u64` seed!
pub fn search_world(
    cfg: &WorldSearchConfig,
    mut eval_seed: impl FnMut(u64) -> (Option<WorldFailure>, WorldMetrics, Vec<FeatureKey>),
) -> WorldSearchReport {
    let mut tracker = RareStateTracker::new();
    let mut corpus: Vec<CorpusItem> = Vec::new();
    let mut rng = SeededRng::new(cfg.base_seed);
    let mut total_virtual_time_ns = 0u64;
    let mut total_wall_time_ns = 0u128;
    let mut unique_mir_edges = 0usize;
    let mut seeds_run = 0usize;
    let mut failure = None;

    for i in 0..cfg.max_seeds {
        // Alternate between fresh swarm exploration and rare-state-biased corpus mutation.
        let seed = if i < 8 || corpus.is_empty() || (i % 3 == 0) {
            cfg.base_seed.wrapping_add(i as u64)
        } else {
            // Re-score and pick the rarest corpus entry with mild randomized tie-breaking.
            let mut best_idx = 0usize;
            let mut best_score = -1.0f64;
            let sample_count = corpus.len().min(8);
            for _ in 0..sample_count {
                let idx = rng.gen_range_usize(corpus.len());
                let s = tracker.rarity_score(&corpus[idx].features);
                if s > best_score {
                    best_score = s;
                    best_idx = idx;
                }
            }
            let parent = corpus[best_idx].seed;
            // Derive a fresh reproducible u64 seed adjacent to the rare parent.
            let mut child_rng = SeededRng::new(parent);
            child_rng.fork(0x5241_5245u64.wrapping_add(i as u64)).next_u64()
        };

        let (fail, metrics, features) = eval_seed(seed);
        seeds_run += 1;
        total_virtual_time_ns = total_virtual_time_ns.saturating_add(metrics.virtual_time_ns);
        total_wall_time_ns = total_wall_time_ns.saturating_add(metrics.wall_elapsed_ns);
        unique_mir_edges = unique_mir_edges.max(metrics.unique_mir_edges);

        let (novel, _score) = tracker.observe(&features);
        let has_rare = features.iter().any(|k| tracker.hit_count(*k) <= 2);
        if novel > 0 || has_rare {
            corpus.push(CorpusItem { seed, features });
            if corpus.len() > cfg.max_corpus_size {
                corpus.sort_by(|a, b| {
                    tracker
                        .rarity_score(&b.features)
                        .total_cmp(&tracker.rarity_score(&a.features))
                });
                corpus.truncate(cfg.max_corpus_size);
            }
        }

        if let Some(f) = fail {
            failure = Some(f);
            if cfg.stop_on_failure {
                break;
            }
        }
    }

    WorldSearchReport {
        seeds_run,
        total_virtual_time_ns,
        total_wall_time_ns,
        unique_features: tracker.unique_features(),
        unique_mir_edges,
        corpus_size: corpus.len(),
        failure,
    }
}
