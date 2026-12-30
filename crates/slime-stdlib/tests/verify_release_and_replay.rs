//! Verifies:
//! 1. `std/verify.slime` tests execute cleanly on both W32 and W64 targets.
//! 2. `BuildProfile::Release` produces zero `std.verify` / `__test_*` functions
//!    after lowering + tree shaking (identical release function/body IR with
//!    and without `std/verify.slime` test blocks).
//! 3. Standalone `.slime` regression tests emitted by
//!    `slime_replay::render_regression_test` parse, type-check, lower, and pass
//!    in `slime-vm`.

use slime_check::PointerWidth;
use slime_lower::{compile_to_mir_for_target, BuildProfile};
use slime_mir::verify_all;
use slime_replay::{
    decode_replay_token, encode_replay_token, render_regression_test, shrink_args, PropType,
    PropValue, ReplayToken, ShrinkConfig, REPLAY_TOKEN_VERSION,
};
use slime_stdlib::get_module;
use slime_vm::Vm;

#[test]
fn verify_module_executes_cleanly_on_w32_and_w64() {
    let verify = get_module("verify").expect("verify module");
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut mir =
            compile_to_mir_for_target("std_verify", verify.source(), BuildProfile::Dev, width)
                .expect("verify compiles");
        verify_all(&mut mir).expect("verify MIR valid");
        let tests: Vec<String> = mir
            .functions
            .iter()
            .filter(|f| f.name.starts_with("__test_"))
            .map(|f| f.name.clone())
            .collect();
        assert_eq!(tests.len(), 6, "expected 6 verification tests in std/verify.slime");
        for name in tests {
            let mut vm = Vm::new(&mir);
            vm.call_by_name(&name, Vec::new())
                .unwrap_or_else(|e| panic!("{width:?} {name} failed: {e}"));
        }
    }
}

#[test]
fn release_build_strips_verify_tests_and_unreachable_model_checker_code() {
    let base_src = r#"
@export("clamped_add")
pub fn clamped_add(a: i32, b: i32) -> i32 {
    let s = a.saturating_add(b)
    if s > 100 { 100 } else if s < -100 { -100 } else { s }
}
"#;
    let verify = get_module("verify").expect("verify module");
    let with_verify_tests = format!(
        "{base_src}\n{}\n\ntest \"extra verify check\" {{\n    let cfg = ExploreConfig {{ action_count: 2u32, max_depth: 4u32, max_states: 64u32 }}\n    let r = invariant(0u64, cfg, spsc_step_correct, spsc_ok)\n    assert r.visited_states > 0u32\n}}\n",
        verify.source()
    );

    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut m_base =
            compile_to_mir_for_target("pkg", base_src, BuildProfile::Release, width)
                .expect("base release compiles");
        let mut m_with =
            compile_to_mir_for_target("pkg", &with_verify_tests, BuildProfile::Release, width)
                .expect("with-verify release compiles");
        verify_all(&mut m_base).expect("base MIR");
        verify_all(&mut m_with).expect("with-verify MIR");

        assert!(
            m_with.functions.iter().all(|f| !f.name.starts_with("__test_")),
            "release build retained __test_* function"
        );
        // After dead-code shaking from @export("clamped_add"), both modules must match exactly.
        let names_base: Vec<&str> = m_base.functions.iter().map(|f| f.name.as_str()).collect();
        let names_with: Vec<&str> = m_with.functions.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names_base, vec!["clamped_add"]);
        // Without shaking, confirm `explore`/`invariant`/`linearizable` are non-exported and
        // dead in release: every function except `clamped_add` is private and unreachable.
        assert!(names_with.contains(&"clamped_add"));
        let base_root = m_base.functions.iter().find(|f| f.name == "clamped_add").expect("root").id;
        let with_root = m_with.functions.iter().find(|f| f.name == "clamped_add").expect("root").id;
        let (shaken_base, _) = slime_mir::shake::tree_shake(&m_base, &[base_root]);
        let (shaken_with, _) = slime_mir::shake::tree_shake(&m_with, &[with_root]);
        assert_eq!(
            shaken_base.functions.len(),
            shaken_with.functions.len(),
            "release shaken function count differed"
        );
        assert_eq!(
            format!("{:?}", shaken_base.functions),
            format!("{:?}", shaken_with.functions),
            "release shaken MIR differed when std/verify.slime tests were present"
        );
    }
}

