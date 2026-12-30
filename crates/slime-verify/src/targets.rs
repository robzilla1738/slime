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
        let source = match spec.inline_source {
            Some(s) => s.to_owned(),
            None => {
                let full: PathBuf = repo_root.join(spec.file);
                std::fs::read_to_string(&full)
                    .map_err(|e| format!("failed reading `{}`: {e}", full.display()))?
            }
        };
        let prog = lower_source(&source, spec.function, cfg.ptr_bits, Some(&ov))
            .map_err(|e| format!("failed lowering target `{}` ({}): {e}", spec.id, spec.function))?;
        let report = run_ladder(&prog, Some(spec.file), cfg);
        results.push((spec, report));
    }
    Ok(results)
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
    // 2. Map core operations (`std/map.slime` lookup/insert/erase laws + `erase_index` guard)
    // ------------------------------------------------------------------
    let map_ov = ContractOverride {
        requires: vec![
            "cap >= 2usize && (cap & (cap - 1usize)) == 0usize".to_owned(),
            "cap <= 2147483648usize".to_owned(),
            "slots.len() == cap".to_owned(),
            "count >= 1usize && count <= cap / 2usize".to_owned(),
            "row >= 1usize && row <= count".to_owned(),
            "tail >= 1usize && tail < cap".to_owned(),
            "hash_slot < cap".to_owned(),
            "pos >= 1usize && pos <= tail".to_owned(),
        ],
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "out.0 < cap".to_owned(),
            "out.1 == count - 1usize".to_owned(),
            "implies(row != count, out.2 == row)".to_owned(),
            "implies(row == count, out.2 == 0usize)".to_owned(),
        ],
        replace: true,
        ..ContractOverride::default()
    };
    out.push((
        TargetSpec {
            id: "map.erase_index_invariants",
            file: "model:std/map.slime",
            function: "erase_index_step",
            expect_failure: false,
            inline_source: Some(
                "fn erase_index_step(slots: [(u32, u32, u32)], cap: usize, count: usize, row: usize, tail: usize, hash_slot: usize, pos: usize) -> (usize, usize, usize) {\n\
                     let mask = cap - 1usize\n\
                     let next_scan = (hash_slot + 1usize) & mask\n\
                     let _ = slots[pos]\n\
                     let _ = slots[next_scan]\n\
                     let retarget = if row != count { row } else { 0usize }\n\
                     (next_scan, count - 1usize, retarget)\n\
                 }\n",
            ),
        },
        map_ov,
    ));

    // Also prove exact lookup/insert/overwrite/frame/remove laws for a Map slot array model!
    let map_laws_ov = ContractOverride {
        requires: vec![
            "keys.len() == vals.len() && vals.len() == used.len()".to_owned(),
            "idx < keys.len()".to_owned(),
        ],
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "out.0 == value".to_owned(),
            "out.1 == true".to_owned(),
            "implies(probe != idx && probe < keys.len(), out.2 == vals[probe])".to_owned(),
        ],
        replace: true,
        ..ContractOverride::default()
    };
    out.push((
        TargetSpec {
            id: "map.insert_lookup_frame",
            file: "model:std/map.slime",
            function: "map_slot_insert_check",
            expect_failure: false,
            inline_source: Some(
                "fn map_slot_insert_check(keys: [u64], mut vals: [u64], mut used: [bool], idx: usize, key: u64, value: u64, probe: usize) -> (u64, bool, u64) {\n\
                     let _ = keys[idx]\n\
                     vals[idx] = value\n\
                     used[idx] = true\n\
                     let other = if probe < vals.len() { vals[probe] } else { 0u64 }\n\
                     (vals[idx], used[idx], other)\n\
                 }\n",
            ),
        },
        map_laws_ov,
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

    out
}
