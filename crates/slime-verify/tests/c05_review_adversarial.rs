//! Independent blind adversarial review tests for Slime v0.1.0 C05 (`slime-verify`).

use std::path::Path;

use slime_verify::eval::{eval_call, generate_examples, render_slime_test, EvalOutcome, Rng};
use slime_verify::ir::{lower_source, ContractOverride, LoopSpec};
use slime_verify::ladder::{run_ladder, verify_function_source, LadderConfig};
use slime_verify::types::{FailureKind, LadderStep, PointerBits, Value, Verdict};

fn test_z3_bin() -> Option<String> {
    if let Ok(p) = std::env::var("SLIME_Z3_BIN") {
        if !p.is_empty() && Path::new(&p).is_file() {
            return Some(p);
        }
    }
    None
}

/// DEFECT 1: `smt.rs:2086` (`eq_sym` for `SymVal::Enum`) compares ONLY tags, ignoring payloads!
/// End-to-end false `Verdict::Proved` on a provably FALSE postcondition when `requires`
/// skips rungs 1-3.
#[test]
fn blind_enum_equality_must_check_payloads() {
    let src = "\
enum Msg {
    Num(u64),
    Empty,
}
fn sneaky_enum(x: u64) -> Msg
    requires x == 9876543210u64
    ensures |out| out == .Num(42u64)
{
    .Num(x)
}
";
    let prog = lower_source(src, "sneaky_enum", PointerBits::W64, None).expect("lowers");
    // Concrete oracle: x = 9876543210 returns Msg.Num(9876543210) != Msg.Num(42)!
    let ev = eval_call(
        &prog,
        &[Value::int(false, 64, 9876543210, false).expect("int")],
        10_000,
    );
    assert!(
        matches!(ev, EvalOutcome::Failed(ref f) if f.kind == FailureKind::PostconditionViolated),
        "concrete oracle must fail postcondition, got {ev:?}"
    );

    if test_z3_bin().is_some() || std::process::Command::new("z3").arg("--version").output().is_ok() {
        let rep = run_ladder(&prog, None, &LadderConfig::default());
        assert!(
            !rep.verdict.is_proved(),
            "SOUNDNESS BUG: false enum postcondition was claimed PROVED! report={rep:?}\nsmt={}",
            rep.smt_query.as_deref().unwrap_or_default()
        );
    }
}

/// DEFECT 2: Multiple `ensures` clauses with different binders silently overwrite
/// `contract.ensures_binder`, so an earlier clause whose binder matches an input param
/// checks the INPUT param instead of the return value! Even `eval_call` passes!
#[test]
fn blind_multiple_ensures_binders_must_not_collide_with_params() {
    let src = "\
fn multi_binder_bug(a: u64) -> u64
    requires a == 5u64
    ensures |a| a == 5u64
    ensures |b| b == 99u64
{
    99u64
}
";
    let lowered = lower_source(src, "multi_binder_bug", PointerBits::W64, None);
    match lowered {
        Err(_) => {} // Rejecting mismatched binders cleanly would be acceptable.
        Ok(prog) => {
            // Return value is 99u64, so `ensures |a| a == 5u64` MUST FAIL!
            let ev = eval_call(&prog, &[Value::int(false, 64, 5, false).expect("int")], 10_000);
            assert!(
                matches!(ev, EvalOutcome::Failed(ref f) if f.kind == FailureKind::PostconditionViolated),
                "SOUNDNESS BUG: `ensures |a| a == 5u64` evaluated to {ev:?} on return value 99u64!"
            );
            if std::process::Command::new("z3").arg("--version").output().is_ok() {
                let rep = run_ladder(&prog, None, &LadderConfig::default());
                assert!(
                    !rep.verdict.is_proved(),
                    "SOUNDNESS BUG: multi_binder_bug claimed PROVED! report={rep:?}"
                );
            }
        }
    }
}

