//! Independent adversarial soundness & honesty review tests for C05 Closure PR #167.

use std::path::Path;

use slime_verify::{
    eval::{eval_call, render_slime_test, EvalOutcome},
    lower_source,
    smt::{verify_with_smt, SmtConfig, SmtOutcome},
    targets::run_target_by_id,
    verify_function_source, ContractOverride, FailureKind, LadderConfig, LoopSpec, PointerBits,
    Value, Verdict,
};

fn repo_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn map_full_override() -> ContractOverride {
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
    let mut ov = ContractOverride {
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
    ov.loops.insert(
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
    ov.loops.insert(
        1,
        LoopSpec {
            invariants: vec![
                "tail <= old(slots)[0usize].1 && tail.to_usize() < cap".to_owned(),
                "forall(r, 0usize, count.to_usize(), implies(r.to_u32() + 1u32 != row, slots[r].2 >= 1u32 && slots[r].2 <= tail && slots[slots[r].2.to_usize()].1 == r.to_u32() + 1u32))".to_owned(),
            ],
            decreases: Some("tail".to_owned()),
        },
    );
    ov.loops.insert(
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
    ov.loops.insert(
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
    ov
}

// ============================================================================
// 1. P0 ATTACK: smt_int.rs Euclidean div/mod cleanup with negative divisor
//    (`let d = a - b` when `a < b` -> `(< rn d)` contradicts `(>= rn 0)`!)
// ============================================================================
#[test]
fn attack_smt_int_euclidean_divmod_negative_divisor_unsoundness() {
    // Variant A: dead branch containing `0u64 - 1u64` div/mod + valid `split_cents` loop
    // (forces `main_cap = 800ms` timeout -> `verify_vcs_individually` -> contradictory `qf_axioms_clean`!).
    let dead_src = "\
fn unsound_dead_divmod(x: u64, people: u64) -> Vec<u64>
    requires people > 0u64
    ensures |out| out.len() == 999999usize
{
    if false {
        let d = 0u64 - 1u64
        let q = x / d
        let r = x % d
        let _ = q + r
    }
    let mut out: Vec<u64> = Vec.new()
    let base = x / people
    let rem = x % people
    for i in 0u64..people {
        let extra = if i < rem { 1u64 } else { 0u64 }
        out.push(base + extra)
    }
    out
}
";
    let mut ov_d = ContractOverride::default();
    ov_d.loops.insert(
        0,
        LoopSpec {
            invariants: vec![
                "i <= people".to_owned(),
                "out.len() == i.to_usize()".to_owned(),
                "implies(i <= rem, out.sum() == i * base + i)".to_owned(),
                "implies(i > rem, out.sum() == i * base + rem)".to_owned(),
            ],
            decreases: Some("people - i".to_owned()),
        },
    );
    let prog_dead = lower_source(dead_src, "unsound_dead_divmod", PointerBits::W64, Some(&ov_d))
        .expect("lowers dead_src");
    let cfg = SmtConfig {
        timeout_ms: 20_000,
        ..Default::default()
    };
    let out_dead = verify_with_smt(&prog_dead, &cfg);
    eprintln!("ATTACK dead_divmod outcome = {out_dead:?}");
    assert!(
        !matches!(out_dead, SmtOutcome::Proved { .. }),
        "FALSE PROVED via dead negative Euclidean div/mod axiom! outcome={out_dead:?}"
    );

    // Variant B: live unsigned underflow `let d = a - b` with `requires a < b && people > 0u64`
    // and valid `split_cents` loop invariants (triggers `verify_vcs_individually`).
    let split_p0_src = "\
fn unsound_split_p0(a: u64, b: u64, total: u64, people: u64) -> Vec<u64>
    requires a < b && people > 0u64
    ensures |out| out.len() == 999999usize
{
    let d = a - b
    let q = total / d
    let r = total % d
    let _ = q + r
    let base = total / people
    let rem = total % people
    let mut out: Vec<u64> = Vec.new()
    for i in 0u64..people {
        let extra = if i < rem { 1u64 } else { 0u64 }
        out.push(base + extra)
    }
    out
}
";
    let prog_p = lower_source(split_p0_src, "unsound_split_p0", PointerBits::W64, Some(&ov_d))
        .expect("lowers split_p0_src");
    let out_p = verify_with_smt(&prog_p, &cfg);
    eprintln!("ATTACK unsound_split_p0 outcome = {out_p:?}");
    assert!(
        !matches!(out_p, SmtOutcome::Proved { .. }),
        "FALSE PROVED via negative Euclidean div/mod axiom (split_p0)! outcome={out_p:?}"
    );
}

// ============================================================================
// 2. slice_sum, split_cents mutations, Cut substitution, truncate(saved)
// ============================================================================
#[test]
fn attack_split_cents_and_slice_sum_mutations() {
    let mut cfg = LadderConfig::default();
    cfg.smt.timeout_ms = 20_000;

    let inv_ov = |invs: &[&str], dec: &str| {
        let mut ov = ContractOverride::default();
        ov.loops.insert(
            0,
            LoopSpec {
                invariants: invs.iter().map(|s| (*s).to_owned()).collect(),
                decreases: Some(dec.to_owned()),
            },
        );
        ov
    };

    let good_invs = [
        "i <= people",
        "out.len() == i.to_usize()",
        "implies(i <= rem, out.sum() == i * base + i)",
        "implies(i > rem, out.sum() == i * base + rem)",
    ];

    let mutations = [
        (
            "extra_le_rem",
            "\
fn split_mut(total: u64, people: u64) -> Vec<u64>
    requires people > 0u64
    ensures |out| out.len() == people.to_usize() && out.sum() == total
{
    let base = total / people
    let rem = total % people
    let mut out: Vec<u64> = Vec.new()
    for i in 0u64..people {
        let extra = if i <= rem { 1u64 } else { 0u64 }
        out.push(base + extra)
    }
    out
}",
            inv_ov(&good_invs, "people - i"),
        ),
        (
            "lose_one_cent",
            "\
fn split_mut(total: u64, people: u64) -> Vec<u64>
    requires people > 0u64
    ensures |out| out.len() == people.to_usize() && out.sum() == total
{
    let base = total / people
    let rem = total % people
    let mut out: Vec<u64> = Vec.new()
    for i in 0u64..people {
        let extra = if i + 1u64 < rem { 1u64 } else { 0u64 }
        out.push(base + extra)
    }
    out
}",
            inv_ov(&good_invs, "people - i"),
        ),
        (
            "off_by_one_bound",
            "\
fn split_mut(total: u64, people: u64) -> Vec<u64>
    requires people > 0u64
    ensures |out| out.len() == people.to_usize() && out.sum() == total
{
    let base = total / people
    let rem = total % people
    let mut out: Vec<u64> = Vec.new()
    for i in 0u64..people - 1u64 {
        let extra = if i < rem { 1u64 } else { 0u64 }
        out.push(base + extra)
    }
    out
}",
            inv_ov(&good_invs, "people - i"),
        ),
        (
            "rounding_loss_with_inv",
            "\
fn split_mut(total: u64, people: u64) -> Vec<u64>
    requires people > 0u64
    ensures |out| out.len() == people.to_usize() && out.sum() == total
{
    let base = total / people
    let rem = total % people
    let mut out: Vec<u64> = Vec.new()
    for i in 0u64..people {
        let _ = rem
        out.push(base)
    }
    out
}",
            inv_ov(&good_invs, "people - i"),
        ),
        (
            "sum_overflow_u64_wrap",
            "\
fn split_mut(a: u64, b: u64) -> u64
    requires a == 18446744073709551615u64 && b == 2u64
    ensures |out| out == 1u64
{
    let mut v: Vec<u64> = Vec.new()
    v.push(a)
    v.push(b)
    v.sum()
}",
            ContractOverride::default(),
        ),
        (
            "sum_overflow_i64_signed",
            "\
fn split_mut(a: i64, b: i64) -> i64
    requires a == 9223372036854775807i64 && b == 1i64
    ensures |out| out == out
{
    let mut v: Vec<i64> = Vec.new()
    v.push(a)
    v.push(b)
    v.sum()
}",
            ContractOverride::default(),
        ),
        (
            "sum_underflow_i64_signed",
            "\
fn split_mut(a: i64, b: i64) -> i64
    requires a == -9223372036854775807i64 - 1i64 && b == -1i64
    ensures |out| out == out
{
    let mut v: Vec<i64> = Vec.new()
    v.push(a)
    v.push(b)
    v.sum()
}",
            ContractOverride::default(),
        ),
        (
            "sum_frame_violated",
            "\
fn split_mut(mut xs: [u64], idx: usize) -> u64
    requires xs.len() >= 2usize && idx < xs.len() && xs[idx] < 100u64 && xs.sum() < 1000u64
    ensures |out| out == old(xs).sum()
{
    xs[idx] = xs[idx] + 1u64
    xs.sum()
}",
            ContractOverride::default(),
        ),
        (
            "sum_negative_i64_split",
            "\
fn split_mut(total: i64, people: i64) -> Vec<i64>
    requires total < 0i64 && people > 0i64
    ensures |out| out.len() == people.to_usize() && out.sum() == total
{
    let base = total / people
    let mut out: Vec<i64> = Vec.new()
    for i in 0i64..people {
        let _ = i
        out.push(base)
    }
    out
}",
            ContractOverride::default(),
        ),
        (
            "cut_wrong_sibling_sum_eq",
            "\
fn split_mut(xs: [u64]) -> u64
    requires xs.len() == 2usize && xs[0usize] == 18446744073709551615u64 && xs[1usize] == 5u64
    ensures |out| xs.sum() == 4u64 && out == 4u64
{
    4u64
}",
            ContractOverride::default(),
        ),
        (
            "invariant_truncate_saved_exit_oob",
            "\
fn split_mut(xs: [u64], n: usize) -> u64
    requires n > 0usize && xs.len() == n && forall(k, 0usize, n, xs[k] > 0u64)
    ensures |out| out == 0u64
{
    let mut s = 0u64
    for i in 0usize..n {
        s = s
    }
    s
}",
            {
                let mut ov = ContractOverride::default();
                ov.loops.insert(
                    0,
                    LoopSpec {
                        invariants: vec!["i <= n && xs[i] > 0u64".to_owned()],
                        decreases: Some("n - i".to_owned()),
                    },
                );
                ov
            },
        ),
        (
            "invariant_truncate_saved_while_div0",
            "\
fn split_mut(n: u64) -> u64
    requires n > 0u64
    ensures |out| out == 0u64
{
    let mut d = n
    while d > 0u64 {
        d -= 1u64
    }
    0u64
}",
            {
                let mut ov = ContractOverride::default();
                ov.loops.insert(
                    0,
                    LoopSpec {
                        invariants: vec!["10u64 / d >= 0u64".to_owned()],
                        decreases: Some("d".to_owned()),
                    },
                );
                ov
            },
        ),
    ];

    for (label, src, ov) in mutations {
        let rep = verify_function_source(src, "split_mut", None, Some(&ov), &cfg)
            .unwrap_or_else(|e| panic!("{label} failed to lower: {e}"));
        eprintln!("split_sum mutation `{label}` => {:?}", rep.verdict);
        assert!(
            !rep.verdict.is_proved(),
            "MUTATION `{label}` FALSELY PROVED: {rep:?}"
        );
    }

    // Cut substitution direct SMT test: mismatch between sibling hyp and overflow VC
    let cut_src = "\
fn cut_attack(total: u64, people: u64, flag: bool) -> Vec<u64>
    requires people > 0u64
    ensures |out| implies(flag, out.sum() == total)
    ensures |out| out.sum() <= total
{
    let base = total / people
    let rem = total % people
    let mut out: Vec<u64> = Vec.new()
    for i in 0u64..people {
        let extra = if flag && i < rem { 1u64 } else { 0u64 }
        out.push(base + extra)
    }
    out
}";
    let cut_rep = verify_function_source(cut_src, "cut_attack", None, None, &cfg).expect("lowers");
    eprintln!("cut_attack => {:?}", cut_rep.verdict);
    assert!(!cut_rep.verdict.is_proved());
}

// ============================================================================
// 3. Shop::commit_checkout mutations
// ============================================================================
#[test]
fn attack_shop_commit_checkout_mutations() {
    let shop_src = std::fs::read_to_string(repo_root().join("apps/slime_shop/src/lib.slime"))
        .expect("read shop");
    let cfg = LadderConfig::default();
    let full_ov = ContractOverride {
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
    };

    let cases: [(&str, &str, &str, ContractOverride); 8] = [
        ("wrong_reserved_delta", "self.item.reserved -= qty", "self.item.reserved -= qty + 1u32", full_ov.clone()),
        ("missing_reserved_debit", "self.item.reserved -= qty", "// dropped reserved debit", full_ov.clone()),
        ("wrong_ledger_delta", "self.ledger_cents += total_cents", "self.ledger_cents += total_cents + 1u64", full_ov.clone()),
        ("ledger_subtract_bug", "self.ledger_cents += total_cents", "self.ledger_cents -= total_cents", full_ov.clone()),
        ("double_stock_debit", "self.item.reserved -= qty", "self.item.reserved -= qty\n        self.item.stock -= qty", full_ov.clone()),
        ("wrong_req_id", "self.last_req_id = req_id", "self.last_req_id = req_id + 1u64", full_ov.clone()),
        (
            "off_by_one_ledger_pre",
            "self.item.reserved -= qty",
            "self.item.reserved -= qty // mut",
            ContractOverride {
                requires: vec![
                    "self.item.reserved >= res.qty".to_owned(),
                    "self.ledger_cents <= 18446744073709551615u64 - res.total_cents + 1u64".to_owned(),
                ],
                ..full_ov.clone()
            },
        ),
        (
            "missing_take_mode",
            "pub fn commit_checkout(mut self, take res: Reservation)",
            "pub fn commit_checkout(mut self, res: Reservation)",
            {
                // Keep exact postcondition with broken body (missing reserved debit) too
                ContractOverride {
                    ensures: vec![
                        "self.item.reserved == old(self).item.reserved".to_owned(),
                        "self.ledger_cents == old(self).ledger_cents + old(res).total_cents".to_owned(),
                    ],
                    ..full_ov.clone()
                }
            },
        ),
    ];

    for (label, from, to, ov) in cases {
        let mutated = shop_src.replacen(from, to, 1);
        assert_ne!(mutated, shop_src, "mutation `{label}` did not apply");
        let rep = verify_function_source(
            &mutated,
            "Shop::commit_checkout",
            Some("apps/slime_shop/src/lib.slime"),
            Some(&ov),
            &cfg,
        )
        .unwrap_or_else(|e| panic!("{label}: {e}"));
        eprintln!("shop mutation `{label}` => {:?}", rep.verdict);
        assert!(
            !rep.verdict.is_proved(),
            "shop mutation `{label}` FALSELY PROVED: {rep:?}"
        );
    }
}

// ============================================================================
// 4. map.erase_index full-invariant mutations + honest timeout check
// ============================================================================
#[test]
fn attack_map_erase_index_mutations_and_honest_timeout() {
    let map_src = std::fs::read_to_string(repo_root().join("std/map.slime")).expect("read map");
    let ov = map_full_override();
    let cfg = LadderConfig::default();

    // Unmodified map.erase_index must prove cleanly (non-vacuous, terminating) within default 9s cap.
    let (_, real_rep) = run_target_by_id(&repo_root(), "map.erase_index", &cfg).expect("runs");
    eprintln!("real map.erase_index => {:?} ({} ms)", real_rep.verdict, real_rep.total_elapsed_ms);
    assert!(
        matches!(
            real_rep.verdict,
            Verdict::Proved { vacuous_precondition: false, termination_proved: true }
        ),
        "unexpected map.erase_index verdict: {real_rep:?}"
    );

    // Contract-violating mutations: every one breaks bijection/order invariants or postconditions
    // in `map_full_override()` and must never prove.
    let mutations = [
        ("drop_hole_clear", "slots[hole].0 = 0u32", "// dropped"),
        ("drop_bucket_retarget", "slots[bucket].0 = row", "// dropped"),
        ("wrong_bucket_retarget", "slots[bucket].0 = row", "slots[bucket].0 = count"),
        ("drop_tail_store", "slots[0usize].1 = tail", "// dropped"),
        ("break_compact_next", "slots[next.to_usize()].1 = entry", "slots[i].1 = entry"),
        ("drop_shift_mask", "((hole + cap - home) & mask) < ((scan + cap - home) & mask)", "(hole + cap - home) < (scan + cap - home)"),
        ("shift_always_true", "((hole + cap - home) & mask) < ((scan + cap - home) & mask)", "true"),
        ("shift_always_false", "((hole + cap - home) & mask) < ((scan + cap - home) & mask)", "false"),
    ];
    for (label, from, to) in mutations {
        let mutated = map_src.replacen(from, to, 1);
        assert_ne!(mutated, map_src, "mutation `{label}` did not apply");
        let rep = verify_function_source(
            &mutated,
            "erase_index",
            Some("std/map.slime"),
            Some(&ov),
            &cfg,
        )
        .unwrap_or_else(|e| panic!("{label}: {e}"));
        eprintln!("map mutation `{label}` => {:?} ({} ms)", rep.verdict, rep.total_elapsed_ms);
        assert!(
            !rep.verdict.is_proved(),
            "map mutation `{label}` FALSELY PROVED: {rep:?}"
        );
    }

    // Changing `<` to `<=` on the shift predicate preserves every invariant in
    // `map_full_override()` because `probe_dist0` invariants force `hole != scan`,
    // making `<=` identical to `<`. Assert it never produces a bogus counterexample.
    let contract_preserving_mutations = [
        ("break_shift_lt_to_le", "((hole + cap - home) & mask) < ((scan + cap - home) & mask)", "((hole + cap - home) & mask) <= ((scan + cap - home) & mask)"),
    ];
    for (label, from, to) in contract_preserving_mutations {
        let mutated = map_src.replacen(from, to, 1);
        assert_ne!(mutated, map_src, "mutation `{label}` did not apply");
        let rep = verify_function_source(
            &mutated,
            "erase_index",
            Some("std/map.slime"),
            Some(&ov),
            &cfg,
        )
        .unwrap_or_else(|e| panic!("{label}: {e}"));
        eprintln!("map contract-preserving mutation `{label}` => {:?} ({} ms)", rep.verdict, rep.total_elapsed_ms);
        assert!(
            !rep.verdict.is_counterexample(),
            "contract-preserving mutation `{label}` falsely failed: {rep:?}"
        );
    }
}

// ============================================================================
// 5. parser.http_content_length mutations (real std/http.slime)
// ============================================================================
#[test]
fn attack_parser_http_content_length_mutations() {
    let http_src = std::fs::read_to_string(repo_root().join("std/http.slime")).expect("read http");
    let cfg = LadderConfig::default();

    let mut ov = ContractOverride {
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "implies(dec_fits_u64(value, 0usize, value.len()) && value.len() > 0usize, out.is_some() && dec_eq(value, 0usize, value.len(), out.unwrap()))".to_owned(),
            "implies(value.len() == 0usize || !dec_fits_u64(value, 0usize, value.len()), out.is_none())".to_owned(),
        ],
        replace: true,
        ..ContractOverride::default()
    };
    ov.loops.insert(
        0,
        LoopSpec {
            invariants: vec![
                "i <= value.len()".to_owned(),
                "all_digits(value, 0usize, i)".to_owned(),
                "dec_eq(value, 0usize, i, acc)".to_owned(),
            ],
            decreases: Some("value.len() - i".to_owned()),
        },
    );

    // Control: unmodified must prove!
    let (_, real_rep) = run_target_by_id(&repo_root(), "parser.http_content_length", &cfg).expect("runs");
    eprintln!("real parser.http_content_length => {:?} ({} ms)", real_rep.verdict, real_rep.total_elapsed_ms);
    assert_eq!(
        real_rep.verdict,
        Verdict::Proved {
            vacuous_precondition: false,
            termination_proved: true,
        }
    );

    let mutations = [
        ("gt_max_plus_one", "acc > (18446744073709551615u64 - d) / 10u64", "acc > (18446744073709551615u64 - d) / 10u64 + 1u64"),
        ("ge_max_off_by_one", "acc > (18446744073709551615u64 - d) / 10u64", "acc >= (18446744073709551615u64 - d) / 10u64"),
        ("missing_minus_d", "acc > (18446744073709551615u64 - d) / 10u64", "acc > 18446744073709551615u64 / 10u64"),
        ("allow_leading_plus", "if b < 48u8 || b > 57u8 {", "if (b < 48u8 || b > 57u8) && !(i == 0usize && b == 43u8) {"),
        ("allow_colon_58", "if b < 48u8 || b > 57u8 {", "if b < 48u8 || b > 58u8 {"),
        ("wrong_mul_11", "acc = acc * 10u64 + d", "acc = acc * 11u64 + d"),
        ("wrong_add_1", "acc = acc * 10u64 + d", "acc = acc * 10u64 + d + 1u64"),
    ];
    for (label, from, to) in mutations {
        let mutated = http_src.replacen(from, to, 1);
        assert_ne!(mutated, http_src, "mutation `{label}` did not apply");
        let rep = verify_function_source(
            &mutated,
            "parse_content_length",
            Some("std/http.slime"),
            Some(&ov),
            &cfg,
        )
        .unwrap_or_else(|e| panic!("{label}: {e}"));
        eprintln!("parser mutation `{label}` => {:?}", rep.verdict);
        assert!(
            !rep.verdict.is_proved(),
            "parser mutation `{label}` FALSELY PROVED: {rep:?}"
        );
    }
}

// ============================================================================
// 6. SoA tuple-slice, 1-/2-binder QF_AUFBV instantiation, pruning, probe_dist0
// ============================================================================
#[test]
fn attack_soa_qfi_pruning_and_probe_dist0() {
    let cfg = LadderConfig::default();

    // 6a. Tuple-slice field write `s[i].0 = v` followed by wrong claim about `s[i].1` or `s[i].0`.
    let soa_cases = [
        (
            "soa_write_f0_claim_f1_changed",
            "\
fn f(mut s: [(u32, u32, u32)], i: usize, v: u32) -> u32
    requires s.len() >= 2usize && i < s.len() && s[i].1 == 7u32
    ensures |out| out == 8u32
{
    s[i].0 = v
    s[i].1
}",
        ),
        (
            "soa_write_f0_claim_f0_preserved",
            "\
fn f(mut s: [(u32, u32, u32)], i: usize, v: u32) -> u32
    requires s.len() >= 2usize && i < s.len() && s[i].0 == 3u32 && v == 9u32
    ensures |out| out == 3u32
{
    s[i].0 = v
    s[i].0
}",
        ),
        (
            "soa_loop_modifies_f1_in_if",
            "\
fn f(mut s: [(u32, u32, u32)], n: usize, flag: bool) -> u32
    requires s.len() >= 4usize && n <= s.len() && s[0usize].1 == 5u32
    ensures |out| out == 5u32
{
    let mut i = 0usize
    while i < n {
        s[i].0 = 1u32
        if flag {
            s[i].1 = 99u32
        }
        i += 1usize
    }
    s[0usize].1
}",
        ),
        (
            "soa_loop_whole_tuple_overwrite",
            "\
fn f(mut s: [(u32, u32, u32)], n: usize) -> u32
    requires s.len() >= 4usize && n <= s.len() && s[0usize].1 == 5u32
    ensures |out| out == 5u32
{
    let mut i = 0usize
    while i < n {
        s[i].0 = 1u32
        s[i] = (2u32, 99u32, 3u32)
        i += 1usize
    }
    s[0usize].1
}",
        ),
        (
            "qfi_asymmetric_2binder_attack",
            "\
fn f(mut s: [(u32, u32, u32)], n: usize) -> usize
    requires n >= 2usize && s.len() == n && forall(i, 0usize, n, forall(j, i + 1usize, n, s[i].0 < s[j].0))
    ensures |out| forall(i, 0usize, n, forall(j, 0usize, n, implies(i != j, s[i].0 < s[j].0)))
{
    let mut k = 0usize
    while k < 0usize { k += 1usize }
    let mut m = 0usize
    while m < 0usize { m += 1usize }
    k + m
}",
        ),
        (
            "qfi_shadowed_2binder_param_inv0",
            "\
fn f(mut s: [(u32, u32, u32)], inv_0: bool, einv_0: bool) -> bool
    requires s.len() >= 2usize && inv_0 == false && einv_0 == false
    ensures |out| forall(i, 0usize, s.len(), forall(j, i + 1usize, s.len(), s[i].0 != s[j].0))
{
    let mut k = 0usize
    while k < 0usize {
        s[k].0 = 0u32
        k += 1usize
    }
    let mut m = 0usize
    while m < 0usize {
        s[m].1 = 0u32
        m += 1usize
    }
    inv_0 || einv_0
}",
        ),
        (
            "probe_dist0_without_target",
            "\
fn f(slots: [(u32, u32, u32)], pos: usize) -> usize
    requires slots.len() == 4usize && pos < 4usize && forall(i, 0usize, 4usize, slots[i].0 != 0u32)
    ensures |out| out < 4usize
{
    probe_dist0(slots, pos, 0u32)
}",
        ),
        (
            "probe_dist0_non_pow2",
            "\
fn f(slots: [(u32, u32, u32)], pos: usize) -> usize
    requires slots.len() == 3usize && pos < 3usize && exists(e, 0usize, 3usize, slots[e].0 == 0u32)
    ensures |out| slots[(pos + out) % 3usize].0 == 0u32
{
    probe_dist0(slots, pos, 0u32)
}",
        ),
    ];

    for (label, src) in soa_cases {
        let mut ov = ContractOverride::default();
        if label.contains("soa_loop") || label.contains("qfi_") {
            ov.loops.insert(0, LoopSpec { invariants: vec!["true".to_owned()], decreases: None });
            if label.contains("qfi_") {
                ov.loops.insert(1, LoopSpec { invariants: vec!["true".to_owned()], decreases: None });
            }
        }
        let rep = verify_function_source(src, "f", None, Some(&ov), &cfg)
            .unwrap_or_else(|e| panic!("{label}: {e}"));
        eprintln!("6x `{label}` => {:?}", rep.verdict);
        assert!(
            !rep.verdict.is_proved(),
            "ATTACK `{label}` FALSELY PROVED: {rep:?}"
        );
    }

    // 6b. Verify concrete probe_dist0 traps when target absent or pos OOB.
    let psrc = "\
fn f(slots: [(u32, u32, u32)], pos: usize) -> usize
    ensures |out| out < slots.len()
{
    probe_dist0(slots, pos, 0u32)
}";
    let prog = lower_source(psrc, "f", PointerBits::W64, None).expect("lowers");
    let mk = |a: i128| {
        Value::Tuple(vec![
            Value::int(false, 32, a, false).expect("v"),
            Value::int(false, 32, 0, false).expect("v"),
            Value::int(false, 32, 0, false).expect("v"),
        ])
    };
    let no_zero = Value::Slice(vec![mk(1), mk(2)]);
    assert!(matches!(
        eval_call(&prog, &[no_zero, Value::int(false, 64, 0, true).expect("v")], 100),
        EvalOutcome::Failed { .. }
    ));
}

// ============================================================================
// 7. Runnable ghost assertion emission checks (plus aliasing / old(slice))
// ============================================================================
#[test]
fn attack_emitted_ghost_assertions_dump_and_check() {
    let cfg = LadderConfig::default();
    let (_, bs_rep) = run_target_by_id(&repo_root(), "control_fail.binary_search_dup_bug", &cfg)
        .expect("runs");
    if let Verdict::Counterexample { emitted_test, kind, .. } = bs_rep.verdict {
        assert_eq!(kind, FailureKind::PostconditionViolated);
        assert!(!emitted_test.contains("assert false"), "{emitted_test}");
        assert!(!emitted_test.contains("assert true"), "{emitted_test}");
        eprintln!("EMITTED_BS:\n{emitted_test}");
    } else {
        panic!("expected Counterexample");
    }

    // Mutated Shop::commit_checkout with PostconditionViolated!
    let shop_src = std::fs::read_to_string(repo_root().join("apps/slime_shop/src/lib.slime"))
        .expect("read shop");
    let bad_shop = shop_src.replace(
        "self.ledger_cents += total_cents",
        "self.ledger_cents += total_cents + 1u64",
    );
    let shop_ov = ContractOverride {
        requires: vec![
            "self.item.reserved >= res.qty".to_owned(),
            "self.ledger_cents <= 18446744073709551600u64 - res.total_cents".to_owned(),
        ],
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "out == old(res).total_cents".to_owned(),
            "self.item.reserved == old(self).item.reserved - old(res).qty".to_owned(),
            "self.ledger_cents == old(self).ledger_cents + old(res).total_cents".to_owned(),
        ],
        replace: true,
        ..ContractOverride::default()
    };
    let shop_rep = verify_function_source(
        &bad_shop,
        "Shop::commit_checkout",
        Some("apps/slime_shop/src/lib.slime"),
        Some(&shop_ov),
        &cfg,
    )
    .expect("lowers");
    eprintln!("SHOP_POST_FAIL:\n{:?}", shop_rep.verdict);
    if let Verdict::Counterexample { emitted_test, kind, .. } = shop_rep.verdict {
        assert_eq!(kind, FailureKind::PostconditionViolated);
        assert!(!emitted_test.contains("assert false"), "{emitted_test}");
        assert!(!emitted_test.contains("assert true"), "{emitted_test}");
        assert!(emitted_test.contains("let __old_"), "{emitted_test}");
        assert!(emitted_test.contains("take arg_res"), "{emitted_test}");
    } else {
        panic!("expected PostconditionViolated, got {:?}", shop_rep.verdict);
    }

    // Mutated slice with old(s)[0usize] (check valid runnable Slime test!)
    let sl_src = "\
fn bump_first(mut s: [u64])
    requires s.len() >= 1usize && s[0usize] < 100u64
    ensures |out| s[0usize] == old(s)[0usize]
{
    s[0usize] = s[0usize] + 1u64
}";
    let sl_rep = verify_function_source(sl_src, "bump_first", None, None, &cfg).expect("lowers");
    if let Verdict::Counterexample { emitted_test, kind, .. } = sl_rep.verdict {
        assert_eq!(kind, FailureKind::PostconditionViolated);
        assert!(!emitted_test.contains("assert false"), "{emitted_test}");
        assert!(!emitted_test.contains("assert true"), "{emitted_test}");
        eprintln!("EMITTED_SLICE_OLD:\n{emitted_test}");
    } else {
        panic!("expected PostconditionViolated, got {:?}", sl_rep.verdict);
    }

    // Ring overflow honesty check
    let (_, ring_rep) =
        run_target_by_id(&repo_root(), "control_fail.ring_head_plus_count_overflow", &cfg)
            .expect("runs");
    match ring_rep.verdict {
        Verdict::Counterexample {
            kind,
            replay_confirmed,
            witness,
            emitted_test,
            ..
        } => {
            assert_eq!(kind, FailureKind::Overflow);
            assert!(!replay_confirmed);
            assert!(emitted_test.contains("exceeds concrete RAM"), "{emitted_test}");
            eprintln!("RING_WITNESS: {witness:?}");
        }
        other => panic!("expected Overflow Counterexample, got {other:?}"),
    }

    // Check render_slime_test directly for old(s) with unprojected slice, wrapping add, sum
    let sum_bug = "\
fn bad_sum(total: u64, people: u64) -> Vec<u64>
    requires people > 0u64
    ensures |out| out.len() == people.to_usize() && out.sum() == total
{
    let base = total / people
    let mut out: Vec<u64> = Vec.new()
    for _ in 0u64..people {
        out.push(base)
    }
    out
}";
    let sum_rep = verify_function_source(sum_bug, "bad_sum", None, None, &cfg).expect("lowers");
    if let Verdict::Counterexample { emitted_test, kind, .. } = sum_rep.verdict {
        assert_eq!(kind, FailureKind::PostconditionViolated);
        assert!(!emitted_test.contains("assert false"), "{emitted_test}");
        eprintln!("EMITTED_SUM_BUG:\n{emitted_test}");
    } else {
        panic!("expected Counterexample, got {:?}", sum_rep.verdict);
    }

    // Test wrapping_add rendering (no trap vs assert false)
    let wrap_src = "\
fn wrap_bug(a: u64) -> u64
    ensures |out| out == a.wrapping_add(1u64)
{
    a.wrapping_add(2u64)
}";
    let wrap_prog = lower_source(wrap_src, "wrap_bug", PointerBits::W64, None);
    if let Ok(p) = wrap_prog {
        let em = render_slime_test(
            &p,
            &[("a".to_owned(), Value::int(false, 64, u64::MAX as i128, false).expect("v"))],
            FailureKind::PostconditionViolated,
            "mismatch",
            PointerBits::W64,
        );
        eprintln!("EMITTED_WRAP:\n{em}");
    }
}
