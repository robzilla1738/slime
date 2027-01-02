//! Independent output, eager argument and allocation oracles for unwrap_or.
use slime_cranelift::{JitOptions, LiveSession};
use slime_hir::PointerWidth;
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target, BuildProfile};
use slime_mir::{verify_all, Module};
use slime_vm::{Value, Vm};
use std::{fs, process::Command};

const OWNED: &str = r#"
fn fallback(mut count: i32) -> String {
    count = count + 1i32
    String.from("default")
}
pub fn present() -> i32 {
    let mut calls = 0i32
    let x: Option<String> = Some(String.from("here"))
    let y = x.unwrap_or(fallback(mut calls))
    calls * 100i32 + y.len().to_i32()
}
pub fn absent() -> i32 {
    let mut calls = 0i32
    let x: Option<String> = None
    let y = x.unwrap_or(fallback(mut calls))
    calls * 100i32 + y.len().to_i32()
}
pub fn success() -> i32 {
    let x: Result<String, String> = Ok(String.from("ok"))
    let backup = String.from("spare")
    let y = x.unwrap_or(backup)
    y.len().to_i32()
}
pub fn failure() -> i32 {
    let x: Result<String, String> = Err(String.from("failed"))
    let backup = String.from("spare")
    let y = x.unwrap_or(backup)
    y.len().to_i32()
}
pub fn discarded() -> i32 {
    let mut calls = 0i32
    let x: Option<String> = Some(String.from("here"))
    let _ = x.unwrap_or(fallback(mut calls))
    calls
}
pub fn exercise() -> i32 {
    present() + absent() + success() + failure() + discarded()
}
"#;

fn lower(source: &str, width: PointerWidth) -> Module {
    let mut m = compile_to_mir_for_target("eager", source, BuildProfile::Dev, width)
        .unwrap_or_else(|d| panic!("lowering failed: {d:?}"));
    verify_all(&mut m).unwrap_or_else(|d| panic!("invalid ownership: {d:?}"));
    m
}

#[test]
fn copy_control() {
    let m = lower(
        "pub fn probe() -> i32 { let x: Option<i32> = Some(42i32); x.unwrap_or(3i32) }",
        PointerWidth::W64,
    );
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("probe", vec![]), Ok(Value::I32(42)));
    assert_eq!(vm.alloc_count, 0);
}

#[test]
fn selected_owned_values_move_and_all_unselected_values_drop() {
    let m = lower(OWNED, PointerWidth::W64);
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default().with_verify(true))
        .expect("initialize the verifying JIT");
    for (name, value, allocations) in [
        ("present", 104, 2),
        ("absent", 107, 1),
        ("success", 2, 2),
        ("failure", 5, 2),
        ("discarded", 1, 2),
    ] {
        let before = (
            vm.alloc_count,
            vm.free_count,
            jit.alloc_count(),
            jit.drop_count(),
        );
        assert_eq!(
            vm.call_by_name(name, vec![]),
            Ok(Value::I32(value)),
            "VM {name}"
        );
        assert_eq!(
            jit.call_by_name(name, vec![])
                .expect("execute the owned fallback in the JIT"),
            Value::I32(value),
            "JIT {name}"
        );
        assert_eq!(
            (vm.alloc_count - before.0, vm.free_count - before.1),
            (allocations, allocations),
            "VM {name}"
        );
        assert_eq!(
            (jit.alloc_count() - before.2, jit.drop_count() - before.3),
            (allocations, allocations),
            "JIT {name}"
        );
    }
}

