//! Core profile-guided optimization types, validation, summaries, and layout helpers.

use std::collections::{BTreeMap, BTreeSet};

use slime_mir::opt::{ProfileData, PROFILE_SCHEMA_VERSION};
use slime_mir::{Module, Type};

use crate::targets::canonical_arch_os_env;

/// Profile-guided optimization mode passed to native LLVM codegen and linking.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PgoMode {
    /// Disabled (default): zero instrumentation, zero metadata, zero binary overhead.
    #[default]
    Off,
    /// Emit race-free entry, block, edge, and scalar value counters and link the
    /// C11 dumper writing canonical `slime-pgo-profile v1` to `$SLIME_PGO_OUT`.
    Generate,
    /// Validate and apply a verified `ProfileData` for layout, inlining, and specialization.
    Use(ProfileData),
}

/// Temperature bucket assigned to a function from a validated profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FnTemp {
    /// Executed frequently relative to the hottest function in the profile.
    Hot,
    /// Executed, below the hot cutoff and above the cold cutoff.
    Warm,
    /// Explicitly recorded with zero executions (or far below the hottest function).
    Cold,
    /// Absent from `func_hits` (for example a helper emitted after training).
    Unknown,
}

/// Deterministic temperature thresholds and lookup helpers derived from [`ProfileData`].
#[derive(Clone, Debug)]
pub(crate) struct ProfileSummary {
    pub(crate) max_fn_hits: u64,
    pub(crate) hot_fn_threshold: u64,
    pub(crate) cold_fn_threshold: u64,
    pub(crate) inline_hot_blocks: usize,
    pub(crate) inline_hot_stmts: usize,
}

impl ProfileSummary {
    pub(crate) fn from_profile(profile: &ProfileData) -> Self {
        let max_fn_hits = profile.func_hits.values().copied().max().unwrap_or(0);
        let hot_fn_threshold = if max_fn_hits >= 10 {
            (max_fn_hits / 20).max(2)
        } else {
            u64::MAX
        };
        let cold_fn_threshold = if max_fn_hits >= 10_000 {
            max_fn_hits / 10_000
        } else {
            0
        };
        Self {
            max_fn_hits,
            hot_fn_threshold,
            cold_fn_threshold,
            inline_hot_blocks: 40,
            inline_hot_stmts: 160,
        }
    }

    pub(crate) fn fn_temp(&self, profile: &ProfileData, name: &str) -> FnTemp {
        if self.max_fn_hits == 0 {
            return FnTemp::Unknown;
        }
        let Some(&hits) = profile.func_hits.get(name) else {
            return FnTemp::Unknown;
        };
        if hits >= self.hot_fn_threshold {
            FnTemp::Hot
        } else if hits <= self.cold_fn_threshold {
            FnTemp::Cold
        } else {
            FnTemp::Warm
        }
    }
}

/// Returns `true` iff `profile_triple` and `target_triple` denote the same `(arch, os, env)`.
fn triples_compatible(profile_triple: &str, target_triple: &str) -> bool {
    let p = profile_triple.trim();
    let t = target_triple.trim();
    if p.is_empty() || t.is_empty() || p == t {
        return true;
    }
    if p == "local" || t == "local" {
        return true;
    }
    let pa = canonical_arch_os_env(p);
    let ta = canonical_arch_os_env(t);
    pa.0 == ta.0 && pa.1 == ta.1 && (pa.2 == ta.2 || pa.2.is_empty() || ta.2.is_empty())
}

/// Validates schema version, canonical integrity, and target-triple compatibility.
pub fn validate_profile_for_target(
    profile: &ProfileData,
    target_triple: &str,
) -> Result<(), String> {
    if profile.schema_version != PROFILE_SCHEMA_VERSION {
        return Err(format!(
            "unsupported profile schema version {} (expected {PROFILE_SCHEMA_VERSION})",
            profile.schema_version
        ));
    }
    let roundtrip = profile.encode_text();
    ProfileData::decode_text(&roundtrip)?;
    if !triples_compatible(&profile.target_triple, target_triple) {
        return Err(format!(
            "profile target `{}` is incompatible with build target `{target_triple}`",
            profile.target_triple
        ));
    }
    Ok(())
}

