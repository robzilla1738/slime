//! D07 end-to-end cross-backend proof suite for user-written `impl Drop for T` destructors.
//!
//! Verifies exact-once execution, ordering, partial moves, overwrites, early returns, `?`,
//! `break`/`continue`, `defer`/`errdefer`, `enum`, arrays, `Vec<Guard>`, resource guards
//! (file, lock, transaction rollback, GPU buffer, arena), trap survival, and zero cost when unused
//! across `slime-vm` (W64/W32), `slime-cranelift` JIT, `slime-llvm` native (`-O0` & `-O3`),
//! and `slime-llvm` `wasm32-unknown-unknown` (Node.js).

use std::process::Command;

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_lower::{compile_to_mir_for_target, verify_mir, BuildProfile};
use slime_mir::verify_all;
use slime_vm::{Value, Vm};

fn run_vm_stdout(name: &str, src: &str, width: PointerWidth) -> String {
    let mut module = compile_to_mir_for_target(name, src, BuildProfile::Dev, width)
        .unwrap_or_else(|d| panic!("compile ({width:?}) failed:\n{d:#?}"));
    verify_mir(&mut module).unwrap_or_else(|d| {
        eprintln!("STRUCTS: {:?}", module.structs.iter().map(|s| (s.id, &s.name)).collect::<Vec<_>>());
        eprintln!("USER_DROPS: {:?}", module.user_drops);
        if let Some(f) = module.functions.iter().find(|f| f.name == "run_outer_and_partial") {
            eprintln!("LOCALS: {:?}", f.locals.iter().map(|l| (l.id, &l.name, &l.ty)).collect::<Vec<_>>());
        }
        panic!("verify ({width:?}) failed:\n{d:#?}");
    });
    let mut vm = Vm::new(&module);
    vm.call_by_name("main", vec![])
        .unwrap_or_else(|e| panic!("vm ({width:?}) trapped: {e:?}"));
    vm.take_stdout()
}

fn run_jit_stdout(name: &str, src: &str) -> String {
    let mut module = compile_to_mir_for_target(name, src, BuildProfile::Dev, PointerWidth::W64)
        .unwrap_or_else(|d| panic!("jit compile failed:\n{d:#?}"));
    verify_all(&mut module).unwrap_or_else(|d| panic!("jit verify failed:\n{d:#?}"));
    let mut jit = LiveSession::new(module.clone(), JitOptions::default().with_verify(true)).expect("jit session");
    let _ = jit.call_by_name("main", vec![]).unwrap_or_else(|e| {
        eprintln!("JIT STDOUT SO FAR: {:?}", jit.take_stdout());
        panic!("jit main ({name}): {e:?}");
    });
    jit.take_stdout()
}