/// DEFECT 3: `ForRange` loop variable clobbers outer variable of the same name across ALL 3
/// engines (`eval.rs:247`, `smt.rs:855`, `smt_int.rs:664`).
#[test]
fn blind_for_loop_binder_must_not_clobber_outer_var() {
    let src = "\
fn for_shadow_bug() -> usize
    ensures |out| out == 42usize
{
    let i = 42usize
    for i in 0usize..3usize {
        let _ = i
    }
    i
}
";
    let mut ov = ContractOverride::default();
    ov.loops.insert(
        0,
        LoopSpec {
            invariants: vec!["i <= 3usize".to_owned()],
            decreases: None,
        },
    );
    let prog = lower_source(src, "for_shadow_bug", PointerBits::W64, Some(&ov)).expect("lowers");
    // In Slime, the loop `i` is scoped to the loop body; outer `i` stays 42usize!
    let ev = eval_call(&prog, &[], 10_000);
    assert!(
        matches!(ev, EvalOutcome::Passed(Value::Int { val: 42, .. })),
        "SOUNDNESS BUG: `eval_call` clobbered outer `i = 42usize` with loop var -> {ev:?}"
    );
}

/// DEFECT 3b: `If` branch `let` binding clobbers outer variable in `eval.rs:195`.
#[test]
fn blind_if_branch_let_must_not_clobber_outer_var() {
    let src = "\
fn if_shadow_bug(c: bool) -> u64
    requires c == true
    ensures |out| out == 1u64
{
    let x = 1u64
    if c {
        let x = 2u64
        let _ = x
    }
    x
}
";
    let prog = lower_source(src, "if_shadow_bug", PointerBits::W64, None).expect("lowers");
    let ev = eval_call(&prog, &[Value::Bool(true)], 10_000);
    assert!(
        matches!(ev, EvalOutcome::Passed(Value::Int { val: 1, .. })),
        "SOUNDNESS BUG: `if` branch `let x = 2` clobbered outer `x = 1` in eval.rs -> {ev:?}"
    );
}

/// DEFECT 4: Non-exhaustive `match` in `smt.rs:1482-1503` silently treats unmatched values as
/// the last arm instead of trapping!
#[test]
fn blind_non_exhaustive_match_must_not_be_proved() {
    let src = "\
fn match_gap_bug(x: u32) -> u32
    requires x == 987654u32
    ensures |out| out == 10u32
{
    match x {
        0u32 => 10u32,
        1u32 => 10u32,
    }
}
";
    let prog = lower_source(src, "match_gap_bug", PointerBits::W64, None).expect("lowers");
    let ev = eval_call(&prog, &[Value::int(false, 32, 987654, false).expect("int")], 10_000);
    assert!(
        matches!(ev, EvalOutcome::Failed(_)),
        "concrete oracle must trap on non-exhaustive match, got {ev:?}"
    );
    if std::process::Command::new("z3").arg("--version").output().is_ok() {
        let rep = run_ladder(&prog, None, &LadderConfig::default());
        assert!(
            !rep.verdict.is_proved(),
            "SOUNDNESS BUG: non-exhaustive match claimed PROVED! report={rep:?}\nsmt={}",
            rep.smt_query.as_deref().unwrap_or_default()
        );
    }
}

/// DEFECT 6: `all_digits` / `dec_fits_u64` with `end > len` behave differently in `eval.rs`
/// (returns false) vs `smt_int.rs` (unconstrained out-of-bounds array read).
#[test]
fn blind_dec_and_all_digits_oob_consistency() {
    let src = "\
fn all_digits_oob(b: [u8]) -> bool
    requires b.len() == 0usize && all_digits(b, 0usize, 1usize)
    ensures |out| out == true
{
    false
}
";
    let prog = lower_source(src, "all_digits_oob", PointerBits::W64, None).expect("lowers");
    let ev = eval_call(&prog, &[Value::Slice(vec![])], 10_000);
    assert_eq!(ev, EvalOutcome::PreconditionSkipped);
    // Notice `requires` demands an out-of-bounds read `b[0]` when `b.len() == 0`;
    // SMT must either report ContractTrap or vacuous_precondition=true, NEVER non-vacuous Proved!
    if std::process::Command::new("z3").arg("--version").output().is_ok() {
        let rep = run_ladder(&prog, None, &LadderConfig::default());
        assert!(
            !matches!(rep.verdict, Verdict::Proved { vacuous_precondition: false, .. }),
            "SOUNDNESS BUG: OOB all_digits precondition treated as non-vacuously satisfiable/proved! {rep:?}"
        );
    }
}

