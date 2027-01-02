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
            inline_hot_blocks: 8,
            inline_hot_stmts: 32,
        }
    }
}

/// Returns `true` iff `s` is missing or a placeholder wildcard rather than a concrete target triple.
fn is_missing_or_wildcard_triple(s: &str) -> bool {
    matches!(s.trim(), "" | "local")
}

/// Returns `true` iff `profile_triple` and `target_triple` are both concrete and denote the same `(arch, os, env)`.
fn triples_compatible(profile_triple: &str, target_triple: &str) -> bool {
    let p = profile_triple.trim();
    let t = target_triple.trim();
    if is_missing_or_wildcard_triple(p) || is_missing_or_wildcard_triple(t) {
        return false;
    }
    if p == t {
        return true;
    }
    let pa = canonical_arch_os_env(p);
    let ta = canonical_arch_os_env(t);
    pa.0 != "unknown"
        && !pa.1.is_empty()
        && pa.0 == ta.0
        && pa.1 == ta.1
        && (pa.2 == ta.2 || pa.2.is_empty() || ta.2.is_empty())
}

/// Validates schema version, canonical integrity, and concrete target-triple compatibility.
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
    if is_missing_or_wildcard_triple(&profile.target_triple) {
        return Err(format!(
            "profile is missing a concrete target_triple (got `{}`)",
            profile.target_triple
        ));
    }
    if is_missing_or_wildcard_triple(target_triple) {
        return Err(format!(
            "build target is missing a concrete target_triple (got `{target_triple}`)"
        ));
    }
    if !triples_compatible(&profile.target_triple, target_triple) {
        return Err(format!(
            "profile target `{}` is incompatible with build target `{target_triple}`",
            profile.target_triple
        ));
    }
    Ok(())
}