#[test]
fn native_and_wasm_select_payloads_and_destroy_all_live_strings() {
    let dir = std::env::temp_dir().join(format!("slime-eager-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("create the probe output directory");
    for (target, width) in [
        (Target::Native, PointerWidth::W64),
        (Target::Wasm32, PointerWidth::W32),
    ] {
        let module = lower(OWNED, width);
        let options = CodegenOptions {
            target,
            opt_level: OptLevel::O3,
            wasm_exports: vec!["probe".into()],
            ..Default::default()
        };
        let llvm = emit_module(&module, &options)
            .expect("emit LLVM for the owned fallback")
            .llvm_ir;
        // Strings use compact byte buffers rather than column storage.
        // Count real releases at the allocator, excluding null cleanup.
        let mut ir = llvm;
        let start = ir
            .find("define internal void @__slime_free(ptr %p)")
            .expect("find the allocator release helper");
        let branch = start
            + ir[start..]
                .find("  br i1 %null")
                .expect("find the null check in the release helper");
        ir.insert_str(
            branch,
            r#"  %live_release = xor i1 %null, true
  %delta_release = zext i1 %live_release to i32
  %drops = load i32, ptr @count
  %next_drop = add i32 %drops, %delta_release
  store i32 %next_drop, ptr @count
"#,
        );
        ir.push_str(
            r#"
@count = internal global i32 0
define i32 @probe() {
  %value = call i32 @exercise()
  %n = load i32, ptr @count
  %scaled = mul i32 %n, 1000
  %code = add i32 %value, %scaled
  ret i32 %code
}
"#,
        );
        let output = if target == Target::Native {
            let c = "#include <stdio.h>\nextern int probe(void); int main(void){printf(\"%d\",probe());}";
            let binary = compile_native(&ir, &dir.join("probe"), &options, Some(c))
                .expect("link the native ownership probe");
            Command::new(binary.path)
                .output()
                .expect("run the native ownership probe")
        } else {
            let binary = compile_wasm(&ir, &dir.join("probe.wasm"), &options)
                .expect("compile the Wasm ownership probe");
            Command::new("node").arg("-e").arg("const m = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1])); console.log(new WebAssembly.Instance(m).exports.probe())").arg(binary.path).output().expect("run the Wasm ownership probe in Node")
        };
        assert!(
            output.status.success(),
            "{target:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "9219",
            "{target:?}"
        );
    }
}

#[test]
fn user_drop_runs_once_for_every_branch_including_unused_defaults() {
    let source = r#"
trait Drop { fn drop(mut self) }
struct Guard { id: i32 }
impl Drop for Guard {
    fn drop(mut self) uses { Console } { println(self.id) }
}
pub fn main() uses { Console } {
    let result: Result<Guard, Guard> = Err(Guard {id: 2i32})
    let recovered = result.unwrap_or(Guard {id: 3i32})
    println(recovered.id * 10i32)
    let item: Option<Guard> = Some(Guard { id: 4i32 })
    let selected = item.unwrap_or(Guard { id: 5i32 })
    println(selected.id * 10i32)
}
"#;
    let m = lower(source, PointerWidth::W64);
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default().with_verify(true))
        .expect("initialize the verifying JIT");
    vm.call_by_name("main", vec![])
        .expect("execute user drops in the VM");
    jit.call_by_name("main", vec![])
        .expect("execute user drops in the JIT");
    for output in [vm.take_stdout(), jit.take_stdout()] {
        let mut events = output
            .lines()
            .map(|line| line.parse::<i32>().expect("parse the numeric drop trace"))
            .collect::<Vec<_>>();
        events.sort_unstable();
        assert_eq!(events, [2, 3, 4, 5, 30, 40], "events: {output:?}");
    }
}

#[test]
fn owned_error_with_copy_success_is_destroyed_once() {
    let source = r#"
pub fn recover() -> i32 {
    let result: Result<i32, String> = Err(String.from("unused"))
    result.unwrap_or(7i32)
}
"#;
    let m = lower(source, PointerWidth::W64);
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default().with_verify(true))
        .expect("initialize the verifying JIT");
    assert_eq!(
        vm.call_by_name("recover", vec![])
            .expect("execute error recovery in the VM"),
        Value::I32(7)
    );
    assert_eq!(
        jit.call_by_name("recover", vec![])
            .expect("execute error recovery in the JIT"),
        Value::I32(7)
    );
    assert_eq!((vm.alloc_count, vm.free_count), (1, 1));
    assert_eq!((jit.alloc_count(), jit.drop_count()), (1, 1));
}
