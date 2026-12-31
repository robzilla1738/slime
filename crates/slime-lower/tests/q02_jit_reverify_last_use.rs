//! Q02 cross-engine regression: valid last-use programs from the frozen R02
//! failure corpus must run on the JIT exactly as they do on VM and native.
//!
//! `slime run --backend jit` hands the already verified module (drops inserted
//! by `verify_mir`) to `LiveSession` with `VerifyMode::Full`, which re-runs the
//! ownership pass. Verification must therefore be idempotent: a module that
//! passed once must pass again, unchanged in meaning.
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_vm::{Value, Vm};

const LOOP_LAST_USE: &str = include_str!("../../../bench/v010/failure-corpus/cases/counterparts/loop_last_use.slime");
const ENTRY_LAST_USE: &str = include_str!("../../../bench/v010/failure-corpus/cases/counterparts/entry_last_use.slime");
const MOVE_LAST_USE: &str = include_str!("../../../bench/v010/failure-corpus/cases/counterparts/move_last_use.slime");

fn verified(name: &str, source: &str) -> slime_mir::Module {
    let mut module = slime_lower::compile_to_mir(name, source).unwrap_or_else(|d| panic!("{name}: compile {d:?}"));
    slime_lower::verify_mir(&mut module).unwrap_or_else(|d| panic!("{name}: first verify {d:?}"));
    module
}

fn vm_stdout(module: &slime_mir::Module) -> String {
    let mut vm = Vm::new(module);
    vm.config.max_steps = u64::MAX;
    vm.call_by_name("main", vec![]).expect("vm run");
    vm.take_stdout()
}

fn jit_stdout(name: &str, module: slime_mir::Module) -> String {
    let options = JitOptions { verify_mode: VerifyMode::Full, ..JitOptions::default() };
    let mut session = LiveSession::new(module, options)
        .unwrap_or_else(|e| panic!("{name}: JIT rejected a verified module: {e:?}"));
    let value = session.call_by_name("main", vec![]).unwrap_or_else(|e| panic!("{name}: JIT run {e:?}"));
    assert!(matches!(value, Value::Unit), "{name}: main returned {value:?}");
    session.take_stdout()
}

fn assert_engines_agree(name: &str, source: &str, expected: &str) {
    let module = verified(name, source);
    assert_eq!(vm_stdout(&module), expected, "{name}: VM output");
    assert_eq!(jit_stdout(name, module), expected, "{name}: JIT output");
}

#[test]
fn reverification_is_idempotent_for_last_use_counterparts() {
    for (name, source) in [("loop_last_use", LOOP_LAST_USE), ("entry_last_use", ENTRY_LAST_USE), ("move_last_use", MOVE_LAST_USE)] {
        let mut module = verified(name, source);
        if let Err(diags) = slime_mir::verify_all(&mut module) {
            panic!("{name}: second verify_all rejected a verified module: {diags:#?}");
        }
    }
}

#[test]
fn negative_control_use_after_move_still_rejected() {
    let bad = r#"pub fn main() {
    let mut o: String = "alpha alpha alpha alpha alpha"
    let parts = o.split("zz")
    let mut w = loop { break o }
    println(parts[0])
    w.clear()
}"#;
    let check = slime_lower::compile_to_mir("bad_use_after_move", bad)
        .and_then(|mut m| slime_lower::verify_mir(&mut m).map(|()| m));
    assert!(check.is_err(), "use of borrowed split view after move must stay rejected");
}

#[test]
fn loop_break_move_after_last_view_use_runs_on_jit() {
    assert_engines_agree("loop_last_use", LOOP_LAST_USE, "alpha alpha alpha alpha alpha\nomega omega omega omega omega\n");
}

#[test]
fn entry_insert_move_after_last_view_use_runs_on_jit() {
    assert_engines_agree("entry_last_use", ENTRY_LAST_USE, "alpha alpha alpha alpha alpha\n20\n");
}

#[test]
fn plain_move_after_last_view_use_control_runs_on_jit() {
    assert_engines_agree("move_last_use", MOVE_LAST_USE, "alpha alpha alpha alpha alpha\n0\n20\n");
}

#[test]
fn user_drop_impl_reverification_and_jit_full_verify_pass() {
    let src = r#"trait Drop { fn drop(mut self); }
struct Inner { id: i32 }
impl Drop for Inner {
    fn drop(mut self) uses { Console } {
        println(self.id)
    }
}
struct Outer { first: Inner, second: Inner }
impl Drop for Outer {
    fn drop(mut self) uses { Console } {
        println(self.first.id + self.second.id + 100)
    }
}
pub fn main() uses { Console } {
    let o = Outer { first: Inner { id: 1 }, second: Inner { id: 2 } }
    println(o.first.id)
}"#;
    let mut module = verified("user_drop_reverify", src);
    if let Err(diags) = slime_mir::verify_all(&mut module) {
        panic!("second verify_all rejected impl Drop module: {diags:#?}");
    }
    assert_engines_agree("user_drop_reverify", src, "1\n103\n2\n1\n");
}