/// Merges multiple compatible profiles deterministically via saturating addition.
///
/// Rejects empty or `"local"` placeholder target triples outright so missing
/// metadata can never silently match or bridge incompatible targets.
pub fn merge_profiles(profiles: &[ProfileData]) -> Result<ProfileData, String> {
    let Some(first) = profiles.first() else {
        return Err("cannot merge an empty list of profiles".to_owned());
    };
    if is_missing_or_wildcard_triple(&first.target_triple) {
        return Err(format!(
            "cannot merge profile missing a concrete target_triple (got `{}`)",
            first.target_triple
        ));
    }
    let concrete_triple = first.target_triple.as_str();
    for p in profiles {
        if p.schema_version != PROFILE_SCHEMA_VERSION {
            return Err(format!(
                "unsupported profile schema version {} (expected {PROFILE_SCHEMA_VERSION})",
                p.schema_version
            ));
        }
        if is_missing_or_wildcard_triple(&p.target_triple) {
            return Err(format!(
                "cannot merge profile missing a concrete target_triple (got `{}`)",
                p.target_triple
            ));
        }
        if !triples_compatible(concrete_triple, &p.target_triple) {
            return Err(format!(
                "cannot merge incompatible profile targets `{concrete_triple}` and `{}`",
                p.target_triple
            ));
        }
    }
    let mut merged = ProfileData::new(concrete_triple, &first.compiler_version);
    for p in profiles {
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
/// Specialized clones (`<orig>__pgo_val_<tag>`) inherit the guard's hot hits.
pub(crate) fn sorted_fn_indices(
    module: &Module,
    profile: &ProfileData,
    extra_hits: &BTreeMap<String, u64>,
) -> Vec<usize> {
    let summary = ProfileSummary::from_profile(profile);
    let lookup_hits = |name: &str| -> Option<u64> {
        profile
            .func_hits
            .get(name)
            .copied()
            .or_else(|| extra_hits.get(name).copied())
    };
    let mut indices: Vec<usize> = (0..module.functions.len()).collect();
    indices.sort_by(|&a, &b| {
        let fa = &module.functions[a];
        let fb = &module.functions[b];
        let bucket = |name: &str| match lookup_hits(name) {
            None => 2u8,
            Some(hits) if summary.max_fn_hits > 0 && hits >= summary.hot_fn_threshold => 0u8,
            Some(hits) if summary.max_fn_hits > 0 && hits <= summary.cold_fn_threshold => 3u8,
            Some(_) => 1u8,
        };
        let ba = bucket(&fa.name);
        let bb = bucket(&fb.name);
        let ha = lookup_hits(&fa.name).unwrap_or(0);
        let hb = lookup_hits(&fb.name).unwrap_or(0);
        ba.cmp(&bb)
            .then_with(|| hb.cmp(&ha))
            .then_with(|| fa.name.cmp(&fb.name))
    });
    indices
}

/// Returns linker symbol names ordered hottest-first for `-order_file` /
/// `--symbol-ordering-file`, rewriting promoted internal symbols through
/// the exact CGU `orig -> mangled` rename map (`__slime_cgu_*`).
/// Only safe ASCII identifier symbols are emitted.
pub(crate) fn linker_order_symbols_with_renames(
    llvm_ir: &str,
    profile: &ProfileData,
    renames: &BTreeMap<String, String>,
    is_apple: bool,
) -> Vec<String> {
    let is_safe_sym = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$'))
    };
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
            let hits = profile.func_hits.get(sym).copied().or_else(|| {
                let (orig, _) = sym.split_once("__pgo_val_")?;
                profile.func_hits.get(orig).copied()
            })?;
            (hits > 0).then_some((sym, hits))
        })
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));

    let mut seen = BTreeMap::<String, ()>::new();
    let mut out = Vec::with_capacity(ranked.len());
    for (sym, _) in ranked {
        let link_sym = renames.get(sym).map_or(sym, String::as_str);
        if !is_safe_sym(link_sym) {
            continue;
        }
        let entry = if is_apple {
            format!("_{link_sym}")
        } else {
            link_sym.to_owned()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linker_order_rewrites_cgu_promoted_and_collision_symbols() {
        let ir = "\
target triple = \"x86_64-pc-linux-gnu\"
define internal i32 @__pkg_a__send(i32 %x) {
  ret i32 %x
}
define internal i32 @__slime_cgu___pkg_a__send(i32 %x) {
  ret i32 %x
}
define internal i32 @__pkg_a__send__pgo_val_0(i32 %x) {
  ret i32 %x
}
define internal i32 @__pkg_b__caller(i32 %x) {
  %a = call i32 @__pkg_a__send(i32 %x)
  %b = call i32 @__slime_cgu___pkg_a__send(i32 %a)
  %c = call i32 @__pkg_a__send__pgo_val_0(i32 %b)
  ret i32 %c
}
define i32 @main() {
  %r = call i32 @__pkg_b__caller(i32 1)
  ret i32 %r
}
";
        let (_units, renames) = (2usize..=5usize)
            .find_map(|n| {
                let p = crate::cgu::partition_module_ir_with_renames(ir, n, false)
                    .expect("partition ok")?;
                p.renames.contains_key("__pkg_a__send").then_some((p.units, p.renames))
            })
            .expect("expected cross-unit promotion of __pkg_a__send");
        let mut prof = ProfileData::new("x86_64-pc-linux-gnu", "test");
        prof.record_func("__pkg_a__send", 100);
        prof.record_func("__slime_cgu___pkg_a__send", 50);
        prof.record_func("__pkg_b__caller", 25);
        prof.record_func("main", 1);

        let linux = linker_order_symbols_with_renames(ir, &prof, &renames, false);
        let mangled_send = &renames["__pkg_a__send"];
        assert!(mangled_send.starts_with("__slime_cgu_"), "{mangled_send}");
        assert_eq!(
            linux,
            vec![
                mangled_send.clone(),
                renames["__pkg_a__send__pgo_val_0"].clone(),
                renames
                    .get("__slime_cgu___pkg_a__send")
                    .cloned()
                    .unwrap_or_else(|| "__slime_cgu___pkg_a__send".into()),
                renames
                    .get("__pkg_b__caller")
                    .cloned()
                    .unwrap_or_else(|| "__pkg_b__caller".into()),
                "main".into(),
            ]
        );
        let apple = linker_order_symbols_with_renames(ir, &prof, &renames, true);
        assert_eq!(apple.len(), linux.len());
        assert!(apple.iter().zip(&linux).all(|(a, l)| a == &format!("_{l}")));
    }

    #[test]
    fn linker_order_skips_unsafe_renamed_symbols() {
        let ir = "define internal i32 @ok() {\n  ret i32 0\n}\n";
        let mut prof = ProfileData::new("x86_64-pc-linux-gnu", "test");
        prof.record_func("ok", 10);
        let mut bad = BTreeMap::new();
        bad.insert("ok".to_owned(), "bad\nname".to_owned());
        assert!(linker_order_symbols_with_renames(ir, &prof, &bad, false).is_empty());
    }
}
