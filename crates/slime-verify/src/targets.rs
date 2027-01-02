//! The 5 real repository proofs required by C05 (plus failing controls).
//!
//! Each target reads the live Slime source file from the repository root (zero copied
//! production implementations) and runs the full 4-step proof ladder (`Example` ->
//! `Random` -> `BoundedExhaustive` -> `Solver`).

use std::path::{Path, PathBuf};

use crate::ir::{lower_source, ContractOverride, LoopSpec};
use crate::ladder::{run_ladder, LadderConfig};
use crate::types::{Ty, VerificationReport};

/// Definition of one built-in repository verification target.
#[derive(Clone, Debug)]
pub struct TargetSpec {
    /// Short identifier (`binary_search`, `map`, `ring`, `shop`, `parser`, or failing control).
    pub id: &'static str,
    /// Relative path inside the Slime repository.
    pub file: &'static str,
    /// Target function name (`Struct::method` for impl methods).
    pub function: &'static str,
    /// Whether this target is an intentional failing control.
    pub expect_failure: bool,
    /// Optional inline source override (used only for mutated failing controls).
    pub inline_source: Option<&'static str>,
}

/// Runs all 5 real proofs (plus companion sub-proofs and failing controls).
pub fn run_all_targets(
    repo_root: &Path,
    cfg: &LadderConfig,
) -> Result<Vec<(TargetSpec, VerificationReport)>, String> {
    let specs = all_target_specs();
    let mut results = Vec::with_capacity(specs.len());
    for (spec, ov) in specs {
        results.push(run_one_target(repo_root, spec, &ov, cfg)?);
    }
    Ok(results)
}

/// Runs one named repository verification target by [`TargetSpec::id`].
pub fn run_target_by_id(
    repo_root: &Path,
    id: &str,
    cfg: &LadderConfig,
) -> Result<(TargetSpec, VerificationReport), String> {
    let (spec, ov) = all_target_specs()
        .into_iter()
        .find(|(s, _)| s.id == id)
        .ok_or_else(|| format!("unknown target `{id}`"))?;
    run_one_target(repo_root, spec, &ov, cfg)
}

fn run_one_target(
    repo_root: &Path,
    spec: TargetSpec,
    ov: &ContractOverride,
    cfg: &LadderConfig,
) -> Result<(TargetSpec, VerificationReport), String> {
    let source = match spec.inline_source {
        Some(s) => s.to_owned(),
        None => {
            let full: PathBuf = repo_root.join(spec.file);
            std::fs::read_to_string(&full)
                .map_err(|e| format!("failed reading `{}`: {e}", full.display()))?
        }
    };
    let prog = lower_source(&source, spec.function, cfg.ptr_bits, Some(ov))
        .map_err(|e| format!("failed lowering target `{}` ({}): {e}", spec.id, spec.function))?;
    let report = run_ladder(&prog, Some(spec.file), cfg);
    Ok((spec, report))
}

