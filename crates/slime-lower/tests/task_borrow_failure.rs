//! A failed child must join its siblings before the parent releases their views.
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_lower::{compile_source_with_edition, lower_to_mir};
use slime_mir::TrapCode;
use slime_syntax::Edition;
use slime_vm::{TaskSchedule, Value, Vm, VmError};

fn borrowed_field_program() -> slime_mir::Module {
    let source = r#"
struct Record { label: String, other: String }
pub fn observe(fail: bool) -> i32 {
    let mut record = Record { label: String.from("borrow"), other: String.from("x") }
    let moved = record.other
    let text = record.label.as_str()
    let seen = AtomicU64.new(0u64)
    tasks {
        spawn { seen.store(text.len().to_u64()) }
        spawn {
            tasks {
                spawn { if fail { return 1i32 } }
            }
        }
    }
    record.label.clear()
    seen.load().to_i32() + moved.len().to_i32()
}
"#;
    let (hir, check) = compile_source_with_edition(source, Edition::V05).expect("check tasks");
    let mut module = lower_to_mir("borrow", &hir, &check).expect("lower tasks");
    slime_lower::verify_mir(&mut module).expect("verify borrows and insert drops");
    module
}

#[test]
fn borrowed_field_survives_child_failure_in_either_order() {
    let module = borrowed_field_program();
    let mut jit = LiveSession::new(
        module.clone(),
        JitOptions {
            verify_memory: true,
            ..Default::default()
        },
    )
    .expect("compile tasks");
    for fail in [false, true, false] {
        let args = vec![Value::Bool(fail)];
        let mut schedule = TaskSchedule::default();
        for order in 0..2 {
            let mut vm = Vm::new(&module);
            let result = vm.call_scheduled("observe", args.clone(), &mut schedule);
            if fail {
                assert!(
                    matches!(
                        result,
                        Err(VmError::Trap {
                            code: TrapCode::Panic,
                            ..
                        })
                    ),
                    "{result:?}"
                );
            } else {
                assert_eq!(result, Ok(Value::I32(7)));
            }
            assert_eq!(vm.alloc_count, vm.free_count, "fail={fail} order={order}");
            assert_eq!(schedule.advance(), order == 0);
        }
        let result = jit.call_by_name("observe", args);
        if fail {
            assert!(
                matches!(
                    result,
                    Err(CraneliftError::Trap {
                        code: TrapCode::Panic,
                        ..
                    })
                ),
                "{result:?}"
            );
        } else {
            assert_eq!(result.expect("join"), Value::I32(7));
        }
        assert_eq!(jit.alloc_count(), jit.free_count(), "fail={fail}");
    }
}

#[test]
fn native_nested_failure_reaches_the_joining_thread() {
    let module = borrowed_field_program();
    native_join(&module, "nested", "");
}

#[test]
fn native_failed_join_unwinds_worker_callees_before_releasing_captures() {
    let source = r#"
struct Record { label: String, other: String }
pub fn child(fail: bool) -> i32 {
    let own = String.from("inside")
    let text = own.as_str()
    tasks {
        spawn { if fail { return 1i32 } }
        spawn { let size = text.len() }
    }
    own.len().to_i32()
}

fn return_owner(fail: bool, take value: String) -> String {
    let n = child(fail)
    value
}

fn middle(fail: bool) -> i32 {
    let record = Record { label: String.from("borrow"), other: String.from("x") }
    let moved = record.other
    let mark = AtomicU64.new(0u64)
    let shared = Shared.new(10i32)
    let result = return_owner(fail, moved)
    mark.store(record.label.len().to_u64())
    mark.load().to_i32() + result.len().to_i32()
}

pub fn observe(fail: bool) -> i32 {
    let data = String.from("outside")
    let text = data.as_str()
    let result = AtomicU64.new(0u64)
    tasks {
        spawn { let size = text.len() }
        spawn {
            let owner = String.from("live")
            let size = middle(fail)
            result.store(size.to_u64())
            owner.len()
        }
    }
    result.load().to_i32()
}
"#;
    let (hir, check) = compile_source_with_edition(source, Edition::V05).expect("check callees");
    let mut module = lower_to_mir("callee", &hir, &check).expect("lower callees");
    slime_lower::verify_mir(&mut module).expect("verify caller cleanup");
    native_join(
        &module,
        "callee",
        "extern int32_t child(_Bool); if (child(0) != 6) return 4; if (argc > 1) { child(1); return 6; }",
    );
}

