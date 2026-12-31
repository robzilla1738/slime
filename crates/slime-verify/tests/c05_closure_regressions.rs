//! Focused closure regression tests for C05 (`std/map.slime` direct proof, `Shop::commit_checkout`,
//! `split_cents` `Vec.sum()` induction, runnable ghost assertions, and ring overflow boundary).

use std::path::Path;

use slime_verify::{
    eval::{render_slime_test, eval_call, EvalOutcome},
    lower_source, verify_function_source, ContractOverride, FailureKind, LadderConfig, LoopSpec,
    PointerBits, Value, Verdict,
};

#[test]
fn split_cents_proves_sum_preservation_and_catches_bug() {
    let good_src = "\
fn split_cents(total: u64, people: u64) -> Vec<u64>
    requires people > 0u64
    ensures |out| out.len() == people.to_usize() && out.sum() == total
{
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
    let mut ov = ContractOverride::default();
    ov.loops.insert(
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
    let cfg = LadderConfig::default();
    let rep = verify_function_source(good_src, "split_cents", None, Some(&ov), &cfg)
        .expect("lowers");
    assert!(
        rep.total_elapsed_ms <= 10_000,
        "split_cents exceeded 10s cap: {} ms",
        rep.total_elapsed_ms
    );
    assert_eq!(
        rep.verdict,
        Verdict::Proved {
            vacuous_precondition: false,
            termination_proved: true,
        },
        "expected full proof of split_cents, got {rep:?}"
    );

    // Negative control: dropping the remainder must be caught as Counterexample (never Proved).
    let bad_src = "\
fn split_cents_bug(total: u64, people: u64) -> Vec<u64>
    requires people > 0u64
    ensures |out| out.len() == people.to_usize() && out.sum() == total
{
    let base = total / people
    let mut out: Vec<u64> = Vec.new()
    for _ in 0u64..people {
        out.push(base)
    }
    out
}
";
    let bad_rep = verify_function_source(bad_src, "split_cents_bug", None, None, &LadderConfig::default())
        .expect("lowers");
    assert!(
        bad_rep.verdict.is_counterexample(),
        "split_cents_bug must fail, got {bad_rep:?}"
    );

    // Negative control: `.sum()` overflow must never falsely prove.
    let ovf_src = "\
fn sum_overflow_check(xs: [u64]) -> bool
    requires xs.len() == 2usize && xs[0usize] == 18446744073709551615u64 && xs[1usize] == 1u64
    ensures |out| xs.sum() == 0u64
{
    true
}
";
    let ovf_rep = verify_function_source(ovf_src, "sum_overflow_check", None, None, &LadderConfig::default())
        .expect("lowers");
    assert!(
        !ovf_rep.verdict.is_proved(),
        "overflowing `.sum()` must never prove, got {ovf_rep:?}"
    );
}

#[test]
fn postcondition_emitted_tests_contain_runnable_ghost_assertions_not_assert_false() {
    // 1. `forall` postcondition (like `binary_search_dup_bug`).
    let bs_src = "\
fn lower_bound_bug(items: [i64], key: i64) -> usize
    requires sorted(items)
    ensures |out| out <= items.len()
    ensures |out| forall(i, 0usize, out, items[i] < key)
    ensures |out| forall(i, out, items.len(), items[i] >= key)
{
    let mut lo = 0usize
    let mut hi = items.len()
    while lo < hi {
        let mid = lo + (hi - lo) / 2usize
        if items[mid] <= key { lo = mid + 1usize } else { hi = mid }
    }
    lo
}
";
    let rep = verify_function_source(bs_src, "lower_bound_bug", None, None, &LadderConfig::default())
        .expect("lowers");
    match rep.verdict {
        Verdict::Counterexample {
            kind,
            replay_confirmed,
            emitted_test,
            ..
        } => {
            assert_eq!(kind, FailureKind::PostconditionViolated);
            assert!(replay_confirmed);
            assert!(
                !emitted_test.contains("assert false"),
                "must emit runnable ghost assertions, not assert false:\n{emitted_test}"
            );
            assert!(emitted_test.contains("for i in "), "{emitted_test}");
            assert!(emitted_test.contains("assert __forall_"), "{emitted_test}");
        }
        other => panic!("expected Counterexample, got {other:?}"),
    }

    // 2. `old(...)` and `take` emission on `Shop::commit_checkout`.
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let shop_src = std::fs::read_to_string(repo_root.join("apps/slime_shop/src/lib.slime"))
        .expect("read shop");
    let ov = ContractOverride {
        requires: vec!["self.item.reserved >= res.qty".to_owned()],
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "out == old(res).total_cents".to_owned(),
            "self.item.reserved == old(self).item.reserved - old(res).qty".to_owned(),
            "self.ledger_cents == old(self).ledger_cents + old(res).total_cents".to_owned(),
        ],
        replace: true,
        ..ContractOverride::default()
    };
    let prog = lower_source(&shop_src, "Shop::commit_checkout", PointerBits::W64, Some(&ov))
        .expect("lowers");
    let witness = vec![
        (
            "self".to_owned(),
            Value::Struct {
                name: "Shop".to_owned(),
                fields: vec![
                    (
                        "item".to_owned(),
                        Value::Struct {
                            name: "Item".to_owned(),
                            fields: vec![
                                ("sku".to_owned(), Value::int(false, 32, 1, false).expect("v")),
                                ("stock".to_owned(), Value::int(false, 32, 5, false).expect("v")),
                                ("reserved".to_owned(), Value::int(false, 32, 2, false).expect("v")),
                                ("price_cents".to_owned(), Value::int(false, 64, 100, false).expect("v")),
                            ],
                        },
                    ),
                    ("last_req_id".to_owned(), Value::int(false, 64, 0, false).expect("v")),
                    ("ledger_cents".to_owned(), Value::int(false, 64, 10, false).expect("v")),
                ],
            },
        ),
        (
            "res".to_owned(),
            Value::Struct {
                name: "Reservation".to_owned(),
                fields: vec![
                    ("req_id".to_owned(), Value::int(false, 64, 9, false).expect("v")),
                    ("sku".to_owned(), Value::int(false, 32, 1, false).expect("v")),
                    ("qty".to_owned(), Value::int(false, 32, 2, false).expect("v")),
                    ("total_cents".to_owned(), Value::int(false, 64, 200, false).expect("v")),
                ],
            },
        ),
    ];
    let emitted = render_slime_test(
        &prog,
        &witness,
        FailureKind::PostconditionViolated,
        "mismatch",
        PointerBits::W64,
    );
    assert!(emitted.contains("take arg_res"), "{emitted}");
    assert!(emitted.contains("let __old_"), "{emitted}");
    assert!(!emitted.contains("assert false"), "{emitted}");

    // 3. `saturating_add` / `saturating_sub`, `SliceLit`, `ProbeDist0`, and `match` render
    // as runnable Slime assertions instead of falling back to `assert false`.
    let sat_src = "\
fn sat_bug(a: u64, b: u64) -> u64
    ensures |out| out == a.saturating_add(b) && out >= a.saturating_sub(b)
{
    a
}
";
    let sat_rep = verify_function_source(sat_src, "sat_bug", None, None, &LadderConfig::default())
        .expect("lowers");
    match sat_rep.verdict {
        Verdict::Counterexample { emitted_test, kind, .. } => {
            assert_eq!(kind, FailureKind::PostconditionViolated);
            assert!(emitted_test.contains(".saturating_add("), "{emitted_test}");
            assert!(emitted_test.contains(".saturating_sub("), "{emitted_test}");
            assert!(!emitted_test.contains("assert false"), "{emitted_test}");
        }
        other => panic!("expected PostconditionViolated Counterexample, got {other:?}"),
    }

    let match_src = "\
fn match_opt_bug(x: Option<u64>) -> u64
    ensures |out| match x { Some(v) => out == v, None => out == 1u64 }
{
    0u64
}
";
    let match_rep = verify_function_source(match_src, "match_opt_bug", None, None, &LadderConfig::default())
        .expect("lowers");
    match match_rep.verdict {
        Verdict::Counterexample { emitted_test, kind, .. } => {
            assert_eq!(kind, FailureKind::PostconditionViolated);
            assert!(emitted_test.contains("match arg_x {"), "{emitted_test}");
            assert!(!emitted_test.contains("assert false"), "{emitted_test}");
        }
        other => panic!("expected PostconditionViolated Counterexample, got {other:?}"),
    }

    let pd_src = "\
fn pd_bug(slots: [u32], pos: usize) -> usize
    requires slots.len() >= 2usize && pos < slots.len() && exists(k, 0usize, slots.len(), slots[k] == 0u32)
    ensures |out| out == probe_dist0(slots, pos, 0u32)
{
    0usize
}
";
    let pd_rep = verify_function_source(pd_src, "pd_bug", None, None, &LadderConfig::default())
        .expect("lowers");
    match pd_rep.verdict {
        Verdict::Counterexample { emitted_test, kind, .. } => {
            assert_eq!(kind, FailureKind::PostconditionViolated);
            assert!(emitted_test.contains("__pd_found"), "{emitted_test}");
            assert!(!emitted_test.contains("assert false"), "{emitted_test}");
        }
        other => panic!("expected PostconditionViolated Counterexample, got {other:?}"),
    }

    // Guarded `probe_dist0` inside `implies(...)` must scope `assert __pd_found` inside the
    // `if` guard rather than hoisting it unconditionally.
    let guarded_pd_src = "\
fn guarded_pd_bug(slots: [u32], pos: usize) -> usize
    requires slots.len() >= 2usize && pos < slots.len()
    ensures |out| implies(exists(k, 0usize, slots.len(), slots[k] == 0u32), out == probe_dist0(slots, pos, 0u32) + 1usize)
{
    0usize
}
";
    let gpd_rep =
        verify_function_source(guarded_pd_src, "guarded_pd_bug", None, None, &LadderConfig::default())
            .expect("lowers");
    match gpd_rep.verdict {
        Verdict::Counterexample { emitted_test, kind, .. } => {
            assert_eq!(kind, FailureKind::PostconditionViolated);
            let if_pos = emitted_test.find("if (__exists_").expect("guarded if for implies rhs");
            let found_pos = emitted_test.find("assert __pd_found").expect("pd assert inside guard");
            assert!(found_pos > if_pos, "assert __pd_found escaped implies guard:\n{emitted_test}");
        }
        other => panic!("expected PostconditionViolated Counterexample, got {other:?}"),
    }
}

#[test]
fn ring_overflow_boundary_explains_64bit_address_space_limit() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ring_src = std::fs::read_to_string(repo_root.join("std/ring.slime")).expect("read ring");

    // Safe boundary: cap <= u64::MAX / 2 => head + count <= 2*(2^63 - 1) - 1 < 2^64.
    let safe_ov = ContractOverride {
        type_subs: vec![("T".to_owned(), slime_verify::Ty::sint(64))],
        requires: vec![
            "r.slots.len() <= 9223372036854775807usize".to_owned(),
            "r.count <= r.slots.len()".to_owned(),
            "implies(r.slots.len() > 0usize, r.head < r.slots.len())".to_owned(),
        ],
        ensures_binder: Some("out".to_owned()),
        ensures: vec!["r.count <= r.slots.len()".to_owned()],
        replace: true,
        ..ContractOverride::default()
    };
    let safe = verify_function_source(&ring_src, "ring_try_push", Some("std/ring.slime"), Some(&safe_ov), &LadderConfig::default())
        .expect("lowers");
    assert_eq!(
        safe.verdict,
        Verdict::Proved {
            vacuous_precondition: false,
            termination_proved: true,
        }
    );

    // Exact overflow boundary: cap == 2^63 + 1 (cannot be allocated in 64-bit RAM: >= 64 EiB for i64).
    let exact_ov = ContractOverride {
        type_subs: vec![("T".to_owned(), slime_verify::Ty::sint(64))],
        requires: vec![
            "r.slots.len() == 9223372036854775809usize".to_owned(),
            "r.count <= r.slots.len()".to_owned(),
            "r.head < r.slots.len()".to_owned(),
        ],
        ensures_binder: Some("out".to_owned()),
        ensures: vec!["r.count <= r.slots.len()".to_owned()],
        replace: true,
        ..ContractOverride::default()
    };
    let ovf = verify_function_source(&ring_src, "ring_try_push", Some("std/ring.slime"), Some(&exact_ov), &LadderConfig::default())
        .expect("lowers");
    match ovf.verdict {
        Verdict::Counterexample {
            kind,
            replay_confirmed,
            emitted_test,
            ..
        } => {
            assert_eq!(kind, FailureKind::Overflow);
            assert!(!replay_confirmed, "64 EiB slice cannot be concretely replayed");
            assert!(emitted_test.contains("exceeds concrete RAM"), "{emitted_test}");
        }
        other => panic!("expected Overflow Counterexample, got {other:?}"),
    }
}