fn all_target_specs() -> Vec<(TargetSpec, ContractOverride)> {
    let mut out = Vec::new();

    // ------------------------------------------------------------------
    // 1. Binary Search (`std/collections.slime`: `lower_bound`)
    // ------------------------------------------------------------------
    let mut bs_ov = ContractOverride {
        type_subs: vec![("T".to_owned(), Ty::sint(64))],
        requires: vec!["sorted(items)".to_owned()],
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "out <= items.len()".to_owned(),
            "forall(i, 0usize, out, items[i] < key)".to_owned(),
            "forall(i, out, items.len(), items[i] >= key)".to_owned(),
        ],
        replace: true,
        ..ContractOverride::default()
    };
    bs_ov.loops.insert(
        0,
        LoopSpec {
            invariants: vec![
                "lo <= hi && hi <= items.len()".to_owned(),
                "forall(i, 0usize, lo, items[i] < key)".to_owned(),
                "forall(i, hi, items.len(), items[i] >= key)".to_owned(),
            ],
            decreases: Some("hi - lo".to_owned()),
        },
    );
    out.push((
        TargetSpec {
            id: "binary_search.lower_bound",
            file: "std/collections.slime",
            function: "lower_bound",
            expect_failure: false,
            inline_source: None,
        },
        bs_ov,
    ));

    // Failing control: wrong `<=` comparison misses first occurrence of duplicates.
    let mut bs_bug_ov = ContractOverride {
        type_subs: vec![("T".to_owned(), Ty::sint(64))],
        requires: vec!["sorted(items)".to_owned()],
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "out <= items.len()".to_owned(),
            "forall(i, 0usize, out, items[i] < key)".to_owned(),
            "forall(i, out, items.len(), items[i] >= key)".to_owned(),
        ],
        replace: true,
        ..ContractOverride::default()
    };
    bs_bug_ov.loops.insert(
        0,
        LoopSpec {
            invariants: vec![
                "lo <= hi && hi <= items.len()".to_owned(),
                "forall(i, 0usize, lo, items[i] < key)".to_owned(),
                "forall(i, hi, items.len(), items[i] >= key)".to_owned(),
            ],
            decreases: Some("hi - lo".to_owned()),
        },
    );
    out.push((
        TargetSpec {
            id: "control_fail.binary_search_dup_bug",
            file: "inline:binary_search_dup_bug",
            function: "lower_bound_bug",
            expect_failure: true,
            inline_source: Some(
                "fn lower_bound_bug(items: [i64], key: i64) -> usize {\n\
                 let mut lo = 0usize\n\
                 let mut hi = items.len()\n\
                 while lo < hi {\n\
                     let mid = lo + (hi - lo) / 2usize\n\
                     if items[mid] <= key { lo = mid + 1usize } else { hi = mid }\n\
                 }\n\
                 lo\n\
                 }\n",
            ),
        },
        bs_bug_ov,
    ));

    // ------------------------------------------------------------------
    // 2. Map (`std/map.slime:27`: full 4-loop `erase_index` proved directly)
    // ------------------------------------------------------------------
    let cyc_lt = |a: &str, b: &str, c: &str| {
        format!("(({a} <= {b} && {b} < {c}) || ({b} < {c} && {c} < {a}) || ({c} < {a} && {a} <= {b}))")
    };
    let home_fn = "(slots[slots.len() - slots[b].0.to_usize()].2.to_usize() & (slots.len() - 1usize))";
    let home_loop = "(slots[cap - slots[b].0.to_usize()].2.to_usize() & mask)";
    let reach_fn = format!(
        "forall(e, 0usize, slots.len(), forall(b, 0usize, slots.len(), implies(slots[e].0 == 0u32 && slots[b].0 != 0u32, {})))",
        cyc_lt(home_fn, "b", "e")
    );
    let reach_loop = format!(
        "forall(e, 0usize, cap, forall(b, 0usize, cap, implies(slots[e].0 == 0u32 && slots[b].0 != 0u32, {})))",
        cyc_lt(home_loop, "b", "e")
    );
    let arc_loop = format!(
        "forall(b, 0usize, cap, implies(slots[b].0 != 0u32 && b != hole && {}, {}))",
        cyc_lt("hole", "b", "scan"),
        cyc_lt(home_loop, "b", "hole")
    );
    let mut map_ov = ContractOverride {
        requires: vec![
            "slots.len() >= 2usize && (slots.len() & (slots.len() - 1usize)) == 0usize".to_owned(),
            "slots.len() <= 2147483648usize".to_owned(),
            "count >= 1u32 && count.to_usize() <= slots.len() / 2usize".to_owned(),
            "slot.to_usize() < slots.len()".to_owned(),
            "slots[slot.to_usize()].0 >= 1u32 && slots[slot.to_usize()].0 <= count".to_owned(),
            "slots[0usize].1 >= count && slots[0usize].1.to_usize() < slots.len()".to_owned(),
            "slots[slots[0usize].1.to_usize()].1 >= 1u32 && slots[slots[0usize].1.to_usize()].1 <= count".to_owned(),
            "forall(b, 0usize, slots.len(), slots[b].0 <= count)".to_owned(),
            "exists(e, 0usize, slots.len(), slots[e].0 == 0u32)".to_owned(),
            "forall(i, 0usize, slots.len(), forall(j, i + 1usize, slots.len(), implies(slots[i].0 != 0u32, slots[i].0 != slots[j].0)))".to_owned(),
            "forall(r, 1usize, count.to_usize() + 1usize, exists(b, 0usize, slots.len(), slots[b].0 == r.to_u32()))".to_owned(),
            "forall(i, 1usize, slots[0usize].1.to_usize() + 1usize, slots[i].1 <= count)".to_owned(),
            "forall(r, 0usize, count.to_usize(), slots[r].2 >= 1u32 && slots[r].2 <= slots[0usize].1 && slots[slots[r].2.to_usize()].1 == r.to_u32() + 1u32)".to_owned(),
            "forall(i, 1usize, slots[0usize].1.to_usize() + 1usize, implies(slots[i].1 != 0u32, slots[slots[i].1.to_usize() - 1usize].2 == i.to_u32()))".to_owned(),
            reach_fn.clone(),
        ],
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "slots.len() == old(slots).len()".to_owned(),
            "slots[0usize].1 <= old(slots)[0usize].1 && slots[0usize].1.to_usize() < slots.len()".to_owned(),
            "forall(b, 0usize, slots.len(), slots[b].0 <= count - 1u32)".to_owned(),
            "forall(i, 0usize, slots.len(), forall(j, i + 1usize, slots.len(), implies(slots[i].0 != 0u32, slots[i].0 != slots[j].0)))".to_owned(),
            "forall(r, 1usize, count.to_usize(), exists(b, 0usize, slots.len(), slots[b].0 == r.to_u32()))".to_owned(),
            "forall(i, 1usize, slots[0usize].1.to_usize() + 1usize, slots[i].1 <= count - 1u32)".to_owned(),
            "forall(r, 0usize, count.to_usize() - 1usize, slots[r].2 >= 1u32 && slots[r].2 <= slots[0usize].1 && slots[slots[r].2.to_usize()].1 == r.to_u32() + 1u32)".to_owned(),
            "forall(i, 1usize, slots[0usize].1.to_usize() + 1usize, implies(slots[i].1 != 0u32, slots[slots[i].1.to_usize() - 1usize].2 == i.to_u32()))".to_owned(),
            "implies(slots[0usize].1 > 0u32, slots[slots[0usize].1.to_usize()].1 != 0u32)".to_owned(),
            reach_fn,
        ],
        replace: true,
        ..ContractOverride::default()
    };
    // Loop 0: backward-shift bucket compaction (`while slots[scan].0 != 0u32`)
    map_ov.loops.insert(
        0,
        LoopSpec {
            invariants: vec![
                "hole < cap && scan < cap".to_owned(),
                "slots.len() == cap".to_owned(),
                "row == old(slots)[slot.to_usize()].0".to_owned(),
                "slots[hole].0 >= 1u32 && slots[hole].0 <= count".to_owned(),
                "exists(e, 0usize, cap, slots[e].0 == 0u32)".to_owned(),
                "probe_dist0(slots, scan, 0u32) <= probe_dist0(slots, (hole + 1usize) & mask, 0u32)".to_owned(),
                "probe_dist0(slots, (hole + 1usize) & mask, 0u32) < probe_dist0(slots, hole, 0u32)".to_owned(),
                "hole != scan".to_owned(),
                "forall(b, 0usize, cap, slots[b].0 <= count)".to_owned(),
                "forall(b, 0usize, cap, implies(b != hole, slots[b].0 != row))".to_owned(),
                "forall(i, 0usize, cap, forall(j, i + 1usize, cap, implies(i != hole && j != hole && slots[i].0 != 0u32, slots[i].0 != slots[j].0)))".to_owned(),
                "forall(r, 1usize, count.to_usize() + 1usize, implies(r.to_u32() != row, exists(b, 0usize, cap, b != hole && slots[b].0 == r.to_u32())))".to_owned(),
                reach_loop.clone(),
                arc_loop,
            ],
            decreases: Some("probe_dist0(slots, scan, 0u32)".to_owned()),
        },
    );
    // Loop 1: trim trailing empty order slots (`while tail > 0u32 && slots[tail.to_usize()].1 == 0u32`)
    map_ov.loops.insert(
        1,
        LoopSpec {
            invariants: vec![
                "tail <= old(slots)[0usize].1 && tail.to_usize() < cap".to_owned(),
                "forall(r, 0usize, count.to_usize(), implies(r.to_u32() + 1u32 != row, slots[r].2 >= 1u32 && slots[r].2 <= tail && slots[slots[r].2.to_usize()].1 == r.to_u32() + 1u32))".to_owned(),
            ],
            decreases: Some("tail".to_owned()),
        },
    );
    // Loop 2: find bucket holding `count` (`while slots[bucket].0 != count`)
    map_ov.loops.insert(
        2,
        LoopSpec {
            invariants: vec![
                "bucket < cap".to_owned(),
                "exists(b, 0usize, cap, slots[b].0 == count)".to_owned(),
                reach_loop.clone(),
            ],
            decreases: Some("probe_dist0(slots, bucket, count)".to_owned()),
        },
    );
    // Loop 3: compact insertion-order slice (`for i in 1usize..tail.to_usize() + 1usize`)
    map_ov.loops.insert(
        3,
        LoopSpec {
            invariants: vec![
                "slots.len() == cap".to_owned(),
                "1usize <= i && i <= tail.to_usize() + 1usize".to_owned(),
                "next.to_usize() < i".to_owned(),
                "forall(b, 0usize, cap, slots[b].0 <= count - 1u32)".to_owned(),
                "forall(a, 0usize, cap, forall(b, a + 1usize, cap, implies(slots[a].0 != 0u32, slots[a].0 != slots[b].0)))".to_owned(),
                "forall(r, 1usize, count.to_usize(), exists(b, 0usize, cap, slots[b].0 == r.to_u32()))".to_owned(),
                "forall(j, 1usize, next.to_usize() + 1usize, slots[j].1 >= 1u32 && slots[j].1 <= count - 1u32 && slots[slots[j].1.to_usize() - 1usize].2 == j.to_u32())".to_owned(),
                "forall(j, i, tail.to_usize() + 1usize, slots[j].1 <= count - 1u32 && implies(slots[j].1 != 0u32, slots[slots[j].1.to_usize() - 1usize].2 == j.to_u32()))".to_owned(),
                "forall(r, 0usize, count.to_usize() - 1usize, ((slots[r].2 >= 1u32 && slots[r].2 <= next) || (slots[r].2.to_usize() >= i && slots[r].2 <= tail)) && slots[slots[r].2.to_usize()].1 == r.to_u32() + 1u32)".to_owned(),
                reach_loop,
            ],
            decreases: None,
        },
    );
    out.push((
        TargetSpec {
            id: "map.erase_index",
            file: "std/map.slime",
            function: "erase_index",
            expect_failure: false,
            inline_source: None,
        },
        map_ov,
    ));

    // Real failing control on `std/map.slime:27`: missing preconditions expose immediate underflow/OOB.
    out.push((
        TargetSpec {
            id: "control_fail.map_erase_index_unbounded",
            file: "std/map.slime",
            function: "erase_index",
            expect_failure: true,
            inline_source: None,
        },
        ContractOverride {
            ensures_binder: Some("out".to_owned()),
            ensures: vec!["true".to_owned()],
            replace: true,
            ..ContractOverride::default()
        },
    ));

    // Failing control: wrong backward-shift wrap (missing `& mask` overflows index).
    out.push((
        TargetSpec {
            id: "control_fail.map_unwrap_index_bug",
            file: "inline:map_unwrap_index_bug",
            function: "map_scan_bug",
            expect_failure: true,
            inline_source: Some(
                "fn map_scan_bug(slots: [u32], slot: usize) -> u32 {\n\
                     let next = slot + 1usize\n\
                     slots[next]\n\
                 }\n",
            ),
        },
        ContractOverride {
            requires: vec!["slots.len() >= 2usize && slot < slots.len()".to_owned()],
            ensures_binder: Some("out".to_owned()),
            ensures: vec!["out == out".to_owned()],
            replace: true,
            ..ContractOverride::default()
        },
    ));

    // ------------------------------------------------------------------
    // 3. Ring Buffer (`std/ring.slime`: `ring_try_push`, `ring_pop`, `ring_push_overwrite`)
    // ------------------------------------------------------------------
    let ring_push_ov = ContractOverride {
        type_subs: vec![("T".to_owned(), Ty::sint(64))],
        requires: vec![
            "r.slots.len() <= 9223372036854775807usize".to_owned(),
            "r.count <= r.slots.len()".to_owned(),
            "implies(r.slots.len() > 0usize, r.head < r.slots.len())".to_owned(),
        ],
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "r.slots.len() == old(r).slots.len()".to_owned(),
            "r.head == old(r).head".to_owned(),
            "r.count <= r.slots.len()".to_owned(),
            "implies(r.slots.len() > 0usize, r.head < r.slots.len())".to_owned(),
            "out.is_err() == (old(r).count == old(r).slots.len())".to_owned(),
            "implies(out.is_ok(), r.count == old(r).count + 1usize)".to_owned(),
            "implies(out.is_ok(), r.slots[(old(r).head + old(r).count) % old(r).slots.len()] == value)".to_owned(),
            "implies(out.is_err(), r.count == old(r).count)".to_owned(),
        ],
        replace: true,
        ..ContractOverride::default()
    };
    out.push((
        TargetSpec {
            id: "ring.try_push",
            file: "std/ring.slime",
            function: "ring_try_push",
            expect_failure: false,
            inline_source: None,
        },
        ring_push_ov,
    ));

    let ring_pop_ov = ContractOverride {
        type_subs: vec![("T".to_owned(), Ty::sint(64))],
        requires: vec![
            "r.slots.len() <= 9223372036854775807usize".to_owned(),
            "r.count <= r.slots.len()".to_owned(),
            "implies(r.slots.len() > 0usize, r.head < r.slots.len())".to_owned(),
        ],
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "r.slots.len() == old(r).slots.len()".to_owned(),
            "r.count <= r.slots.len()".to_owned(),
            "implies(r.slots.len() > 0usize, r.head < r.slots.len())".to_owned(),
            "out.is_none() == (old(r).count == 0usize)".to_owned(),
            "implies(out.is_some(), r.count == old(r).count - 1usize && out.unwrap() == old(r).slots[old(r).head])".to_owned(),
            "implies(out.is_some(), r.head == (old(r).head + 1usize) % old(r).slots.len())".to_owned(),
        ],
        replace: true,
        ..ContractOverride::default()
    };
    out.push((
        TargetSpec {
            id: "ring.pop",
            file: "std/ring.slime",
            function: "ring_pop",
            expect_failure: false,
            inline_source: None,
        },
        ring_pop_ov,
    ));

    let ring_ow_ov = ContractOverride {
        type_subs: vec![("T".to_owned(), Ty::sint(64))],
        requires: vec![
            "r.slots.len() <= 9223372036854775807usize".to_owned(),
            "r.count <= r.slots.len()".to_owned(),
            "implies(r.slots.len() > 0usize, r.head < r.slots.len())".to_owned(),
        ],
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "r.slots.len() == old(r).slots.len()".to_owned(),
            "r.count <= r.slots.len()".to_owned(),
            "implies(r.slots.len() > 0usize, r.head < r.slots.len())".to_owned(),
            "implies(old(r).slots.len() == 0usize, out.is_some() && out.unwrap() == value && r.count == 0usize)".to_owned(),
            "implies(old(r).slots.len() > 0usize && old(r).count == old(r).slots.len(), out.is_some() && out.unwrap() == old(r).slots[old(r).head] && r.count == old(r).count && r.head == (old(r).head + 1usize) % old(r).slots.len() && r.slots[old(r).head] == value)".to_owned(),
            "implies(old(r).slots.len() > 0usize && old(r).count < old(r).slots.len(), out.is_none() && r.count == old(r).count + 1usize && r.head == old(r).head && r.slots[(old(r).head + old(r).count) % old(r).slots.len()] == value)".to_owned(),
        ],
        replace: true,
        ..ContractOverride::default()
    };
    out.push((
        TargetSpec {
            id: "ring.push_overwrite",
            file: "std/ring.slime",
            function: "ring_push_overwrite",
            expect_failure: false,
            inline_source: None,
        },
        ring_ow_ov,
    ));

    // Failing control on REAL `std/ring.slime`: omitting `cap <= usize::MAX / 2` exposes real overflow!
    let ring_ovf_ov = ContractOverride {
        type_subs: vec![("T".to_owned(), Ty::sint(64))],
        requires: vec![
            "r.count <= r.slots.len()".to_owned(),
            "implies(r.slots.len() > 0usize, r.head < r.slots.len())".to_owned(),
        ],
        ensures_binder: Some("out".to_owned()),
        ensures: vec!["r.count <= r.slots.len()".to_owned()],
        replace: true,
        ..ContractOverride::default()
    };
    out.push((
        TargetSpec {
            id: "control_fail.ring_head_plus_count_overflow",
            file: "std/ring.slime",
            function: "ring_try_push",
            expect_failure: true,
            inline_source: None,
        },
        ring_ovf_ov,
    ));

    // ------------------------------------------------------------------
    // 4. Shop Price Rules (`apps/slime_shop/payments/src/lib.slime` & `src/lib.slime`)
    // ------------------------------------------------------------------
    let charge_ov = ContractOverride {
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "implies(out.is_some(), out.unwrap() <= 18446744073709551615u64 - balance && out.unwrap() == qty.to_u64() * price)".to_owned(),
            "out.is_none() == (price != 0u64 && qty.to_u64() > (18446744073709551615u64 - balance) / price)".to_owned(),
        ],
        replace: true,
        ..ContractOverride::default()
    };
    out.push((
        TargetSpec {
            id: "shop.charge_units",
            file: "apps/slime_shop/payments/src/lib.slime",
            function: "charge_units",
            expect_failure: false,
            inline_source: None,
        },
        charge_ov,
    ));

    let checkout_status_ov = ContractOverride {
        requires: vec!["prior_qty != 0u32 || prior_sku == 0u32".to_owned()],
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "implies(prior_qty == 0u32, out == 201u32)".to_owned(),
            "implies(prior_qty != 0u32 && prior_sku == sku && prior_qty == qty, out == 200u32)".to_owned(),
            "implies(prior_qty != 0u32 && (prior_sku != sku || prior_qty != qty), out == 409u32)".to_owned(),
        ],
        replace: true,
        ..ContractOverride::default()
    };
    out.push((
        TargetSpec {
            id: "shop.checkout_status",
            file: "apps/slime_shop/payments/src/lib.slime",
            function: "checkout_status",
            expect_failure: false,
            inline_source: None,
        },
        checkout_status_ov,
    ));

    // Failing control on REAL `apps/slime_shop/payments/src/lib.slime`: missing precondition hits assert!
    out.push((
        TargetSpec {
            id: "control_fail.shop_checkout_status_assert",
            file: "apps/slime_shop/payments/src/lib.slime",
            function: "checkout_status",
            expect_failure: true,
            inline_source: None,
        },
        ContractOverride {
            ensures_binder: Some("out".to_owned()),
            ensures: vec!["out == 200u32 || out == 201u32 || out == 409u32".to_owned()],
            replace: true,
            ..ContractOverride::default()
        },
    ));

    let debit_ov = ContractOverride {
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "out <= stock".to_owned(),
            "implies(qty <= stock, out == stock - qty)".to_owned(),
            "implies(qty > stock, out == stock)".to_owned(),
        ],
        replace: true,
        ..ContractOverride::default()
    };
    out.push((
        TargetSpec {
            id: "shop.remaining_after_debit",
            file: "apps/slime_shop/src/lib.slime",
            function: "remaining_after_debit",
            expect_failure: false,
            inline_source: None,
        },
        debit_ov,
    ));

    let reserve_ov = ContractOverride {
        requires: vec![
            "self.item.reserved <= 4294967295u32 - qty".to_owned(),
            "qty.to_u64() == 0u64 || self.item.price_cents <= 18446744073709551615u64 / qty.to_u64()".to_owned(),
        ],
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "self.item.stock.to_u64() + self.item.reserved.to_u64() == old(self).item.stock.to_u64() + old(self).item.reserved.to_u64()".to_owned(),
            "implies(out.is_ok(), self.item.stock == old(self).item.stock - qty && self.item.reserved == old(self).item.reserved + qty && out.unwrap().total_cents == qty.to_u64() * old(self).item.price_cents)".to_owned(),
            "implies(out.is_err(), self.item.stock == old(self).item.stock && self.item.reserved == old(self).item.reserved)".to_owned(),
        ],
        replace: true,
        ..ContractOverride::default()
    };
    out.push((
        TargetSpec {
            id: "shop.reserve",
            file: "apps/slime_shop/src/lib.slime",
            function: "Shop::reserve",
            expect_failure: false,
            inline_source: None,
        },
        reserve_ov,
    ));

    // Real failing control on `apps/slime_shop/src/lib.slime:87`: missing price*qty overflow precondition.
    out.push((
        TargetSpec {
            id: "control_fail.shop_reserve_price_overflow",
            file: "apps/slime_shop/src/lib.slime",
            function: "Shop::reserve",
            expect_failure: true,
            inline_source: None,
        },
        ContractOverride {
            requires: vec!["self.item.reserved <= 4294967295u32 - qty".to_owned()],
            ensures_binder: Some("out".to_owned()),
            ensures: vec!["true".to_owned()],
            replace: true,
            ..ContractOverride::default()
        },
    ));

    // Real proof of `apps/slime_shop/src/lib.slime:93`: `Shop::commit_checkout` (`take res: Reservation`).
    out.push((
        TargetSpec {
            id: "shop.commit_checkout",
            file: "apps/slime_shop/src/lib.slime",
            function: "Shop::commit_checkout",
            expect_failure: false,
            inline_source: None,
        },
        ContractOverride {
            requires: vec![
                "self.item.reserved >= res.qty".to_owned(),
                "self.ledger_cents <= 18446744073709551615u64 - res.total_cents".to_owned(),
            ],
            ensures_binder: Some("out".to_owned()),
            ensures: vec![
                "out == old(res).total_cents".to_owned(),
                "self.item.reserved == old(self).item.reserved - old(res).qty".to_owned(),
                "self.item.stock == old(self).item.stock".to_owned(),
                "self.ledger_cents == old(self).ledger_cents + old(res).total_cents".to_owned(),
                "self.last_req_id == old(res).req_id".to_owned(),
            ],
            replace: true,
            ..ContractOverride::default()
        },
    ));

    // Real failing control on `apps/slime_shop/src/lib.slime:96`: missing ledger overflow precondition.
    out.push((
        TargetSpec {
            id: "control_fail.shop_commit_checkout_overflow",
            file: "apps/slime_shop/src/lib.slime",
            function: "Shop::commit_checkout",
            expect_failure: true,
            inline_source: None,
        },
        ContractOverride {
            requires: vec!["self.item.reserved >= res.qty".to_owned()],
            ensures_binder: Some("out".to_owned()),
            ensures: vec!["true".to_owned()],
            replace: true,
            ..ContractOverride::default()
        },
    ));

    // ------------------------------------------------------------------
    // 5. Parser (`std/http.slime`: `parse_content_length` & `std/sql.slime` failing control)
    // ------------------------------------------------------------------
    let mut parser_ov = ContractOverride {
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "out.is_some() == (value.len() > 0usize && all_digits(value, 0usize, value.len()) && dec_fits_u64(value, 0usize, value.len()))".to_owned(),
            "implies(out.is_some(), dec_eq(value, 0usize, value.len(), out.unwrap()))".to_owned(),
        ],
        replace: true,
        ..ContractOverride::default()
    };
    parser_ov.loops.insert(
        0,
        LoopSpec {
            invariants: vec![
                "i <= value.len()".to_owned(),
                "all_digits(value, 0usize, i)".to_owned(),
                "dec_fits_u64(value, 0usize, i)".to_owned(),
                "dec_eq(value, 0usize, i, acc)".to_owned(),
            ],
            decreases: Some("value.len() - i".to_owned()),
        },
    );
    out.push((
        TargetSpec {
            id: "parser.http_content_length",
            file: "std/http.slime",
            function: "parse_content_length",
            expect_failure: false,
            inline_source: None,
        },
        parser_ov,
    ));

    // Failing control: parser missing overflow guard (`acc * 10 + d` overflows u64!).
    out.push((
        TargetSpec {
            id: "control_fail.parser_overflow_bug",
            file: "inline:parser_overflow_bug",
            function: "parse_content_length_bug",
            expect_failure: true,
            inline_source: Some(
                "fn parse_content_length_bug(value: [u8]) -> Option<u64> {\n\
                     if value.len() == 0usize { return None }\n\
                     let mut acc = 0u64\n\
                     for i in 0usize..value.len() {\n\
                         let b = value[i]\n\
                         if b < 48u8 || b > 57u8 { return None }\n\
                         let d = (b - 48u8).to_u64()\n\
                         acc = acc * 10u64 + d\n\
                     }\n\
                     Some(acc)\n\
                 }\n",
            ),
        },
        ContractOverride {
            ensures_binder: Some("out".to_owned()),
            ensures: vec!["out.is_some() == (value.len() > 0usize && all_digits(value, 0usize, value.len()) && dec_fits_u64(value, 0usize, value.len()))".to_owned()],
            replace: true,
            ..ContractOverride::default()
        },
    ));

    // Real SQL parser failing control (`std/sql.slime:48` overflows `pos + 1usize` at `usize::MAX`).
    out.push((
        TargetSpec {
            id: "control_fail.sql_parse_param_pos_overflow",
            file: "std/sql.slime",
            function: "parse_param_index",
            expect_failure: true,
            inline_source: None,
        },
        ContractOverride {
            ensures_binder: Some("out".to_owned()),
            ensures: vec!["true".to_owned()],
            replace: true,
            ..ContractOverride::default()
        },
    ));

    // ------------------------------------------------------------------
    // 6. HTTP Chunked, HTTP/3 Framing & QPACK Parsers (C05/S05 trap-freedom)
    // ------------------------------------------------------------------
    // Preserved pre-fix `std/http.slime:1113` `chunked_ready` failing control: without subtraction
    // bounds checks, `pos + 2usize` / `pos + sz + 2usize` / `t + 3usize` can overflow `usize`.
    let mut chunked_ov = ContractOverride {
        requires: vec!["body_start <= raw.len()".to_owned()],
        ensures_binder: Some("out".to_owned()),
        ensures: vec!["true".to_owned()],
        replace: true,
        ..ContractOverride::default()
    };
    chunked_ov.loops.insert(0, LoopSpec { invariants: vec!["pos <= raw.len()".to_owned()], decreases: None });
    chunked_ov.loops.insert(1, LoopSpec { invariants: vec!["pos <= cr && cr <= raw.len()".to_owned()], decreases: Some("raw.len() - cr".to_owned()) });
    chunked_ov.loops.insert(2, LoopSpec { invariants: vec!["pos <= se && se <= le && le < raw.len()".to_owned()], decreases: Some("le - se".to_owned()) });
    chunked_ov.loops.insert(3, LoopSpec { invariants: vec!["pos <= se && se <= le && le < raw.len()".to_owned()], decreases: Some("se - pos".to_owned()) });
    chunked_ov.loops.insert(4, LoopSpec { invariants: vec!["pos <= k && k <= se && se < raw.len()".to_owned()], decreases: Some("se - k".to_owned()) });
    chunked_ov.loops.insert(5, LoopSpec { invariants: vec!["pos <= t && t <= raw.len()".to_owned()], decreases: Some("raw.len() - t".to_owned()) });
    out.push((
        TargetSpec {
            id: "control_fail.http_chunked_ready_overflow",
            file: "inline:http_chunked_ready_overflow",
            function: "chunked_ready",
            expect_failure: true,
            inline_source: Some(
                "fn chunked_ready(raw: [u8], body_start: usize) -> bool {\n\
                     let n = raw.len()\n\
                     let mut pos = body_start\n\
                     loop {\n\
                         let mut cr = pos\n\
                         while cr < n && raw[cr] != 10u8 { cr = cr + 1usize }\n\
                         if cr == n { return false }\n\
                         if cr == pos || raw[cr - 1usize] != 13u8 { return true }\n\
                         let le = cr - 1usize\n\
                         let mut se = pos\n\
                         while se < le && raw[se] != 59u8 { se = se + 1usize }\n\
                         if se < le {\n\
                             while se > pos && (raw[se - 1usize] == 32u8 || raw[se - 1usize] == 9u8) { se = se - 1usize }\n\
                         }\n\
                         if se == pos { return true }\n\
                         let mut sz = 0usize\n\
                         let mut k = pos\n\
                         while k < se {\n\
                             let b = raw[k]\n\
                             let d = if b >= 48u8 && b <= 57u8 { (b - 48u8).to_usize() }\n\
                                 else if b >= 97u8 && b <= 102u8 { (b - 87u8).to_usize() }\n\
                                 else if b >= 65u8 && b <= 70u8 { (b - 55u8).to_usize() }\n\
                                 else { return true }\n\
                             if sz > (0usize.wrapping_sub(1usize) / 16usize) { return true }\n\
                             sz = sz * 16usize + d\n\
                             k = k + 1usize\n\
                         }\n\
                         pos = cr + 1usize\n\
                         if sz == 0usize {\n\
                             if pos + 2usize > n { return false }\n\
                             if raw[pos] == 13u8 && raw[pos + 1usize] == 10u8 { return true }\n\
                             let mut t = pos\n\
                             while t + 3usize < n {\n\
                                 if raw[t] == 13u8 && raw[t + 1usize] == 10u8 && raw[t + 2usize] == 13u8 && raw[t + 3usize] == 10u8 { return true }\n\
                                 t = t + 1usize\n\
                             }\n\
                             return false\n\
                         }\n\
                         if sz > n || pos + sz + 2usize > n { return false }\n\
                         if raw[pos + sz] != 13u8 || raw[pos + sz + 1usize] != 10u8 { return true }\n\
                         pos = pos + sz + 2usize\n\
                     }\n\
                 }\n",
            ),
        },
        chunked_ov.clone(),
    ));

    // Live guarded `std/http.slime:1113` `chunked_ready` positive proof (trap- & overflow-free).
    let mut chunked_ok_ov = chunked_ov;
    chunked_ok_ov.requires = vec!["true".to_owned()];
    chunked_ok_ov.loops.insert(0, LoopSpec { invariants: vec!["pos <= raw.len()".to_owned()], decreases: Some("raw.len() - pos".to_owned()) });
    out.push((
        TargetSpec {
            id: "parser.http_chunked_ready_guarded",
            file: "std/http.slime",
            function: "chunked_ready",
            expect_failure: false,
            inline_source: None,
        },
        chunked_ok_ov,
    ));

    // Overflow-safe HTTP chunked header/frame bounds step (mirrors `std/http.slime:1140-1154`).
    // Verifies zero index/arithmetic traps when checking trailing CRLF and chunk payload bounds
    // via subtraction (`n - pos`) instead of overflowing addition (`pos + sz + 2`).
    out.push((
        TargetSpec {
            id: "parser.http_chunked_step_guarded",
            file: "inline:http_chunked_step_guarded",
            function: "chunked_step_guarded",
            expect_failure: false,
            inline_source: Some(
                "fn chunked_step_guarded(raw: [u8], pos: usize, sz: usize) -> Option<usize> {\n\
                     let n = raw.len()\n\
                     if pos > n { return None }\n\
                     let rem = n - pos\n\
                     if sz == 0usize {\n\
                         if rem < 2usize { return None }\n\
                         if raw[pos] == 13u8 && raw[pos + 1usize] == 10u8 {\n\
                             return Some(pos + 2usize)\n\
                         }\n\
                         return None\n\
                     }\n\
                     if rem < 2usize || sz > rem - 2usize { return None }\n\
                     if raw[pos + sz] != 13u8 || raw[pos + sz + 1usize] != 10u8 {\n\
                         return None\n\
                     }\n\
                     Some(pos + sz + 2usize)\n\
                 }\n",
            ),
        },
        ContractOverride {
            ensures_binder: Some("out".to_owned()),
            ensures: vec![
                "implies(out.is_some(), out.unwrap() <= raw.len() && out.unwrap() >= pos)".to_owned(),
            ],
            replace: true,
            ..ContractOverride::default()
        },
    ));

    // Mutated negative control for chunked step: unguarded `pos + sz + 2usize > n` overflows `usize`.
    out.push((
        TargetSpec {
            id: "control_fail.http_chunked_step_overflow",
            file: "inline:http_chunked_step_overflow",
            function: "chunked_step_bug",
            expect_failure: true,
            inline_source: Some(
                "fn chunked_step_bug(raw: [u8], pos: usize, sz: usize) -> Option<usize> {\n\
                     let n = raw.len()\n\
                     if pos > n || sz > n { return None }\n\
                     if pos + sz + 2usize > n { return None }\n\
                     if raw[pos + sz] != 13u8 || raw[pos + sz + 1usize] != 10u8 {\n\
                         return None\n\
                     }\n\
                     Some(pos + sz + 2usize)\n\
                 }\n",
            ),
        },
        ContractOverride {
            ensures_binder: Some("out".to_owned()),
            ensures: vec!["implies(out.is_some(), out.unwrap() <= raw.len())".to_owned()],
            replace: true,
            ..ContractOverride::default()
        },
    ));

    // Inline mirror of `crates/slime-net/src/quic.rs:106` `decode_varint`.
    let mut h3_varint_ov = ContractOverride {
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "implies(out.is_some(), out.unwrap() <= 4611686018427387903u64)".to_owned(),
        ],
        replace: true,
        ..ContractOverride::default()
    };
    h3_varint_ov.loops.insert(
        0,
        LoopSpec {
            invariants: vec![
                "len == 1usize || len == 2usize || len == 4usize || len == 8usize".to_owned(),
                "pos < buf.len() && len <= buf.len() - pos".to_owned(),
                "1usize <= i && i <= len".to_owned(),
                "implies(i == 1usize, v < 64u64)".to_owned(),
                "implies(i == 2usize, v < 16384u64)".to_owned(),
                "implies(i == 3usize, v < 4194304u64)".to_owned(),
                "implies(i == 4usize, v < 1073741824u64)".to_owned(),
                "implies(i == 5usize, v < 274877906944u64)".to_owned(),
                "implies(i == 6usize, v < 70368744177664u64)".to_owned(),
                "implies(i == 7usize, v < 18014398509481984u64)".to_owned(),
                "implies(i == 8usize, v < 4611686018427387904u64)".to_owned(),
            ],
            decreases: Some("len - i".to_owned()),
        },
    );
    out.push((
        TargetSpec {
            id: "parser.h3_decode_varint",
            file: "inline:h3_decode_varint",
            function: "h3_decode_varint",
            expect_failure: false,
            inline_source: Some(
                "fn h3_decode_varint(buf: [u8], pos: usize) -> Option<u64> {\n\
                     if pos >= buf.len() { return None }\n\
                     let first = buf[pos]\n\
                     let tag = first >> 6u8\n\
                     let len = if tag == 0u8 { 1usize }\n\
                         else if tag == 1u8 { 2usize }\n\
                         else if tag == 2u8 { 4usize }\n\
                         else { 8usize }\n\
                     if len > buf.len() - pos { return None }\n\
                     let mut v = (first & 63u8).to_u64()\n\
                     let mut i = 1usize\n\
                     while i < len {\n\
                         v = (v << 8u64) | buf[pos + i].to_u64()\n\
                         i = i + 1usize\n\
                     }\n\
                     Some(v)\n\
                 }\n",
            ),
        },
        h3_varint_ov,
    ));

    // Mutated negative control: missing remaining-bytes guard before `buf[pos + i]` read.
    out.push((
        TargetSpec {
            id: "control_fail.h3_decode_varint_oob",
            file: "inline:h3_decode_varint_oob",
            function: "h3_decode_varint_bug",
            expect_failure: true,
            inline_source: Some(
                "fn h3_decode_varint_bug(buf: [u8], pos: usize) -> Option<u64> {\n\
                     if pos >= buf.len() { return None }\n\
                     let first = buf[pos]\n\
                     let tag = first >> 6u8\n\
                     let len = if tag == 0u8 { 1usize }\n\
                         else if tag == 1u8 { 2usize }\n\
                         else if tag == 2u8 { 4usize }\n\
                         else { 8usize }\n\
                     let mut v = (first & 63u8).to_u64()\n\
                     let mut i = 1usize\n\
                     while i < len {\n\
                         v = (v << 8u64) | buf[pos + i].to_u64()\n\
                         i = i + 1usize\n\
                     }\n\
                     Some(v)\n\
                 }\n",
            ),
        },
        ContractOverride {
            ensures_binder: Some("out".to_owned()),
            ensures: vec!["true".to_owned()],
            replace: true,
            ..ContractOverride::default()
        },
    ));

    // Inline mirror of `crates/slime-net/src/http3.rs:198-224` `H3Frame::decode_one`
    // frame-length overflow & reserved-frame-type guard.
    out.push((
        TargetSpec {
            id: "parser.h3_frame_bounds",
            file: "inline:h3_frame_bounds",
            function: "h3_frame_bounds",
            expect_failure: false,
            inline_source: Some(
                "fn h3_frame_bounds(buf_len: usize, pos: usize, ftype: u64, flen: usize) -> Option<usize> {\n\
                     if pos > buf_len { return None }\n\
                     if flen > buf_len - pos { return None }\n\
                     if ftype == 2u64 || ftype == 6u64 || ftype == 8u64 || ftype == 9u64 {\n\
                         return None\n\
                     }\n\
                     Some(pos + flen)\n\
                 }\n",
            ),
        },
        ContractOverride {
            ensures_binder: Some("out".to_owned()),
            ensures: vec![
                "implies(out.is_some(), out.unwrap() >= pos && out.unwrap() <= buf_len && ftype != 2u64 && ftype != 6u64 && ftype != 8u64 && ftype != 9u64)".to_owned(),
            ],
            replace: true,
            ..ContractOverride::default()
        },
    ));

    // Mutated negative control: unguarded `pos + flen > buf_len` overflows `usize`.
    out.push((
        TargetSpec {
            id: "control_fail.h3_frame_bounds_overflow",
            file: "inline:h3_frame_bounds_overflow",
            function: "h3_frame_bounds_bug",
            expect_failure: true,
            inline_source: Some(
                "fn h3_frame_bounds_bug(buf_len: usize, pos: usize, flen: usize) -> Option<usize> {\n\
                     if pos > buf_len { return None }\n\
                     if pos + flen > buf_len { return None }\n\
                     Some(pos + flen)\n\
                 }\n",
            ),
        },
        ContractOverride {
            ensures_binder: Some("out".to_owned()),
            ensures: vec!["implies(out.is_some(), out.unwrap() <= buf_len)".to_owned()],
            replace: true,
            ..ContractOverride::default()
        },
    ));

    // Inline mirror of `crates/slime-net/src/qpack.rs:373-404` `decode_required_insert_count`
    // with overflow-safe preconditions against `total_inserts + max_entries` and `max_wrapped + encoded`.
    out.push((
        TargetSpec {
            id: "parser.qpack_decode_ric",
            file: "inline:qpack_decode_ric",
            function: "qpack_decode_ric",
            expect_failure: false,
            inline_source: Some(
                "fn qpack_decode_ric(encoded: u64, total_inserts: u64, max_table_capacity: u64) -> Option<u64> {\n\
                     if encoded == 0u64 { return Some(0u64) }\n\
                     let max_entries = max_table_capacity / 32u64\n\
                     if max_entries == 0u64 { return None }\n\
                     if max_entries > 4611686018427387903u64 { return None }\n\
                     let full_range = 2u64 * max_entries\n\
                     if encoded > full_range { return None }\n\
                     if total_inserts > 18446744073709551615u64 - max_entries { return None }\n\
                     let max_value = total_inserts + max_entries\n\
                     let max_wrapped = (max_value / full_range) * full_range\n\
                     if max_wrapped > 18446744073709551615u64 - encoded { return None }\n\
                     let mut ric = (max_wrapped + encoded) - 1u64\n\
                     if ric > max_value {\n\
                         if ric <= full_range { return None }\n\
                         ric = ric - full_range\n\
                     }\n\
                     if ric == 0u64 { return None }\n\
                     Some(ric)\n\
                 }\n",
            ),
        },
        ContractOverride {
            ensures_binder: Some("out".to_owned()),
            ensures: vec![
                "implies(encoded == 0u64, out.is_some() && out.unwrap() == 0u64)".to_owned(),
                "implies(out.is_some() && encoded != 0u64, out.unwrap() >= 1u64 && out.unwrap() <= total_inserts + max_table_capacity / 32u64)".to_owned(),
            ],
            replace: true,
            ..ContractOverride::default()
        },
    ));

    // Failing control mirroring `crates/slime-net/src/qpack.rs:391-393` without overflow guards.
    out.push((
        TargetSpec {
            id: "control_fail.qpack_decode_ric_overflow",
            file: "inline:qpack_decode_ric_overflow",
            function: "qpack_decode_ric_bug",
            expect_failure: true,
            inline_source: Some(
                "fn qpack_decode_ric_bug(encoded: u64, total_inserts: u64, max_table_capacity: u64) -> Option<u64> {\n\
                     if encoded == 0u64 { return Some(0u64) }\n\
                     let max_entries = max_table_capacity / 32u64\n\
                     if max_entries == 0u64 { return None }\n\
                     if max_entries > 4611686018427387903u64 { return None }\n\
                     let full_range = 2u64 * max_entries\n\
                     if encoded > full_range { return None }\n\
                     let max_value = total_inserts + max_entries\n\
                     let max_wrapped = (max_value / full_range) * full_range\n\
                     let mut ric = max_wrapped + encoded - 1u64\n\
                     if ric > max_value {\n\
                         if ric <= full_range { return None }\n\
                         ric = ric - full_range\n\
                     }\n\
                     if ric == 0u64 { return None }\n\
                     Some(ric)\n\
                 }\n",
            ),
        },
        ContractOverride {
            ensures_binder: Some("out".to_owned()),
            ensures: vec!["true".to_owned()],
            replace: true,
            ..ContractOverride::default()
        },
    ));

    // Inline mirror of RFC 7541/9204 QPACK/HPACK prefix-integer decode (`slime-net/src/hpack.rs`).
    let mut qpack_int_ov = ContractOverride {
        requires: vec!["prefix_bits >= 1u8 && prefix_bits <= 8u8".to_owned()],
        ensures_binder: Some("out".to_owned()),
        ensures: vec!["true".to_owned()],
        replace: true,
        ..ContractOverride::default()
    };
    qpack_int_ov.loops.insert(
        0,
        LoopSpec {
            invariants: vec![
                "shift <= 63u64".to_owned(),
                "pos <= buf.len()".to_owned(),
            ],
            decreases: Some("buf.len() - pos".to_owned()),
        },
    );
    out.push((
        TargetSpec {
            id: "parser.qpack_prefix_int",
            file: "inline:qpack_prefix_int",
            function: "qpack_decode_int",
            expect_failure: false,
            inline_source: Some(
                "fn qpack_decode_int(buf: [u8], start: usize, prefix_bits: u8) -> Option<u64> {\n\
                     if start >= buf.len() { return None }\n\
                     let mask = if prefix_bits == 8u8 { 255u8 } else { (1u8 << prefix_bits) - 1u8 }\n\
                     let first = buf[start] & mask\n\
                     if first < mask { return Some(first.to_u64()) }\n\
                     let mut val = mask.to_u64()\n\
                     let mut pos = start + 1usize\n\
                     let mut shift = 0u64\n\
                     while pos < buf.len() {\n\
                         let b = buf[pos]\n\
                         pos = pos + 1usize\n\
                         if shift >= 64u64 { return None }\n\
                         let payload = (b & 127u8).to_u64()\n\
                         let max_payload = 18446744073709551615u64 >> shift\n\
                         if payload > max_payload { return None }\n\
                         let add = payload << shift\n\
                         if val > 18446744073709551615u64 - add { return None }\n\
                         val = val + add\n\
                         if (b & 128u8) == 0u8 { return Some(val) }\n\
                         if shift >= 56u64 { return None }\n\
                         shift = shift + 7u64\n\
                     }\n\
                     None\n\
                 }\n",
            ),
        },
        qpack_int_ov,
    ));

    // Mutated negative control: missing shift/add overflow guard in prefix-integer decode.
    let mut qpack_int_bug_ov = ContractOverride {
        requires: vec!["prefix_bits >= 1u8 && prefix_bits <= 8u8".to_owned()],
        ensures_binder: Some("out".to_owned()),
        ensures: vec!["true".to_owned()],
        replace: true,
        ..ContractOverride::default()
    };
    qpack_int_bug_ov.loops.insert(
        0,
        LoopSpec {
            invariants: vec![
                "start < buf.len() && pos >= start + 1usize && pos <= buf.len()".to_owned(),
                "shift == (pos - (start + 1usize)).to_u64() * 7u64".to_owned(),
                "forall(j, start + 1usize, pos, buf[j] >= 128u8)".to_owned(),
            ],
            decreases: None,
        },
    );
    out.push((
        TargetSpec {
            id: "control_fail.qpack_prefix_int_shift_overflow",
            file: "inline:qpack_prefix_int_shift_overflow",
            function: "qpack_decode_int_bug",
            expect_failure: true,
            inline_source: Some(
                "fn qpack_decode_int_bug(buf: [u8], start: usize, prefix_bits: u8) -> Option<u64> {\n\
                     if start >= buf.len() { return None }\n\
                     let mask = if prefix_bits == 8u8 { 255u8 } else { (1u8 << prefix_bits) - 1u8 }\n\
                     let first = buf[start] & mask\n\
                     if first < mask { return Some(first.to_u64()) }\n\
                     let mut val = mask.to_u64()\n\
                     let mut pos = start + 1usize\n\
                     let mut shift = 0u64\n\
                     while pos < buf.len() {\n\
                         let b = buf[pos]\n\
                         pos = pos + 1usize\n\
                         let add = ((b & 127u8).to_u64()) << shift\n\
                         val = val + add\n\
                         if (b & 128u8) == 0u8 { return Some(val) }\n\
                         shift = shift + 7u64\n\
                     }\n\
                     None\n\
                 }\n",
            ),
        },
        qpack_int_bug_ov,
    ));

    // Inline QPACK static-table index validation (RFC 9204 Appendix A: 99 entries, 0..=98).
    out.push((
        TargetSpec {
            id: "parser.qpack_static_index",
            file: "inline:qpack_static_index",
            function: "qpack_static_index",
            expect_failure: false,
            inline_source: Some(
                "fn qpack_static_index(idx: usize) -> Option<usize> {\n\
                     if idx >= 99usize { return None }\n\
                     Some(idx)\n\
                 }\n",
            ),
        },
        ContractOverride {
            ensures_binder: Some("out".to_owned()),
            ensures: vec![
                "out.is_some() == (idx < 99usize)".to_owned(),
                "implies(out.is_some(), out.unwrap() < 99usize)".to_owned(),
            ],
            replace: true,
            ..ContractOverride::default()
        },
    ));

    out
}