/// DEFECT 8: `render_slime_test` emits uncompilable / broken tests for:
///  (a) `Struct::method` with non-`mut`, non-slice `self` (missing `let arg_self = ...`)
///  (b) `Vec<u64>` param (passes `arg_xs[..]` slice instead of `Vec`)
///  (c) `i8::MIN` / `i16::MIN` literal formatting
///  (d) newline injection in `detail` comment
#[test]
fn blind_emitted_test_and_literal_edge_cases() {
    let src_method = "\
struct Counter { val: u64 }
impl Counter {
    fn get(self) -> u64 ensures |out| out == 0u64 { self.val }
}
";
    let prog = lower_source(src_method, "Counter::get", PointerBits::W64, None).expect("lowers");
    let w = vec![(
        "self".to_owned(),
        Value::Struct {
            name: "Counter".to_owned(),
            fields: vec![("val".to_owned(), Value::int(false, 64, 1, false).expect("int"))],
        },
    )];
    let rendered = render_slime_test(&prog, &w, FailureKind::PostconditionViolated, "bad", PointerBits::W64);
    let mut errs = Vec::new();
    if !rendered.contains("let arg_self =") && rendered.contains("arg_self.get(") {
        errs.push(format!("undeclared arg_self:\n{rendered}"));
    }

    // i8::MIN and i16::MIN must avoid `-128i8` / `-32768i16` overflow just like i32/i64::MIN!
    let i8_min = Value::int(true, 8, i8::MIN as i128, false).expect("int").to_slime_literal();
    let i16_min = Value::int(true, 16, i16::MIN as i128, false).expect("int").to_slime_literal();
    if i8_min == "-128i8" {
        errs.push(format!("i8::MIN emitted as `{i8_min}`"));
    }
    if i16_min == "-32768i16" {
        errs.push(format!("i16::MIN emitted as `{i16_min}`"));
    }

    // Newline in detail must not escape comment line into raw Slime code.
    let injected = render_slime_test(
        &prog,
        &w,
        FailureKind::AssertionFailed,
        "line1\nINJECTED_CODE",
        PointerBits::W64,
    );
    if injected.lines().any(|l| l.starts_with("INJECTED_CODE")) {
        errs.push(format!("unescaped newline escaped comment:\n{injected}"));
    }

    // Vec<u64> parameter should not be sliced with `[..]`.
    let src_vec = "fn take_vec(xs: Vec<u64>) -> usize ensures |out| out == 0usize { xs.len() }";
    let pvec = lower_source(src_vec, "take_vec", PointerBits::W64, None).expect("lowers");
    let rv = render_slime_test(
        &pvec,
        &[("xs".to_owned(), Value::Slice(vec![]))],
        FailureKind::PostconditionViolated,
        "bad",
        PointerBits::W64,
    );
    if rv.contains("arg_xs[..]") {
        errs.push(format!("Vec<u64> emitted as slice arg_xs[..]:\n{rv}"));
    }
    assert!(errs.is_empty(), "emitted test/literal bugs ({}):\n{}", errs.len(), errs.join("\n---\n"));
}