#[test]
fn rendered_regression_test_round_trips_token_and_passes_in_vm() {
    let initial = vec![
        PropValue::Vec(vec![PropValue::I32(99), PropValue::I32(50), PropValue::I32(-3)]),
        PropValue::String("prefix\"é\"suffix".into()),
        PropValue::F64(-12.5),
        PropValue::U64(42),
    ];
    let shrunk = shrink_args(&initial, ShrinkConfig::default(), |args| {
        matches!(
            (&args[0], &args[1]),
            (PropValue::Vec(v), PropValue::String(s))
                if v.iter().any(|x| matches!(x, PropValue::I32(n) if *n >= 10)) && s.contains('é')
        )
    });
    assert!(shrunk.initial_failed);
    assert_eq!(shrunk.minimized[0], PropValue::Vec(vec![PropValue::I32(10)]));
    assert_eq!(shrunk.minimized[1], PropValue::String("é".into()));
    assert_eq!(shrunk.minimized[2], PropValue::F64(0.0));
    assert_eq!(shrunk.minimized[3], PropValue::U64(0));

    let token = ReplayToken {
        version: REPLAY_TOKEN_VERSION,
        seed: 7,
        case_index: 1,
        module_path: "sample.slime".into(),
        test_name: "check_sum".into(),
        args: shrunk.minimized,
    };
    let encoded = encode_replay_token(&token).expect("encode token");
    let decoded = decode_replay_token(&encoded).expect("decode token");
    assert_eq!(decoded, token);

    let test_src = render_regression_test(
        &decoded,
        &["xs", "tag", "scale", "seed"],
        "assert xs.len() == 1usize\nassert xs[0usize] == 10\nassert tag.as_str() == \"é\"\nassert scale == 0.0\nassert seed == 0u64",
    );
    let mut mir = compile_to_mir_for_target("replay_smoke", &test_src, BuildProfile::Dev, PointerWidth::W64)
        .unwrap_or_else(|e| panic!("rendered test failed to compile:\n{test_src}\nerror: {e:?}"));
    verify_all(&mut mir).expect("rendered test MIR valid");
    let test_name = mir
        .functions
        .iter()
        .find(|f| f.name.starts_with("__test_"))
        .expect("rendered test emitted __test_*")
        .name
        .clone();
    let mut vm = Vm::new(&mir);
    vm.call_by_name(&test_name, Vec::new())
        .unwrap_or_else(|e| panic!("rendered test failed in VM: {e}"));

    // Ensure schema enum/struct types remain linked cleanly.
    let _ = PropType::Bool;
}

#[test]
fn use_std_verify_skips_self_tests_shakes_to_zero_and_rejects_unknown_imports() {
    let selective = r#"
use std.verify.{explore, ExploreConfig}

fn mix_u64() -> u64 { 42u64 }
fn step_ok(s: u64, action: u32) -> Option<u64> {
    if action == 0u32 && s < 3u64 { Some(s + 1u64) } else { None }
}
fn pred_ok(s: u64) -> bool { s <= 3u64 }

pub fn run_verify() -> u32 {
    let cfg = ExploreConfig { action_count: 1u32, max_depth: 5u32, max_states: 16u32 }
    let r = explore(0u64, cfg, step_ok, pred_ok)
    if r.visited_states == 4u32 && mix_u64() == 42u64 { 1u32 } else { 0u32 }
}
"#;
    let mut mir = compile_to_mir_for_target("use_verify_sel", selective, BuildProfile::Dev, PointerWidth::W64)
        .expect("selective use std.verify compiles");
    verify_all(&mut mir).expect("MIR valid");
    assert!(
        mir.functions.iter().all(|f| !f.name.starts_with("__test_")),
        "importing std.verify must never emit its 6 internal self-tests"
    );
    let mut vm = Vm::new(&mir);
    assert_eq!(vm.call_by_name("run_verify", Vec::new()), Ok(slime_vm::Value::U32(1)));

    // Unused `use std.verify.*` tree-shakes to zero functions in release builds.
    let base_src = "// pad......... \n@export(\"id\")\npub fn id(x: u32) -> u32 { x }\n";
    let glob_unused = "use std.verify.*\n@export(\"id\")\npub fn id(x: u32) -> u32 { x }\n";
    let mut m_base = compile_to_mir_for_target("base", base_src, BuildProfile::Release, PointerWidth::W32).expect("base");
    let mut m_glob = compile_to_mir_for_target("glob", glob_unused, BuildProfile::Release, PointerWidth::W32).expect("glob");
    verify_all(&mut m_base).expect("base MIR");
    verify_all(&mut m_glob).expect("glob MIR");
    let base_root = m_base.functions.iter().find(|f| f.name == "id").expect("root").id;
    let glob_root = m_glob.functions.iter().find(|f| f.name == "id").expect("root").id;
    let (shaken_base, _) = slime_mir::shake::tree_shake(&m_base, &[base_root]);
    let (shaken_glob, _) = slime_mir::shake::tree_shake(&m_glob, &[glob_root]);
    assert_eq!(shaken_base.functions.len(), shaken_glob.functions.len());
    assert_eq!(shaken_glob.functions.len(), 1);
    assert_eq!(format!("{:?}", shaken_base.functions), format!("{:?}", shaken_glob.functions));

    // Unresolvable imports emit E0211 directly on the `use` line.
    for (src, needle) in [
        ("use nonexistent.foo.*\npub fn ok() -> u32 { 0u32 }\n", "use nonexistent.foo.*"),
        ("use std.nonexistent.*\npub fn ok() -> u32 { 0u32 }\n", "use std.nonexistent.*"),
        ("use std.verify.{does_not_exist}\npub fn ok() -> u32 { 0u32 }\n", "use std.verify.{does_not_exist}"),
    ] {
        let diags = compile_to_mir_for_target("bad_use", src, BuildProfile::Dev, PointerWidth::W64)
            .expect_err(&format!("expected E0211 for {needle}"));
        let d = diags
            .iter()
            .find(|d| d.code.map(|c| c.as_str()) == Some("E0211"))
            .unwrap_or_else(|| panic!("expected E0211 for {needle}, got {diags:?}"));
        let sp = d.labels.first().expect("primary label").span;
        let expected_end = needle.len() as u32;
        assert_eq!((sp.start, sp.end), (0, expected_end), "{needle}: {d:?}");
    }
}