fn run_llvm_native_stdout(name: &str, src: &str, opt: &str) -> String {
    let mut module = compile_to_mir_for_target(name, src, BuildProfile::Dev, PointerWidth::W64)
        .unwrap_or_else(|d| panic!("llvm compile failed:\n{d:#?}"));
    verify_all(&mut module).unwrap_or_else(|d| panic!("llvm verify failed:\n{d:#?}"));
    let tmp = std::env::temp_dir().join(format!("slime_d07_{name}_{}_{opt}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("mkdir");
    let ll_path = tmp.join("mod.ll");
    let exe_path = tmp.join("mod");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: if opt == "O0" { OptLevel::O0 } else { OptLevel::O3 },
        trap_mode: TrapMode::TrapCode,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(&module, &opts).unwrap_or_else(|e| panic!("emit ir: {e:?}"));
    let ir_fixed = emitted.llvm_ir.replace("define void @main()", "define void @slime_d07_entry()");
    let harness = "extern void slime_d07_entry(void);\nint main(void) { slime_d07_entry(); return 0; }\n";
    compile_native(&ir_fixed, &exe_path, &opts, Some(harness))
        .unwrap_or_else(|e| panic!("compile_native -{opt} failed for {name}: {e:?}"));
    let _ = &ll_path;
    let out = Command::new(&exe_path).output().expect("run native");
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(
        out.status.success(),
        "native -{opt} exited {:?}: stdout={:?} stderr={:?}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

fn assert_all_backends(name: &str, src: &str, expected: &str) {
    let vm64 = run_vm_stdout(name, src, PointerWidth::W64);
    assert_eq!(vm64, expected, "{name} VM64 mismatch");
    let vm32 = run_vm_stdout(name, src, PointerWidth::W32);
    assert_eq!(vm32, expected, "{name} VM32 mismatch");
    let ll0 = run_llvm_native_stdout(name, src, "O0");
    assert_eq!(ll0, expected, "{name} LLVM -O0 mismatch");
    let ll3 = run_llvm_native_stdout(name, src, "O3");
    assert_eq!(ll3, expected, "{name} LLVM -O3 mismatch");
    let jit = run_jit_stdout(name, src);
    assert_eq!(jit, expected, "{name} JIT mismatch");
}

#[test]
fn d07_zero_cost_when_no_user_drop() {
    let src = r#"
struct Plain { a: i32, b: i64 }
pub fn main() {
    let p = Plain { a: 3, b: 4i64 }
    println(p.a)
}
"#;
    let mut module = compile_to_mir_for_target("d07_zero", src, BuildProfile::Dev, PointerWidth::W64)
        .expect("compile");
    verify_all(&mut module).expect("verify");
    assert!(module.user_drops.is_empty());
    assert!(
        !module.functions.iter().any(|f| f.name.starts_with("__slime_user_drop_")),
        "types without Drop must not synthesize drop glue"
    );
    assert_eq!(run_vm_stdout("d07_zero", src, PointerWidth::W64), "3\n");
}

#[test]
fn d07_lifo_scope_return_err_try_break_continue_overwrite() {
    let src = r#"
trait Drop {
    fn drop(mut self)
}
struct Guard { id: i32 }
impl Drop for Guard {
    fn drop(mut self) uses { Console } {
        println(self.id)
    }
}
fn take_guard(take g: Guard) {
    println(g.id * 100)
}
fn may_fail(fail: bool) -> Result<i32, i32> uses { Console } {
    let _a = Guard { id: 1 }
    if fail {
        let _b = Guard { id: 2 }
        return Err(9)
    }
    let _c = Guard { id: 3 }
    Ok(7)
}
fn try_path(fail: bool) -> Result<i32, i32> uses { Console } {
    let _g = Guard { id: 4 }
    let v = may_fail(fail)?
    Ok(v)
}
fn loop_paths() uses { Console } {
    let mut i = 0
    while i < 4 {
        let _g = Guard { id: 10 + i }
        i = i + 1
        if i == 2 { continue }
        if i == 3 { break }
    }
}
fn overwrite_and_cond(move_it: bool) uses { Console } {
    let mut g = Guard { id: 20 }
    g = Guard { id: 21 }
    if move_it {
        take_guard(g)
    }
}
pub fn main() uses { Console } {
    println(1000)
    let _r1 = may_fail(true)
    println(2000)
    let _r2 = try_path(false)
    println(3000)
    let _r3 = try_path(true)
    println(4000)
    loop_paths()
    println(5000)
    overwrite_and_cond(true)
    println(6000)
    overwrite_and_cond(false)
}
"#;
    let expected = concat!(
        "1000\n",
        "2\n1\n",         // may_fail(true): _b then _a
        "2000\n",
        "3\n1\n4\n",      // try_path(false): _c, _a, then _g
        "3000\n",
        "2\n1\n4\n",      // try_path(true): _b, _a, then _g via `?`
        "4000\n",
        "10\n11\n12\n",   // loop: i=0 normal, i=1 continue, i=2 break
        "5000\n",
        "20\n2100\n21\n", // overwrite drops 20, take_guard prints 2100 and drops 21
        "6000\n",
        "20\n21\n",       // overwrite drops 20, cond false drops 21 at exit
    );
    assert_all_backends("d07_paths", src, expected);
}

#[test]
fn d07_resource_guards_and_ordering_and_partial_move() {
    let src = r#"
trait Drop {
    fn drop(mut self)
}
struct FileGuard { fd: i32 }
impl Drop for FileGuard {
    fn drop(mut self) uses { Console } { println(100 + self.fd) }
}
struct LockGuard { id: i32 }
impl Drop for LockGuard {
    fn drop(mut self) uses { Console } { println(200 + self.id) }
}
struct TxGuard { id: i32, committed: bool }
impl TxGuard {
    fn commit(mut self) { self.committed = true }
}
impl Drop for TxGuard {
    fn drop(mut self) uses { Console } {
        if self.committed {
            println(300 + self.id)
        } else {
            println(350 + self.id)
        }
    }
}
struct GpuBufGuard { id: i32 }
impl Drop for GpuBufGuard {
    fn drop(mut self) uses { Console } { println(400 + self.id) }
}
struct ArenaGuard { id: i32 }
impl Drop for ArenaGuard {
    fn drop(mut self) uses { Console } { println(500 + self.id) }
}
struct Inner { id: i32 }
impl Drop for Inner {
    fn drop(mut self) uses { Console } { println(self.id) }
}
struct Outer { first: Inner, second: Inner }
impl Drop for Outer {
    fn drop(mut self) uses { Console } { println(99) }
}
struct Pair { a: Inner, b: Inner }
fn consume_inner(take x: Inner) { println(x.id * 10) }

fn run_tx(commit: bool) -> Result<i32, i32> uses { Console } {
    let _file = FileGuard { fd: 3 }
    let _lock = LockGuard { id: 1 }
    let mut tx = TxGuard { id: 2, committed: false }
    let _buf = GpuBufGuard { id: 4 }
    let _arena = ArenaGuard { id: 5 }
    if commit {
        tx.commit()
        Ok(1)
    } else {
        Err(2)
    }
}
fn run_outer_and_partial() uses { Console } {
    let _o = Outer { first: Inner { id: 1 }, second: Inner { id: 2 } }
    let p = Pair { a: Inner { id: 3 }, b: Inner { id: 4 } }
    consume_inner(p.a)
}
pub fn main() uses { Console } {
    let _ = run_tx(true)
    println(0)
    let _ = run_tx(false)
    println(0)
    run_outer_and_partial()
}
"#;
    let expected = concat!(
        "505\n404\n302\n201\n103\n", // commit: LIFO arena, gpu, tx(commit), lock, file
        "0\n",
        "505\n404\n352\n201\n103\n", // rollback: LIFO arena, gpu, tx(rollback), lock, file
        "0\n",
        "30\n3\n",                   // consume_inner(p.a) prints 30 then drops 3
        "4\n",                       // partial move: remaining p.b drops
        "99\n2\n1\n",                // Outer::drop first, then second, then first
    );
    assert_all_backends("d07_resources", src, expected);
}

#[test]
fn d07_enum_array_and_vec_of_drop_guards() {
    let src = r#"
trait Drop {
    fn drop(mut self)
}
struct Guard { id: i32 }
impl Drop for Guard {
    fn drop(mut self) uses { Console } { println(self.id) }
}
enum MaybeGuard {
    Open(Guard),
    Closed,
}
impl Drop for MaybeGuard {
    fn drop(mut self) uses { Console } { println(88) }
}
pub fn main() uses { Console } {
    let _e1 = MaybeGuard.Open(Guard { id: 7 })
    let _e2 = MaybeGuard.Closed
    let _arr = [Guard { id: 1 }, Guard { id: 2 }, Guard { id: 3 }]
    let mut xs: Vec<Guard> = Vec.new()
    xs.push(Guard { id: 10 })
    xs.push(Guard { id: 11 })
    xs.push(Guard { id: 12 })
}
"#;
    let expected = concat!(
        "10\n11\n12\n", // Vec drops rows 0..len
        "3\n2\n1\n",    // Array drops reverse len-1..0
        "88\n",         // MaybeGuard.Closed: enum drop only
        "88\n7\n",      // MaybeGuard.Open: enum drop then payload Guard
    );
    assert_all_backends("d07_aggregates", src, expected);
}

#[test]
fn d07_trap_survival_runs_cleanups_lifo() {
    let src = r#"
trait Drop {
    fn drop(mut self)
}
struct Guard { id: i32 }
impl Drop for Guard {
    fn drop(mut self) uses { Console } { println(self.id) }
}
fn trap_with_guards(fail: bool) uses { Console } {
    let _g1 = Guard { id: 1 }
    let _g2 = Guard { id: 2 }
    assert !fail
}
pub fn main() uses { Console } {
    trap_with_guards(true)
}
"#;
    let mut module =
        compile_to_mir_for_target("d07_trap", src, BuildProfile::Dev, PointerWidth::W64)
            .expect("compile");
    verify_mir(&mut module).expect("verify");
    let mut vm = Vm::new(&module);
    let err = vm.call_by_name("main", vec![]);
    assert!(err.is_err(), "expected AssertFailed trap");
    assert_eq!(
        vm.take_stdout(),
        "2\n1\n",
        "VM must clean up live Drop guards LIFO before surviving trap"
    );

    let mut jit = LiveSession::new(module, JitOptions::default()).expect("jit");
    let jit_err = jit.call_by_name("main", vec![]);
    assert!(jit_err.is_err(), "expected JIT trap");
    assert_eq!(
        jit.take_stdout(),
        "2\n1\n",
        "JIT must clean up live Drop guards LIFO before surviving trap"
    );
    let _ = Value::Unit;
}

fn run_wasm_stdout(name: &str, src: &str, fn_name: &str, args: &[&str]) -> (String, usize) {
    let mut module = compile_to_mir_for_target(name, src, BuildProfile::Dev, PointerWidth::W32)
        .unwrap_or_else(|d| panic!("wasm compile ({name}) failed:\n{d:#?}"));
    verify_all(&mut module).unwrap_or_else(|d| panic!("wasm verify ({name}) failed:\n{d:#?}"));
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec![fn_name.to_string()],
        ..CodegenOptions::default()
    };
    let em = emit_module(&module, &opts).unwrap_or_else(|e| panic!("wasm emit ({name}): {e:?}"));
    let tmp = std::env::temp_dir().join(format!("slime_d07_wasm_{name}_{}.wasm", std::process::id()));
    let art = compile_wasm(&em.llvm_ir, &tmp, &opts)
        .unwrap_or_else(|e| panic!("compile_wasm ({name}): {e:?}"));
    let script = format!(
        r#"
const fs = require("fs");
const bytes = fs.readFileSync({path:?});
(async () => {{
  let mem = null;
  let out = "";
  const dec = new TextDecoder();
  const imports = {{
    env: {{
      __slime_print_str: (ptr, len) => {{
        out += dec.decode(new Uint8Array(mem.buffer, ptr >>> 0, len >>> 0));
      }},
    }},
  }};
  const {{ instance }} = await WebAssembly.instantiate(bytes, imports);
  mem = instance.exports.memory;
  instance.exports[{fn_name:?}]({args});
  process.stdout.write(out);
}})();
"#,
        path = tmp.to_str().expect("utf8 path"),
        fn_name = fn_name,
        args = args.join(", "),
    );
    let out = Command::new("node").arg("-e").arg(script).output().expect("node");
    let _ = std::fs::remove_file(&tmp);
    assert!(
        out.status.success(),
        "node failed for {name}: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (String::from_utf8(out.stdout).expect("utf8"), art.bytes)
}

#[test]
fn d07_wasm32_and_forced_early_exits_at_every_point() {
    let src = r#"
trait Drop {
    fn drop(mut self)
}
struct FileGuard { id: i32 }
struct LockGuard { id: i32 }
struct TxGuard { id: i32, committed: bool }
struct GpuBufGuard { id: i32 }
struct ArenaGuard { id: i32 }

impl Drop for FileGuard {
    fn drop(mut self) uses { Console } { println(self.id) }
}
impl Drop for LockGuard {
    fn drop(mut self) uses { Console } { println(self.id) }
}
impl TxGuard {
    fn commit(mut self) { self.committed = true }
}
impl Drop for TxGuard {
    fn drop(mut self) uses { Console } {
        if self.committed { println(9) } else { println(self.id) }
    }
}
impl Drop for GpuBufGuard {
    fn drop(mut self) uses { Console } { println(self.id) }
}
impl Drop for ArenaGuard {
    fn drop(mut self) uses { Console } { println(self.id) }
}

fn run_step(exit_at: i32) -> Result<i32, i32> uses { Console } {
    if exit_at == 0 { return Err(0) }
    let _file = FileGuard { id: 1 }
    if exit_at == 1 { return Err(1) }
    let _lock = LockGuard { id: 2 }
    if exit_at == 2 { return Err(2) }
    let mut tx = TxGuard { id: 3, committed: false }
    if exit_at == 3 { return Err(3) }
    let _buf = GpuBufGuard { id: 4 }
    if exit_at == 4 { return Err(4) }
    let _arena = ArenaGuard { id: 5 }
    if exit_at == 5 { return Err(5) }
    tx.commit()
    Ok(6)
}

pub fn run_all(exit_at: i32) uses { Console } {
    let _ = run_step(exit_at)
}
"#;
    let cases = [
        (0, ""),
        (1, "1\n"),
        (2, "2\n1\n"),
        (3, "3\n2\n1\n"),
        (4, "4\n3\n2\n1\n"),
        (5, "5\n4\n3\n2\n1\n"),
        (6, "5\n4\n9\n2\n1\n"),
    ];
    let mut vm64_mod = compile_to_mir_for_target("d07_w_vm64", src, BuildProfile::Dev, PointerWidth::W64).expect("vm64");
    verify_mir(&mut vm64_mod).expect("vm64 verify");
    let mut vm32_mod = compile_to_mir_for_target("d07_w_vm32", src, BuildProfile::Dev, PointerWidth::W32).expect("vm32");
    verify_mir(&mut vm32_mod).expect("vm32 verify");
    let mut jit = LiveSession::new(vm64_mod.clone(), JitOptions::default()).expect("jit");

    let mut wasm_bytes = 0usize;
    for (exit_at, expected) in cases {
        let mut vm64 = Vm::new(&vm64_mod);
        let _ = vm64.call_by_name("run_all", vec![Value::I32(exit_at)]).expect("vm64");
        assert_eq!(vm64.take_stdout(), expected, "vm64 exit_at={exit_at}");

        let mut vm32 = Vm::new(&vm32_mod);
        let _ = vm32.call_by_name("run_all", vec![Value::I32(exit_at)]).expect("vm32");
        assert_eq!(vm32.take_stdout(), expected, "vm32 exit_at={exit_at}");

        let _ = jit.call_by_name("run_all", vec![Value::I32(exit_at)]).expect("jit");
        assert_eq!(jit.take_stdout(), expected, "jit exit_at={exit_at}");

        let (wout, sz) = run_wasm_stdout("d07_early", src, "run_all", &[&exit_at.to_string()]);
        assert_eq!(wout, expected, "wasm32 exit_at={exit_at}");
        wasm_bytes = sz;
    }
    assert!(wasm_bytes > 0);
}

#[test]
fn d07_generic_drop_struct_and_enum() {
    let src = r#"
trait Drop {
    fn drop(mut self)
}
struct Guard { id: i32 }
impl Drop for Guard {
    fn drop(mut self) uses { Console } { println(self.id) }
}
struct Wrap<T> { tag: i32, inner: T }
impl<T> Drop for Wrap<T> {
    fn drop(mut self) uses { Console } { println(100 + self.tag) }
}
enum MaybeBox<T> {
    Full(T),
    Empty,
}
impl<T> Drop for MaybeBox<T> {
    fn drop(mut self) uses { Console } { println(200) }
}
pub fn main() uses { Console } {
    let _a = Wrap { tag: 1, inner: 42i32 }
    let _b = Wrap { tag: 2, inner: Guard { id: 7 } }
    let _c = MaybeBox.Full(Guard { id: 8 })
    let _d: MaybeBox<i32> = MaybeBox.Empty
}
"#;
    let expected = concat!(
        "200\n",       // _d: MaybeBox<i32>.Empty
        "200\n8\n",    // _c: MaybeBox<Guard>::drop then Guard(8)
        "102\n7\n",    // _b: Wrap<Guard>::drop then Guard(7)
        "101\n",       // _a: Wrap<i32>::drop
    );
    assert_all_backends("d07_generic_drop", src, expected);
}

#[test]
fn d07_defer_errdefer_and_drop_order() {
    let src = r#"
trait Drop {
    fn drop(mut self)
}
struct Guard { id: i32 }
impl Drop for Guard {
    fn drop(mut self) uses { Console } { println(self.id) }
}
fn run_case(fail: bool) -> Result<i32, i32> uses { Console } {
    let _g1 = Guard { id: 1 }
    defer { println(10) }
    let _g2 = Guard { id: 2 }
    errdefer { println(20) }
    if fail {
        return Err(1)
    }
    Ok(0)
}
pub fn main() uses { Console } {
    let _ = run_case(false)
    println(999)
    let _ = run_case(true)
}
"#;
    let expected = concat!(
        "10\n2\n1\n",     // Ok path: defer(10), then _g2(2), _g1(1)
        "999\n",
        "20\n10\n2\n1\n", // Err path: errdefer(20), defer(10), then _g2(2), _g1(1)
    );
    assert_all_backends("d07_defer_drop", src, expected);
}

#[test]
fn d07_vec_clear_pop_and_table_drop() {
    let src = r#"
trait Drop {
    fn drop(mut self)
}
struct Guard { id: i32 }
impl Drop for Guard {
    fn drop(mut self) uses { Console } { println(self.id) }
}
pub fn main() uses { Console } {
    let mut xs: Vec<Guard> = Vec.new()
    xs.push(Guard { id: 1 })
    xs.push(Guard { id: 2 })
    xs.push(Guard { id: 3 })
    let _last = xs.pop()
    println(90)
    xs.clear()
    println(91)
    let mut tbl: table<Guard> = table.new()
    let _h1 = tbl.insert(Guard { id: 10 })
    let _h2 = tbl.insert(Guard { id: 20 })
}
"#;
    let expected = concat!(
        "90\n",       // pop returns Option<Guard>, kept in _last
        "2\n1\n",     // clear drops remaining rows LIFO (swap-remove from end)
        "91\n",
        "10\n20\n",   // tbl drops live rows 0..len
        "3\n",        // _last (Some(Guard(3))) drops after tbl
    );
    assert_all_backends("d07_vec_table", src, expected);
}

#[test]
fn d07_shared_guard_drops_once_on_last_release() {
    let src = r#"
trait Drop {
    fn drop(mut self)
}
struct Guard { id: i32 }
impl Drop for Guard {
    fn drop(mut self) uses { Console } { println(self.id) }
}
pub fn main() uses { Console } {
    let s1 = Shared.new(Guard { id: 42 })
    {
        let _s2 = s1.clone()
        println(1)
    }
    println(2)
}
"#;
    let expected = "1\n2\n42\n";
    assert_all_backends("d07_shared_guard", src, expected);
}

#[test]
fn d07_callee_trap_and_task_cancellation_cleanup() {
    let src_callee = r#"
trait Drop {
    fn drop(mut self)
}
struct Guard { id: i32 }
impl Drop for Guard {
    fn drop(mut self) uses { Console } { println(self.id) }
}
fn boom() uses { Console } {
    let _g2 = Guard { id: 2 }
    assert false
}
pub fn main() uses { Console } {
    let _g1 = Guard { id: 1 }
    boom()
}
"#;
    let mut module =
        compile_to_mir_for_target("d07_callee_trap", src_callee, BuildProfile::Dev, PointerWidth::W64)
            .expect("compile callee trap");
    verify_mir(&mut module).expect("verify callee trap");
    let mut vm = Vm::new(&module);
    assert!(vm.call_by_name("main", vec![]).is_err());
    assert_eq!(vm.take_stdout(), "2\n1\n", "VM callee trap must unwind Drop guards LIFO");
    let mut jit = LiveSession::new(module, JitOptions::default()).expect("jit");
    assert!(jit.call_by_name("main", vec![]).is_err());
    assert_eq!(jit.take_stdout(), "2\n1\n", "JIT callee trap must unwind Drop guards LIFO");

    let src_task = r#"
trait Drop {
    fn drop(mut self)
}
struct Guard { id: i32 }
impl Drop for Guard {
    fn drop(mut self) uses { Console } {
        println(self.id)
    }
}
fn run(fail: bool) uses { Console } {
    tasks {
        spawn {
            let _g = Guard { id: 1 }
            if fail { return 1i32 }
        }
        spawn {
            let _g2 = Guard { id: 2 }
        }
    }
}
pub fn main() uses { Console } {
    run(false)
}
"#;
    let mut tmod =
        compile_to_mir_for_target("d07_task_drop", src_task, BuildProfile::Dev, PointerWidth::W64)
            .expect("compile task drop");
    verify_mir(&mut tmod).expect("verify task drop");
    let mut tvm = Vm::new(&tmod);
    let _ = tvm.call_by_name("main", vec![]).expect("task vm");
    let tout = tvm.take_stdout();
    let mut lines: Vec<&str> = tout.lines().collect();
    lines.sort();
    assert_eq!(lines, vec!["1", "2"], "VM tasks must drop every Guard once");
    let mut tjit = LiveSession::new(tmod, JitOptions::default()).expect("task jit");
    let _ = tjit.call_by_name("main", vec![]).expect("task jit");
    let tjout = tjit.take_stdout();
    let mut jlines: Vec<&str> = tjout.lines().collect();
    jlines.sort();
    assert_eq!(jlines, vec!["1", "2"], "JIT tasks must drop every Guard once");

    let src_cancel = src_task.replace("run(false)", "run(true)");
    let mut cmod =
        compile_to_mir_for_target("d07_task_cancel", &src_cancel, BuildProfile::Dev, PointerWidth::W64)
            .expect("compile task cancel");
    verify_mir(&mut cmod).expect("verify task cancel");
    let mut cvm = Vm::new(&cmod);
    assert!(cvm.call_by_name("main", vec![]).is_err(), "cancelled task scope must propagate failure");
    let cout = cvm.take_stdout();
    let clines: Vec<&str> = cout.lines().collect();
    assert!(
        clines.contains(&"1") && clines.iter().filter(|&&l| l == "1").count() == 1,
        "VM cancelled task 1 must drop Guard(1) exactly once, got {cout:?}"
    );
    assert!(
        clines.iter().filter(|&&l| l == "2").count() <= 1,
        "VM sibling task 2 must not double-drop Guard(2), got {cout:?}"
    );
    let mut cjit = LiveSession::new(cmod, JitOptions::default()).expect("task cancel jit");
    assert!(cjit.call_by_name("main", vec![]).is_err(), "JIT cancelled task scope must propagate failure");
    let cjout = cjit.take_stdout();
    let cjlines: Vec<&str> = cjout.lines().collect();
    assert!(
        cjlines.contains(&"1") && cjlines.iter().filter(|&&l| l == "1").count() == 1,
        "JIT cancelled task 1 must drop Guard(1) exactly once, got {cjout:?}"
    );
    assert!(
        cjlines.iter().filter(|&&l| l == "2").count() <= 1,
        "JIT sibling task 2 must not double-drop Guard(2), got {cjout:?}"
    );
}

#[test]
fn d07_round2_table_and_columns_with_string_and_drop() {
    let src = r#"
trait Drop {
    fn drop(mut self)
}
struct Row { id: i32, label: String }
impl Drop for Row {
    fn drop(mut self) uses { Console } { println(self.id) }
}
struct Inner { id: i32, tag: String }
impl Drop for Inner {
    fn drop(mut self) uses { Console } { println(self.id) }
}
struct OuterRow { id: i32, inner: Inner, name: String }
impl Drop for OuterRow {
    fn drop(mut self) uses { Console } { println(self.id) }
}
pub fn main() uses { Console } {
    {
        let mut tbl: table<Row> = table.new()
        let _h1 = tbl.insert(Row { id: 1, label: String.from("a") })
        let _h2 = tbl.insert(Row { id: 2, label: String.from("b") })
    }
    println(90)
    {
        let mut cols: columns<Row> = columns.new()
        cols.push(Row { id: 3, label: String.from("c") })
        cols.push(Row { id: 4, label: String.from("d") })
    }
    println(91)
    {
        let mut nested: table<OuterRow> = table.new()
        let _h = nested.insert(OuterRow {
            id: 50,
            inner: Inner { id: 5, tag: String.from("x") },
            name: String.from("y"),
        })
    }
}
"#;
    assert_all_backends("d07_r2_tbl_col_str", src, "1\n2\n90\n3\n4\n91\n50\n5\n");
}

#[test]
fn d07_round2_map_insert_overwrite_and_clear() {
    let src = r#"
trait Drop {
    fn drop(mut self)
}
struct Row { id: i32, label: String }
impl Drop for Row {
    fn drop(mut self) uses { Console } { println(self.id) }
}
pub fn main() uses { Console } {
    {
        let mut m: Map<i32, Row> = Map.new()
        m.insert(1, Row { id: 3, label: String.from("old") })
        m.insert(1, Row { id: 4, label: String.from("new") })
        m.insert(2, Row { id: 5, label: String.from("two") })
        m.clear()
        println(90)
    }
    {
        let mut ms: Map<String, Row> = Map.new()
        ms.insert(String.from("k1"), Row { id: 13, label: String.from("old") })
        ms.insert(String.from("k1"), Row { id: 14, label: String.from("new") })
        ms.insert(String.from("k2"), Row { id: 15, label: String.from("two") })
        ms.clear()
        println(91)
    }
}
"#;
    assert_all_backends("d07_r2_map_ow", src, "3\n5\n4\n90\n13\n15\n14\n91\n");
}

#[test]
fn d07_round2_lexical_block_scope_drops() {
    let src = r#"
trait Drop {
    fn drop(mut self)
}
struct Tok { id: i32 }
impl Drop for Tok {
    fn drop(mut self) uses { Console } { println(self.id) }
}
fn ret_tok() -> Tok uses { Console } {
    let g = Tok { id: 11 }
    g
}
fn sink(take t: Tok) uses { Console } {
    println(t.id * 10)
}
struct Pair { a: Tok, b: Tok }
pub fn main() uses { Console } {
    {
        let _x = Tok { id: 1 }
        {
            let _x2 = Tok { id: 2 }
        }
        println(8)
    }
    println(90)
    {
        let _ = Tok { id: 3 }
        println(7)
    }
    println(91)
    {
        let mut tbl: table<Tok> = table.new()
        let _h = tbl.insert(Tok { id: 41 })
        let mut cols: columns<Tok> = columns.new()
        cols.push(Tok { id: 42 })
        let mut v: Vec<Tok> = Vec.new()
        v.push(Tok { id: 43 })
    }
    println(98)
    let _kept = {
        let g = Tok { id: 9 }
        g
    }
    println(92)
    let _from_fn = ret_tok()
    println(93)
    {
        let p = Pair { a: Tok { id: 4 }, b: Tok { id: 5 } }
        sink(p.a)
        println(6)
    }
    println(94)
    let mut i = 0
    while i < 2 {
        {
            let _l = Tok { id: 20 + i }
            i = i + 1
            if i == 1 { continue }
            break
        }
    }
    println(95)
    let m: Option<Tok> = Some(Tok { id: 30 })
    match m {
        Some(_v) => { println(31) }
        None => {}
    }
    println(96)
    let m2: Option<Tok> = Some(Tok { id: 32 })
    let _r = match m2 {
        Some(v) => v,
        None => Tok { id: 33 },
    }
    println(97)
}
"#;
    let expected = concat!(
        "2\n8\n1\n90\n",
        "7\n3\n91\n",
        "43\n42\n41\n98\n",
        "92\n93\n",
        "40\n4\n6\n5\n94\n",
        "20\n21\n95\n",
        "31\n30\n96\n",
        "97\n",
        "32\n11\n9\n",
    );
    assert_all_backends("d07_r2_scopes", src, expected);
}

#[test]
fn d07_round2_non_assert_traps_partial_assert_and_callee_string_drop() {
    // Defect #4: div_zero and out-of-bounds traps run live Drop locals in trapping frame on VM.
    let src_div = r#"
trait Drop { fn drop(mut self) }
struct Tok { id: i32 }
impl Drop for Tok {
    fn drop(mut self) uses { Console } { println(self.id) }
}
fn boom(z: i32) -> i32 uses { Console } {
    let _t = Tok { id: 5 }
    10i32 / z
}
pub fn main() uses { Console } {
    let _outer = Tok { id: 4 }
    let _ = boom(0i32)
}
"#;
    let mut div_mod = compile_to_mir_for_target("d07_r2_div", src_div, BuildProfile::Dev, PointerWidth::W64)
        .expect("compile div");
    verify_mir(&mut div_mod).expect("verify div");
    let mut div_vm = Vm::new(&div_mod);
    assert!(div_vm.call_by_name("main", vec![]).is_err(), "expected div-zero trap");
    assert_eq!(div_vm.take_stdout(), "5\n4\n", "VM div_zero must drop trapping frame + caller LIFO");

    let src_oob = r#"
trait Drop { fn drop(mut self) }
struct Tok { id: i32 }
impl Drop for Tok {
    fn drop(mut self) uses { Console } { println(self.id) }
}
fn boom(idx: usize) -> i32 uses { Console } {
    let _t = Tok { id: 7 }
    let a = [1i32, 2i32, 3i32]
    a[idx]
}
pub fn main() uses { Console } {
    let _outer = Tok { id: 6 }
    let _ = boom(9usize)
}
"#;
    let mut oob_mod = compile_to_mir_for_target("d07_r2_oob", src_oob, BuildProfile::Dev, PointerWidth::W64)
        .expect("compile oob");
    verify_mir(&mut oob_mod).expect("verify oob");
    let mut oob_vm = Vm::new(&oob_mod);
    assert!(oob_vm.call_by_name("main", vec![]).is_err(), "expected bounds trap");
    assert_eq!(oob_vm.take_stdout(), "7\n6\n", "VM bounds trap must drop trapping frame + caller LIFO");

    // Defect #5: partial move before `assert` drops surviving projected field `o.b`.
    let src_partial = r#"
trait Drop { fn drop(mut self) }
struct Tok { id: i32 }
impl Drop for Tok {
    fn drop(mut self) uses { Console } { println(self.id) }
}
struct Pair { a: Tok, b: Tok }
fn sink(take t: Tok) uses { Console } { println(t.id * 10) }
pub fn main() uses { Console } {
    let p = Pair { a: Tok { id: 1 }, b: Tok { id: 2 } }
    sink(p.a)
    assert false
}
"#;
    let mut part_mod = compile_to_mir_for_target("d07_r2_part", src_partial, BuildProfile::Dev, PointerWidth::W64)
        .expect("compile partial assert");
    verify_mir(&mut part_mod).expect("verify partial assert");
    let mut pvm = Vm::new(&part_mod);
    assert!(pvm.call_by_name("main", vec![]).is_err(), "expected assert trap");
    assert_eq!(pvm.take_stdout(), "10\n1\n2\n", "VM partial assert must drop surviving p.b");
    let mut pjit = LiveSession::new(part_mod, JitOptions::default().with_verify(true)).expect("partial jit");
    assert!(pjit.call_by_name("main", vec![]).is_err(), "expected jit assert trap");
    assert_eq!(pjit.take_stdout(), "10\n1\n2\n", "JIT partial assert must drop surviving p.b");

    // Double-check: Holder owning String live across a trapping callee must drop exactly once on VM & JIT.
    let src_callee_str = r#"
trait Drop { fn drop(mut self) }
struct Holder { id: i32, s: String }
impl Drop for Holder {
    fn drop(mut self) uses { Console } { println(self.id) }
}
fn boom() uses { Console } {
    let _h2 = Holder { id: 2, s: String.from("inner") }
    assert false
}
pub fn main() uses { Console } {
    let _h1 = Holder { id: 1, s: String.from("outer") }
    boom()
}
"#;
    let mut cs_mod = compile_to_mir_for_target("d07_r2_callee_str", src_callee_str, BuildProfile::Dev, PointerWidth::W64)
        .expect("compile callee str");
    verify_mir(&mut cs_mod).expect("verify callee str");
    let mut csvm = Vm::new(&cs_mod);
    assert!(csvm.call_by_name("main", vec![]).is_err());
    assert_eq!(csvm.take_stdout(), "2\n1\n", "VM callee trap with String field must drop LIFO once");
    let mut csjit = LiveSession::new(cs_mod, JitOptions::default().with_verify(true)).expect("callee str jit");
    assert!(csjit.call_by_name("main", vec![]).is_err());
    assert_eq!(csjit.take_stdout(), "2\n1\n", "JIT callee trap with String field must drop LIFO once");
}

#[test]
fn d07_round3_partial_move_field_reinit_straight_cond_call_and_nested() {
    let src = r#"
trait Drop { fn drop(mut self) }
struct Tok { id: i32 }
impl Drop for Tok {
    fn drop(mut self) uses { Console } { println(self.id) }
}
struct Pair { a: Tok, b: Tok }
struct Outer { a: Pair, b: Tok }
fn consume(take t: Tok) -> i32 { t.id }
fn make_tok(id: i32) -> Tok { Tok { id } }
fn run_straight() uses { Console } {
    let mut p = Pair { a: Tok { id: 2i32 }, b: Tok { id: 3i32 } }
    let _ = consume(take p.a)
    p.a = Tok { id: 4i32 }
}
fn run_straight_call() uses { Console } {
    let mut p = Pair { a: Tok { id: 12i32 }, b: Tok { id: 13i32 } }
    let _ = consume(take p.a)
    p.a = make_tok(14i32)
}
fn run_cond(flag: bool) uses { Console } {
    let mut p = Pair { a: Tok { id: 22i32 }, b: Tok { id: 23i32 } }
    if flag {
        let _ = consume(take p.a)
    }
    p.a = Tok { id: 24i32 }
}
fn run_cond_call(flag: bool) uses { Console } {
    let mut p = Pair { a: Tok { id: 32i32 }, b: Tok { id: 33i32 } }
    if flag {
        let _ = consume(take p.a)
    }
    p.a = make_tok(34i32)
}
fn run_nested() uses { Console } {
    let mut o = Outer { a: Pair { a: Tok { id: 41i32 }, b: Tok { id: 42i32 } }, b: Tok { id: 43i32 } }
    let _ = consume(take o.a.a)
    o.a = Pair { a: Tok { id: 44i32 }, b: Tok { id: 45i32 } }
}
pub fn main() uses { Console } {
    run_straight()
    println(90)
    run_straight_call()
    println(91)
    run_cond(true)
    println(92)
    run_cond(false)
    println(93)
    run_cond_call(true)
    println(94)
    run_cond_call(false)
    println(95)
    run_nested()
}
"#;
    let expected = concat!(
        "2\n3\n4\n90\n",
        "12\n13\n14\n91\n",
        "22\n23\n24\n92\n",
        "22\n23\n24\n93\n",
        "32\n33\n34\n94\n",
        "32\n33\n34\n95\n",
        "41\n42\n43\n45\n44\n",
    );
    assert_all_backends("d07_r3_reinit", src, expected);
    let (wout, sz) = run_wasm_stdout("d07_r3_reinit_w", src, "main", &[]);
    assert_eq!(wout, expected, "d07_r3_reinit wasm32 mismatch");
    assert!(sz > 0);
}