/// DEFECT 9: Byte-slice property generator blind spot — rungs 1-3 never test ASCII `47 ('/')`
/// or `58 (':')`, so an off-by-one digit parser `b < 47u8 || b > 58u8` passes rungs 1-3!
#[test]
fn blind_byte_parser_generator_off_by_one_blind_spot() {
    let src = "\
fn off_by_one_digits(value: [u8]) -> Option<u64>
    ensures |out| out.is_some() == (value.len() > 0usize && all_digits(value, 0usize, value.len()))
{
    if value.len() == 0usize { return None }
    for i in 0usize..value.len() {
        let b = value[i]
        if b < 47u8 || b > 58u8 { return None }
    }
    Some(0u64)
}
";
    let cfg = LadderConfig {
        run_solver: false,
        ..LadderConfig::default()
    };
    let rep = verify_function_source(src, "off_by_one_digits", None, None, &cfg).expect("lowers");
    assert!(
        rep.step_reached <= LadderStep::BoundedExhaustive,
        "expected catch within rungs 1-3, got {:?}",
        rep.step_reached
    );
    // Record whether rungs 1-3 caught the off-by-one '/' (47) and ':' (58) bug!
    let prog = lower_source(src, "off_by_one_digits", PointerBits::W64, None).expect("lowers");
    let ex = generate_examples(&prog, 64);
    let mut rng = Rng::new(cfg.seed);
    let saw_boundary_in_examples = ex.iter().flatten().any(|v| match v {
        Value::Slice(bs) => bs.iter().any(|b| matches!(b.as_i128(), Some(47 | 58))),
        _ => false,
    });
    let mut saw_boundary_in_random = false;
    for _ in 0..cfg.max_random {
        let v = rng.next_value(&prog, &prog.target.params[0].ty, false, cfg.max_slice_len);
        if let Value::Slice(bs) = v {
            if bs.iter().any(|b| matches!(b.as_i128(), Some(47 | 58))) {
                saw_boundary_in_random = true;
            }
        }
    }
    assert!(
        matches!(rep.verdict, Verdict::Counterexample { .. }),
        "BLIND SPOT: off-by-one digit parser (47 '/' and 58 ':') slipped past rungs 1-3! \
         verdict={:?}, saw_in_examples={saw_boundary_in_examples}, saw_in_random={saw_boundary_in_random}",
        rep.verdict
    );
}

/// DEFECT 10: Inclusive `for i in 0u8..=255u8` falsely overflows `255u8 + 1u8` in `ir.rs:1511-1531`.
#[test]
fn blind_inclusive_for_range_u8_max() {
    let src = "\
fn inc_loop() -> u8
    ensures |out| out == 0u8
{
    let mut x = 0u8
    for i in 0u8..=255u8 {
        x = i
    }
    x
}
";
    let prog = lower_source(src, "inc_loop", PointerBits::W64, None).expect("lowers");
    let ev = eval_call(&prog, &[], 10_000);
    // In real Slime, `0u8..=255u8` iterates 0..=255 without overflowing on 255+1 (Wait: here postcondition `out == 0` fails with PostconditionViolated, NOT Overflow).
    assert!(
        !matches!(ev, EvalOutcome::Failed(ref f) if f.kind == FailureKind::Overflow),
        "BUG: inclusive `0u8..=255u8` falsely overflowed `255u8 + 1u8` -> {ev:?}"
    );
}

/// DEFECT 10b: `ir.rs:1836` ignores extra unknown fields in struct literals; `ir.rs:843` drops
/// fixed-size array length; `ir.rs:2420` skips `rhs.ty == lhs.ty` check on wrapping_add.
#[test]
fn blind_ir_type_and_field_validation_gaps() {
    let bad_wrap = "fn f(a: u32, b: u64) -> u32 ensures |out| out == a { a.wrapping_add(b) }";
    let res = lower_source(bad_wrap, "f", PointerBits::W64, None);
    let bad_struct = "struct S { a: u64 }\nfn f() -> S ensures |out| out.a == 1u64 { S { a: 1u64, bogus: 99u64 } }";
    let res2 = lower_source(bad_struct, "f", PointerBits::W64, None);
    let mut errs = Vec::new();
    if res.is_ok() {
        errs.push("wrapping_add accepted mismatched u32 and u64");
    }
    if res2.is_ok() {
        errs.push("struct literal silently ignored unknown field `bogus`");
    }
    assert!(errs.is_empty(), "IR validation bugs: {}", errs.join("; "));
}