#[test]
fn probe_dist0_evaluator_and_mutated_erase_index_soundness() {
    // Verify concrete `probe_dist0` semantics match SMT spec.
    let src = "\
fn f(slots: [(u32, u32, u32)], pos: usize) -> usize
    requires slots.len() >= 2usize && pos < slots.len() && exists(k, 0usize, slots.len(), slots[k].0 == 0u32)
    ensures |out| out < slots.len() && slots[(pos + out) % slots.len()].0 == 0u32
{
    probe_dist0(slots, pos, 0u32)
}
";
    let prog = lower_source(src, "f", PointerBits::W64, None).expect("lowers");
    let mk = |a: i128| {
        Value::Tuple(vec![
            Value::int(false, 32, a, false).expect("v"),
            Value::int(false, 32, 0, false).expect("v"),
            Value::int(false, 32, 0, false).expect("v"),
        ])
    };
    let slots = Value::Slice(vec![mk(1), mk(2), mk(0), mk(3)]);
    assert_eq!(
        eval_call(&prog, &[slots, Value::int(false, 64, 3, true).expect("v")], 1000),
        EvalOutcome::Passed(Value::int(false, 64, 3, true).expect("v"))
    );

    // Adversarial check: mutated `erase_index` dropping `slots[hole].0 = 0u32` must NOT prove.
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let map_src = std::fs::read_to_string(repo_root.join("std/map.slime")).expect("read map");
    let broken = map_src.replace("slots[hole].0 = 0u32", "// BUG: dropped clear");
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
            "forall(i, 0usize, slots.len(), forall(j, 0usize, slots.len(), implies(i != j && slots[i].0 != 0u32, slots[i].0 != slots[j].0)))".to_owned(),
            "forall(r, 1usize, count.to_usize() + 1usize, exists(b, 0usize, slots.len(), slots[b].0 == r.to_u32()))".to_owned(),
            "forall(i, 1usize, slots[0usize].1.to_usize() + 1usize, slots[i].1 <= count)".to_owned(),
            "forall(r, 0usize, count.to_usize(), slots[r].2 >= 1u32 && slots[r].2 <= slots[0usize].1 && slots[slots[r].2.to_usize()].1 == r.to_u32() + 1u32)".to_owned(),
            "forall(i, 1usize, slots[0usize].1.to_usize() + 1usize, implies(slots[i].1 != 0u32, slots[slots[i].1.to_usize() - 1usize].2 == i.to_u32()))".to_owned(),
        ],
        ensures_binder: Some("out".to_owned()),
        ensures: vec![
            "forall(i, 0usize, slots.len(), forall(j, 0usize, slots.len(), implies(i != j && slots[i].0 != 0u32, slots[i].0 != slots[j].0)))".to_owned(),
        ],
        replace: true,
        ..ContractOverride::default()
    };
    ov.loops.insert(
        0,
        LoopSpec {
            invariants: vec![
                "hole < cap && scan < cap && slots.len() == cap".to_owned(),
                "row == old(slots)[slot.to_usize()].0".to_owned(),
                "slots[hole].0 >= 1u32 && slots[hole].0 <= count".to_owned(),
                "exists(e, 0usize, cap, slots[e].0 == 0u32)".to_owned(),
                "probe_dist0(slots, scan, 0u32) <= probe_dist0(slots, (hole + 1usize) & mask, 0u32)".to_owned(),
                "probe_dist0(slots, (hole + 1usize) & mask, 0u32) < probe_dist0(slots, hole, 0u32)".to_owned(),
                "forall(b, 0usize, cap, slots[b].0 <= count)".to_owned(),
                "forall(b, 0usize, cap, implies(b != hole, slots[b].0 != row))".to_owned(),
                "forall(i, 0usize, cap, forall(j, 0usize, cap, implies(i != j && i != hole && j != hole && slots[i].0 != 0u32, slots[i].0 != slots[j].0)))".to_owned(),
                "forall(r, 1usize, count.to_usize() + 1usize, implies(r.to_u32() != row, exists(b, 0usize, cap, b != hole && slots[b].0 == r.to_u32())))".to_owned(),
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
            invariants: vec!["bucket < cap".to_owned()],
            decreases: Some("probe_dist0(slots, bucket, count)".to_owned()),
        },
    );
    ov.loops.insert(
        3,
        LoopSpec {
            invariants: vec!["1usize <= i && i <= tail.to_usize() + 1usize && next.to_usize() < i".to_owned()],
            decreases: None,
        },
    );
    let rep = verify_function_source(&broken, "erase_index", Some("std/map.slime"), Some(&ov), &LadderConfig::default())
        .expect("lowers");
    assert!(
        !rep.verdict.is_proved(),
        "mutated erase_index missing slots[hole].0 = 0 must NOT prove, got {rep:?}"
    );
}