#[test]
fn native_indirect_join_failure_cleans_up_the_selected_callback_and_caller() {
    let source = r#"
fn guard(fail: bool) {
    let owner = String.from("read")
    let text = owner.as_str()
    tasks {
        spawn { if fail { return 1i32 } }
        spawn { let n = text.len() }
    }
}
fn skip(fail: bool) {}
fn checked(fail: bool) -> String {
    let owner = String.from("task")
    let validate = if fail { guard } else { skip }
    validate(fail)
    owner
}
fn plain(fail: bool) -> String { String.from("abc") }
fn run(choose: bool, fail: bool) -> i32 {
    let f = if choose { checked } else { plain }
    let saved = AtomicU64.new(0u64)
    let shared = Shared.new(1i32)
    let owner = String.from("caller")
    let value = f(fail)
    saved.store(value.len().to_u64())
    saved.load().to_i32()
}
pub fn observe(fail: bool) -> i32 {
    let owner = String.from("outside")
    let text = owner.as_str()
    let total = AtomicU64.new(0u64)
    tasks {
        spawn { let n = text.len() }
        spawn {
            let before = run(false, true)
            let after = run(true, fail)
            total.store((before + after).to_u64())
        }
    }
    total.load().to_i32()
}
"#;
    let (hir, check) = compile_source_with_edition(source, Edition::V05).expect("check callbacks");
    let mut module = lower_to_mir("indirect", &hir, &check).expect("lower callbacks");
    slime_lower::verify_mir(&mut module).expect("verify callback cleanup");
    let run = module.func_by_name("run").expect("runtime-selected caller");
    assert!(run.blocks.iter().any(|b| matches!(
        b.terminator,
        slime_mir::Terminator::Call {
            callee: slime_mir::Operand::Copy(_) | slime_mir::Operand::Move(_),
            ..
        }
    )));
    native_join(&module, "indirect", "");
}

#[test]
fn native_failed_join_releases_boxed_receiver_and_consumed_closure() {
    let source = r#"
trait Plugin { fn run(self, fail: bool) -> i32 }
@copy
struct Reader { bias: i32 }
impl Plugin for Reader {
    fn run(self, fail: bool) -> i32 {
        let offset = self.bias
        let once: FnOnce(bool) -> i32 = |flag| check(flag) + offset
        once(fail)
    }
}
fn check(fail: bool) -> i32 {
    let owner = String.from("inside")
    let text = owner.as_str()
    tasks {
        spawn { if fail { return 1i32 } }
        spawn { let n = text.len() }
    }
    owner.len().to_i32()
}
pub fn observe(fail: bool) -> i32 {
    let result = AtomicU64.new(0u64)
    tasks {
        spawn {
            let plugin: Box<dyn Plugin> = Box.new(Reader { bias: 1i32 })
            let answer = plugin.run(fail)
            result.store(answer.to_u64())
        }
    }
    result.load().to_i32()
}
"#;
    let (hir, check) = compile_source_with_edition(source, Edition::V05).expect("check vtables");
    let mut module = lower_to_mir("vtables", &hir, &check).expect("lower vtables");
    slime_lower::verify_mir(&mut module).expect("verify vtable cleanup");
    native_join(&module, "vtables", "");
}

#[test]
fn native_vtable_forwards_large_records_and_slices_on_both_call_paths() {
    let source = r#"
@copy
struct Page { first: i64, second: i64, third: i64 }
trait Plugin {
    fn read(self, fail: bool, x: i32, y: i32, mut values: [i32], page: Page) -> i32
}
@copy
struct Reader { bias: i32 }
impl Plugin for Reader {
    fn read(self, fail: bool, x: i32, y: i32, mut values: [i32], page: Page) -> i32 {
        tasks { spawn { if fail { return 1i32 } } }
        values[0usize] = self.bias + x + y + values[1usize] + (page.first + page.second + page.third).to_i32()
        values[0usize]
    }
}
pub fn run(fail: bool) -> i32 {
    let plugin: Box<dyn Plugin> = Box.new(Reader { bias: 1i32 })
    let page = Page { first: 9i64, second: -12i64, third: 4i64 }
    let mut array = [41i32, 2i32]
    let n = plugin.read(fail, 1i32, 2i32, mut array[..], page)
    if array[0usize] == n { n } else { 0i32 }
}
pub fn observe(fail: bool) -> i32 {
    if run(false) != 7i32 { return 4i32 }
    let result = AtomicU64.new(0u64)
    tasks { spawn { result.store(run(fail).to_u64()) } }
    result.load().to_i32()
}
"#;
    let (hir, check) = compile_source_with_edition(source, Edition::V05).expect("check vtable ABI");
    let mut module = lower_to_mir("vtable_abi", &hir, &check).expect("lower vtable ABI");
    slime_lower::verify_mir(&mut module).expect("verify vtable ABI");
    native_join(&module, "vtable_abi", "");

    // The two-word receiver leaves one free SysV integer register. The
    // method receives only its data pointer, so the slice now fits in two.
    let options = slime_llvm::CodegenOptions {
        native_triple: "x86_64-pc-linux-gnu".into(),
        ..Default::default()
    };
    let ir = slime_llvm::emit_module(&module, &options)
        .expect("emit SysV vtable")
        .llvm_ir;
    let calls: Vec<_> = ir
        .lines()
        .filter(|line| line.contains("call i32 @") && line.contains("(ptr %dptr,"))
        .collect();
    assert_eq!(calls.len(), 2, "ordinary and worker dispatch");
    for call in calls {
        assert!(call.contains("%slime.Slice %slice_"), "{call}");
        assert!(call.contains("ptr byval(%struct."), "{call}");
    }
}