/// DEFECT 5: `smt.rs:113-124` — when `pre_traps` returns `SAT` and `isolate_first_failure`
/// cannot parse the model (returns `None`), `verify_with_smt` falls straight through to step 2
/// and returns `Verdict::Proved` on a trapping precondition!
#[cfg(unix)]
#[test]
fn blind_pre_trap_sat_unparseable_model_must_not_prove() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("slime_c05_fakez3_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let count_file = dir.join("count");
    let script = dir.join("fake_z3.sh");
    // Calls 1..=2 (`pre_traps` combined + single VC) return `sat` with malformed non-list output.
    // Call 3 (main proof query) returns `unsat`, Call 4 (vacuity) returns `sat`.
    let body = format!(
        "#!/bin/sh\nc=0\nif [ -f '{cf}' ]; then c=$(cat '{cf}'); fi\nc=$((c+1))\necho $c > '{cf}'\ncat >/dev/null\nif [ \"$c\" -le 2 ]; then\n  echo sat\n  echo 'unparseable_atom'\nelif [ \"$c\" -eq 3 ]; then\n  echo unsat\nelse\n  echo sat\nfi\n",
        cf = count_file.display()
    );
    std::fs::write(&script, body).expect("write fake z3");
    let mut perms = std::fs::metadata(&script).expect("meta").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).expect("chmod");

    let src = "fn f(x: u64) -> u64 requires (x == 123456789u64) && (1u64 / (x - 123456789u64) > 0u64) ensures |out| out == x { x }";
    let mut cfg = LadderConfig::default();
    cfg.smt.z3_bin = Some(script.to_string_lossy().into_owned());
    let rep = verify_function_source(src, "f", None, None, &cfg).expect("lowers");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        !rep.verdict.is_proved(),
        "SOUNDNESS BUG: pre_traps returned SAT (unparseable model) and fell through to Proved! {rep:?}"
    );
}

/// ROUND 2 NEW DEFECT A: `smt.rs:942, 1107` — inclusive `for i in lo..=hi` uses exit guard
/// `not (var <= end)` = `var > end`, contradicting invariant `var <= end`, making `post_active`
/// FALSE so `assert false` and arbitrary bogus `ensures` are falsely PROVED!
#[test]
fn blind_r2_inclusive_for_post_loop_must_not_prove_false() {
    let src = "\
fn inc_post_false(n: u8) -> u8
    requires n == 255u8
    ensures |out| out == 123u8
{
    let mut x = 0u8
    for i in 0u8..=n {
        x = i
    }
    x
}
";
    let mut ov = ContractOverride::default();
    ov.loops.insert(
        0,
        LoopSpec {
            invariants: vec!["i <= n".to_owned()],
            decreases: None,
        },
    );
    let prog = lower_source(src, "inc_post_false", PointerBits::W64, Some(&ov)).expect("lowers");
    let ev = eval_call(&prog, &[Value::int(false, 8, 255, false).expect("int")], 10_000);
    assert!(
        matches!(ev, EvalOutcome::Failed(ref f) if f.kind == FailureKind::PostconditionViolated),
        "concrete oracle must fail postcondition (returns 255u8 != 123u8), got {ev:?}"
    );
    if test_z3_bin().is_some() || std::process::Command::new("z3").arg("--version").output().is_ok() {
        let rep = run_ladder(&prog, None, &LadderConfig::default());
        assert!(
            !rep.verdict.is_proved(),
            "SOUNDNESS BUG: inclusive for..= post-loop proved false postcondition! {rep:?}"
        );
    }
}

/// ROUND 2 NEW DEFECT B: `smt_int.rs:1215-1253` ignores `arm.guard` completely in `Match`,
/// falsely proving unreachable arm bodies when `prefers_int_solver` triggers!
#[test]
fn blind_r2_smt_int_must_not_ignore_match_guard() {
    let src = "\
fn smt_int_guard_bug(x: u64) -> u64
    requires x == 987654u64
    ensures |out| out == 99u64
{
    let _ = (x * 2u64) / 2u64
    match Some(x) {
        Some(v) if v == 1u64 => 99u64,
        _ => 0u64,
    }
}
";
    let prog = lower_source(src, "smt_int_guard_bug", PointerBits::W64, None).expect("lowers");
    let ev = eval_call(&prog, &[Value::int(false, 64, 987654, false).expect("int")], 10_000);
    assert!(
        matches!(ev, EvalOutcome::Failed(ref f) if f.kind == FailureKind::PostconditionViolated),
        "concrete oracle must fail (returns 0u64 != 99u64), got {ev:?}"
    );
    if test_z3_bin().is_some() || std::process::Command::new("z3").arg("--version").output().is_ok() {
        let rep = run_ladder(&prog, None, &LadderConfig::default());
        assert!(
            !rep.verdict.is_proved(),
            "SOUNDNESS BUG: smt_int ignored match arm guard and proved false postcondition! {rep:?}"
        );
    }
}