/// Merges multiple compatible profiles deterministically via saturating addition.
pub fn merge_profiles(profiles: &[ProfileData]) -> Result<ProfileData, String> {
    let Some(first) = profiles.first() else {
        return Err("cannot merge an empty list of profiles".to_owned());
    };
    let mut merged = ProfileData::new(&first.target_triple, &first.compiler_version);
    for p in profiles {
        if p.schema_version != PROFILE_SCHEMA_VERSION {
            return Err(format!(
                "unsupported profile schema version {} (expected {PROFILE_SCHEMA_VERSION})",
                p.schema_version
            ));
        }
        if !triples_compatible(&merged.target_triple, &p.target_triple) {
            return Err(format!(
                "cannot merge incompatible profile targets `{}` and `{}`",
                merged.target_triple, p.target_triple
            ));
        }
        for (name, &hits) in &p.func_hits {
            merged.record_func(name, hits);
        }
        for ((name, bb), &hits) in &p.block_hits {
            merged.record_block(name, *bb, hits);
        }
        for ((name, from, to), &hits) in &p.edge_hits {
            merged.record_edge(name, *from, *to, hits);
        }
        for ((name, idx, key), &hits) in &p.const_arg_hits {
            merged.record_const_arg(name, *idx, key, hits);
        }
    }
    Ok(merged)
}

/// Scales edge execution counts into non-negative `i32` LLVM `branch_weights`.
///
/// Preserves exact zero counts (truly untaken edges) while clamping any non-zero
/// count to at least `1` when downscaling past `i32::MAX`. Returns `None` when
/// fewer than two arms are present or every count is zero.
pub(crate) fn scale_branch_weights(counts: &[u64]) -> Option<Vec<i32>> {
    if counts.len() < 2 {
        return None;
    }
    let max = counts.iter().copied().max().unwrap_or(0);
    if max == 0 {
        return None;
    }
    let cap = i32::MAX as u64;
    let out = counts
        .iter()
        .map(|&c| {
            if c == 0 {
                0
            } else if max <= cap {
                c as i32
            } else {
                let scaled = (u128::from(c) * u128::from(cap)) / u128::from(max);
                scaled.max(1).min(u128::from(cap)) as i32
            }
        })
        .collect();
    Some(out)
}

/// Returns function indices sorted hot-descending, warm/unknown, then cold
/// without mutating `module.functions` (preserving all `FuncId`s).
pub(crate) fn sorted_fn_indices(module: &Module, profile: &ProfileData) -> Vec<usize> {
    let summary = ProfileSummary::from_profile(profile);
    let mut indices: Vec<usize> = (0..module.functions.len()).collect();
    indices.sort_by(|&a, &b| {
        let fa = &module.functions[a];
        let fb = &module.functions[b];
        let bucket = |name: &str| match summary.fn_temp(profile, name) {
            FnTemp::Hot => 0u8,
            FnTemp::Warm => 1u8,
            FnTemp::Unknown => 2u8,
            FnTemp::Cold => 3u8,
        };
        let ba = bucket(&fa.name);
        let bb = bucket(&fb.name);
        let ha = profile.func_count(&fa.name);
        let hb = profile.func_count(&fb.name);
        ba.cmp(&bb)
            .then_with(|| hb.cmp(&ha))
            .then_with(|| fa.name.cmp(&fb.name))
    });
    indices
}

/// Returns linker symbol names ordered hottest-first for `-order_file` /
/// `--symbol-ordering-file`. Only safe ASCII identifier symbols are emitted.
pub(crate) fn linker_order_symbols(
    llvm_ir: &str,
    profile: &ProfileData,
    is_apple: bool,
) -> Vec<String> {
    let mut defined: BTreeSet<&str> = BTreeSet::new();
    for line in llvm_ir.lines() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with("define ") {
            continue;
        }
        let Some(at) = trimmed.find('@') else {
            continue;
        };
        let rest = &trimmed[at + 1..];
        let end = rest
            .bytes()
            .position(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$')))
            .unwrap_or(rest.len());
        let sym = &rest[..end];
        if !sym.is_empty() && !sym.contains("__slime_pgo_") {
            defined.insert(sym);
        }
    }
    let mut ranked: Vec<(&str, u64)> = defined
        .into_iter()
        .filter_map(|sym| {
            let hits = profile.func_hits.get(sym).copied()?;
            (hits > 0).then_some((sym, hits))
        })
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));

    let mut seen = BTreeMap::<String, ()>::new();
    let mut out = Vec::with_capacity(ranked.len());
    for (sym, _) in ranked {
        let entry = if is_apple {
            format!("_{sym}")
        } else {
            sym.to_owned()
        };
        if seen.insert(entry.clone(), ()).is_none() {
            out.push(entry);
        }
    }
    out
}

/// Returns `true` iff `ty` is a scalar eligible for exact bit-pattern value profiling
/// and guarded IEEE-754-safe specialization.
pub(crate) fn is_value_profile_scalar(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Bool | Type::I32 | Type::I64 | Type::U32 | Type::U64 | Type::F32 | Type::F64
    )
}