#[test]
fn native_closure_forwards_slice_reference_on_both_call_paths() {
    let source = r#"
fn join(fail: bool) {
    tasks { spawn { if fail { return 1i32 } } }
}
pub fn run(fail: bool) -> i32 {
    let read: Fn(mut [i32], bool) -> i32 = |mut out, flag| {
        join(flag)
        out[0usize] = out[0usize] + out[1usize]
        out[0usize]
    }
    let mut data = [3i32, 4i32]
    let n = read(mut data[0usize..2usize], fail)
    if data[0usize] == n { n } else { 0i32 }
}
pub fn observe(fail: bool) -> i32 {
    if run(false) != 7i32 { return 4i32 }
    let result = AtomicU64.new(0u64)
    tasks { spawn { result.store(run(fail).to_u64()) } }
    result.load().to_i32()
}
"#;
    let (hir, check) =
        compile_source_with_edition(source, Edition::V05).expect("check closure ABI");
    let mut module = lower_to_mir("closure_abi", &hir, &check).expect("lower closure ABI");
    slime_lower::verify_mir(&mut module).expect("verify closure ABI");
    native_join(&module, "closure_abi", "");
}

fn native_join(module: &slime_mir::Module, name: &str, ordinary: &str) {
    use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
    use std::{fs, process::Command};

    // Link our own trap handler so a process-wide exit in the worker cannot
    // masquerade as propagation through both joins.
    let harness = r#"
#include <stdint.h>
#include <stdlib.h>
#include <stdatomic.h>
static _Thread_local int caller;
static _Atomic int live, total;
void *track_alloc(size_t bytes) {
    void *ptr = malloc(bytes);
    if (ptr) { ++live; ++total; }
    return ptr;
}
void track_free(void *ptr) {
    if (ptr) --live;
    free(ptr);
}
extern int32_t observe(_Bool fail);
void __slime_trap(int32_t code) {
    if (!caller) _Exit(1);
    if (live != 0 || total == 0) _Exit(5);
    _Exit(100 + code);
}
int main(int argc, char **argv) {
    caller = 1;
    ORDINARY_CALL
    if (observe(0) != 7 || live != 0) return 2;
    total = 0;
    observe(1);
    return 3;
}
"#;
    let dir = std::env::temp_dir().join(format!("slime-borrow-{name}-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("scratch directory");
    let main = dir.join("main.c");
    let ir = dir.join("borrow.ll");
    let exe = dir
        .join("borrow")
        .with_extension(std::env::consts::EXE_EXTENSION);
    fs::write(&main, harness.replace("ORDINARY_CALL", ordinary)).expect("write harness");
    for (opt_level, flag) in [(OptLevel::O0, "-O0"), (OptLevel::O3, "-O3")] {
        let options = CodegenOptions {
            target: Target::Native,
            trap_mode: TrapMode::TrapCode,
            opt_level,
            ..Default::default()
        };
        let emitted = emit_module(module, &options).expect("emit nested tasks");
        // Count only the generated program's heap, excluding the scheduler pool.
        let instrumented = emitted
            .llvm_ir
            .replace("@malloc(", "@track_alloc(")
            .replace("@free(", "@track_free(");
        fs::write(&ir, instrumented).expect("write LLVM");
        let mut built = Command::new("clang");
        built
            .args([flag, "-std=c11", "-Wno-override-module"])
            .arg(&ir)
            .arg(&main)
            .arg("../../runtime/slime-rt-tasks/slime_tasks.c");
        #[cfg(not(target_os = "windows"))]
        built.arg("-pthread");
        #[cfg(target_os = "windows")]
        built.arg("-I").arg("../../runtime/win32-compat");
        let built = built
            .arg("-o")
            .arg(&exe)
            .status()
            .expect("clang");
        assert!(built.success());
        if !ordinary.is_empty() {
            let status = Command::new(&exe)
                .arg("ordinary")
                .status()
                .expect("run ordinary call");
            assert_eq!(status.code(), Some(100 + TrapCode::Panic as i32), "{flag}");
        }
        let status = Command::new(&exe).status().expect("run native");
        assert_eq!(status.code(), Some(100 + TrapCode::Panic as i32), "{flag}");
    }
}

#[test]
fn native_instruction_trap_and_lock_callback_preserve_exact_trap_code() {
    let source = r#"
fn div_trap(fail: bool) -> i32 {
    let z = if fail { 0i32 } else { 2i32 }
    14i32 / z
}
fn lock_trap(lk: Lock<i32>, fail: bool) -> i32 {
    let r = lk.with(|mut v| {
        let z = if fail { 0i32 } else { 1i32 }
        let out = 42i32 / z
        v = out
        out.to_i64()
    })
    r.to_i32()
}
pub fn observe_div(fail: bool) -> i32 {
    let lk = Lock.new(0i32)
    let _ = lk.with(|mut v| { v = 7i32; 7i64 })
    tasks {
        spawn { let _ = div_trap(fail) }
        spawn { let _ = div_trap(false) }
    }
    7i32
}
pub fn observe_lock(fail: bool) -> i32 {
    let lk = Lock.new(0i32)
    tasks {
        spawn { let _ = lock_trap(lk, fail) }
    }
    7i32
}
"#;
    let mut module = slime_lower::compile_to_mir("task_inst_trap", source).expect("compile");
    slime_lower::verify_mir(&mut module).expect("verify");
    let harness = r#"
#include <stdint.h>
#include <stdlib.h>
extern int32_t observe_div(_Bool fail);
extern int32_t observe_lock(_Bool fail);
void __slime_trap(int32_t code) { _Exit(100 + code); }
void __slime_trap_site(int32_t code, int32_t site, int64_t v0, int64_t v1) {
    (void)code; (void)site; (void)v1;
    _Exit(100 + (int)v0);
}
void __slime_set_trap_site_id(int32_t site) { (void)site; }
void __slime_frame_set_site(int32_t depth, int32_t site) { (void)depth; (void)site; }
int32_t __slime_frame_push(int32_t fid) { (void)fid; return 0; }
void __slime_frame_restore(int32_t depth) { (void)depth; }
int main(int argc, char **argv) {
    if (observe_div(0) != 7) return 2;
    if (observe_lock(0) != 7) return 3;
    if (argc > 1) observe_lock(1);
    else observe_div(1);
    return 4;
}
"#;
    let dir = std::env::temp_dir().join(format!("slime-inst-trap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let main_c = dir.join("main.c");
    let ll = dir.join("mod.ll");
    let exe = dir.join("mod").with_extension(std::env::consts::EXE_EXTENSION);
    std::fs::write(&main_c, harness).expect("write harness");
    for (opt_level, flag) in [(slime_llvm::OptLevel::O0, "-O0"), (slime_llvm::OptLevel::O3, "-O3")] {
        let opts = slime_llvm::CodegenOptions {
            target: slime_llvm::Target::Native,
            trap_mode: slime_llvm::TrapMode::TrapSite,
            opt_level,
            ..Default::default()
        };
        let emitted = slime_llvm::emit_module(&module, &opts).expect("emit");
        std::fs::write(&ll, emitted.llvm_ir).expect("write ll");
        let mut built = std::process::Command::new("clang");
        built
            .args([flag, "-std=c11", "-Wno-override-module"])
            .arg(&ll)
            .arg(&main_c)
            .arg("../../runtime/slime-rt-tasks/slime_tasks.c");
        #[cfg(not(target_os = "windows"))]
        built.arg("-pthread");
        #[cfg(target_os = "windows")]
        built.arg("-I").arg("../../runtime/win32-compat");
        let built = built
            .arg("-o")
            .arg(&exe)
            .status()
            .expect("clang");
        assert!(built.success(), "{flag}");
        let div_st = std::process::Command::new(&exe).status().expect("run div");
        assert_eq!(div_st.code(), Some(100 + TrapCode::DivideByZero as i32), "div {flag}");
        let lock_st = std::process::Command::new(&exe).arg("lock").status().expect("run lock");
        assert_eq!(lock_st.code(), Some(100 + TrapCode::DivideByZero as i32), "lock {flag}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