#[test]
fn round1_review_regressions_divmod_soundness_and_wrapping_ghost_emit() {
    // 1. P0 regression: negative `a - b` in paired `div`/`mod` bindings must NEVER turn
    // a satisfiable function with a false postcondition into `Proved` (vacuous or not).
    let p0_src = "\
fn unsound_split_p0(a: u64, b: u64, total: u64, people: u64) -> Vec<u64>
    requires a < b && people > 0u64
    ensures |out| out.len() == 999999usize
{
    let d = a - b
    let q = total / d
    let r = total % d
    let mut out: Vec<u64> = Vec.new()
    out.push(q + r)
    out
}
";
    let cfg = LadderConfig::default();
    let p0_rep = verify_function_source(p0_src, "unsound_split_p0", None, None, &cfg)
        .expect("lowers");
    assert!(
        !p0_rep.verdict.is_proved(),
        "unsound_split_p0 must NEVER prove, got {p0_rep:?}"
    );

    // Signed negative divisor & negative dividend variants (exact Euclidean `0 <= r < b` is false).
    let signed_src = "\
fn signed_divmod_neg(a: i64, b: i64) -> i64
    requires a == -5i64 && b == -2i64
    ensures |out| out == 999i64
{
    let q = a / b
    let r = a % b
    q + r
}
";
    let signed_rep = verify_function_source(signed_src, "signed_divmod_neg", None, None, &cfg)
        .expect("lowers");
    assert!(
        !signed_rep.verdict.is_proved(),
        "signed_divmod_neg must NEVER prove, got {signed_rep:?}"
    );

    // 2. P2 regression: wrapping ops in `PostconditionViolated` ghost assertions must emit
    // `.wrapping_add/sub/mul(...)` instead of trapping `+`/`-`/`*`.
    let wrap_src = "\
fn wrap_bug(a: u64) -> u64
    ensures |out| out == a.wrapping_add(1u64) && out == a.wrapping_sub(0u64) && out == a.wrapping_mul(1u64)
{
    a
}
";
    let wrap_rep = verify_function_source(wrap_src, "wrap_bug", None, None, &cfg)
        .expect("lowers");
    match wrap_rep.verdict {
        Verdict::Counterexample {
            kind,
            replay_confirmed,
            emitted_test,
            ..
        } => {
            assert_eq!(kind, FailureKind::PostconditionViolated);
            assert!(replay_confirmed);
            assert!(emitted_test.contains(".wrapping_add("), "{emitted_test}");
            assert!(emitted_test.contains(".wrapping_sub("), "{emitted_test}");
            assert!(emitted_test.contains(".wrapping_mul("), "{emitted_test}");
            assert!(!emitted_test.contains(") + (1u64)"), "{emitted_test}");
        }
        other => panic!("expected PostconditionViolated Counterexample, got {other:?}"),
    }
}
