//! Deep follow-up runtime, ASan+UBSan, and Cranelift/VM/LLVM/Wasm32 probes for D07
//! targeting defects identified during independent blind review.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target_with_edition, verify_mir, BuildProfile};
use slime_syntax::Edition;
use slime_vm::Vm;

fn unique_tmp(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime_d07_deep_{label}_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn clang_path() -> &'static str {
    if Path::new("/opt/homebrew/opt/llvm/bin/clang").exists() {
        "/opt/homebrew/opt/llvm/bin/clang"
    } else {
        "clang"
    }
}

fn compile_mir(name: &str, src: &str, width: PointerWidth) -> slime_mir::Module {
    let mut m =
        compile_to_mir_for_target_with_edition(name, src, BuildProfile::Dev, width, Edition::V05)
            .unwrap_or_else(|d| panic!("{name} lower failed: {d:#?}"));
    verify_mir(&mut m).unwrap_or_else(|d| panic!("{name} verify failed: {d:#?}"));
    m
}

fn run_native_asan(mir: &slime_mir::Module, label: &str) -> String {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit native IR");
    let renamed = emitted
        .llvm_ir
        .replace("define void @main(", "define void @__slime_user_main(");
    let dir = unique_tmp(label);
    let bin = dir.join(if cfg!(windows) { "bin.exe" } else { "bin" });
    let harness = "#include <stdint.h>\n#include <stdio.h>\n#include <stdlib.h>\n\
         void __slime_trap(int32_t code) { fprintf(stderr, \"trap %d\\n\", code); abort(); }\n\
         extern void __slime_user_main(void);\n\
         int main(void) { __slime_user_main(); return 0; }\n";
    let ir_path = dir.join("m.ll");
    let c_path = dir.join("h.c");
    fs::write(&ir_path, &renamed).expect("write ir");
    fs::write(&c_path, harness).expect("write harness");
    let rt_c = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("runtime")
        .join("slime-rt-c")
        .join("slime_rt.c");
    let mut cmd = Command::new(clang_path());
    // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
    // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); run the same harness
    // uninstrumented on Windows so the parity assertions still execute.
    cmd.args(["-O0", "-g"]);
    #[cfg(not(target_os = "windows"))]
    cmd.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
    cmd.arg(&ir_path)
        .arg(&c_path)
        .arg(&rt_c);
    if !cfg!(windows) {
        cmd.args(["-lm", "-lpthread"]);
    }
    let build = cmd
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("clang san");
    if !build.status.success() {
        let _ = fs::remove_dir_all(&dir);
        panic!("clang san failed:\n{}", String::from_utf8_lossy(&build.stderr));
    }
    let out = Command::new(&bin).output().expect("run native");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "{label} native ASan+UBSan failed ({:?}):\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

#[test]
fn probe_each_container_string_user_drop_separately() {
    let cases = [
        (
            "table",
            r#"
trait Drop { fn drop(mut self); }
struct Row { id: i32, label: String }
impl Drop for Row {
    fn drop(mut self) uses { Console } { print("{self.id},"); }
}
@export
pub fn main() uses { Console } {
    let mut tbl = table.<Row>.with_capacity(4u32);
    let _ = tbl.insert(Row { id: 1i32, label: String.from("alpha_heap_string_1") });
    let _ = tbl.insert(Row { id: 2i32, label: String.from("beta_heap_string_2") });
}
"#,
            "1,2,",
        ),
        (
            "columns",
            r#"
trait Drop { fn drop(mut self); }
struct Row { id: i32, label: String }
impl Drop for Row {
    fn drop(mut self) uses { Console } { print("{self.id},"); }
}
@export
pub fn main() uses { Console } {
    let mut cols = columns.<Row>.with_capacity(4u32);
    cols.push(Row { id: 3i32, label: String.from("gamma_heap_string_3") });
    cols.push(Row { id: 4i32, label: String.from("delta_heap_string_4") });
}
"#,
            "3,4,",
        ),
        (
            "vec",
            r#"
trait Drop { fn drop(mut self); }
struct Row { id: i32, label: String }
impl Drop for Row {
    fn drop(mut self) uses { Console } { print("{self.id},"); }
}
@export
pub fn main() uses { Console } {
    let mut xs: Vec<Row> = Vec.new();
    xs.push(Row { id: 5i32, label: String.from("eps_heap_string_5") });
    xs.push(Row { id: 6i32, label: String.from("zeta_heap_string_6") });
    let _ = xs.pop();
    xs.clear();
}
"#,
            "5,6,",
        ),
        (
            "map",
            r#"
trait Drop { fn drop(mut self); }
struct Row { id: i32, label: String }
impl Drop for Row {
    fn drop(mut self) uses { Console } { print("{self.id},"); }
}
@export
pub fn main() uses { Console } {
    let mut m: Map<i32, Row> = Map.new();
    m.insert(10i32, Row { id: 7i32, label: String.from("eta_heap_string_7") });
    m.insert(20i32, Row { id: 8i32, label: String.from("theta_heap_string_8") });
    let _ = m.remove(10i32);
}
"#,
            "7,8,",
        ),
    ];
    let mut failures = Vec::new();
    for (label, src, expected) in cases {
        let mir64 = compile_mir(label, src, PointerWidth::W64);
        let mut vm = Vm::new(&mir64);
        let vm_res = vm.call_by_name("main", vec![]).map(|_| vm.take_stdout());
        let mut jit = LiveSession::new(mir64.clone(), JitOptions::default().with_verify(true))
            .expect("jit");
        let jit_res = jit.call_by_name("main", vec![]).map(|_| jit.take_stdout());
        let san_res = std::panic::catch_unwind(|| run_native_asan(&mir64, label));
        eprintln!("[{label}] expected={expected:?} vm={vm_res:?} jit={jit_res:?} asan={san_res:?}");
        if vm_res.ok().as_deref() != Some(expected)
            || jit_res.ok().as_deref() != Some(expected)
            || san_res.ok().as_deref() != Some(expected)
        {
            failures.push(label);
        }
    }
    assert!(failures.is_empty(), "container failures: {failures:?}");
}

#[test]
fn probe_cranelift_and_vm_callee_trap_with_drop_struct_owning_table() {
    // Attacks slime-cranelift/src/lower.rs:855-871 (emit_check_callee_status):
    // runs call_cleanup glue (which drops `holder.rows`!) and THEN runs `emit_drop_at` on `holder`!
    let src = r#"
trait Drop { fn drop(mut self); }
struct Item { id: i32 }
impl Drop for Item {
    fn drop(mut self) uses { Console } {
        print("{self.id},");
    }
}
struct Holder {
    tag: i32,
    rows: table<Item>,
}
impl Drop for Holder {
    fn drop(mut self) uses { Console } {
        print("H{self.tag},");
    }
}
fn boom() -> i32 {
    assert false;
    0i32
}
fn run() -> i32 uses { Console } {
    let mut rows = table.<Item>.with_capacity(4u32);
    let _ = rows.insert(Item { id: 1i32 });
    let _ = rows.insert(Item { id: 2i32 });
    let _h = Holder { tag: 9i32, rows };
    boom()
}
"#;
    let mir = compile_mir("probe_callee_trap_table", src, PointerWidth::W64);
    let mut vm = Vm::new(&mir);
    assert!(vm.call_by_name("run", vec![]).is_err(), "vm should trap");
    let vm_out = vm.take_stdout();

    let mut jit = LiveSession::new(mir.clone(), JitOptions::default().with_verify(true))
        .expect("jit session");
    assert!(jit.call_by_name("run", vec![]).is_err(), "jit should trap");
    let jit_out = jit.take_stdout();

    assert_eq!(vm_out, "H9,1,2,", "vm cleanup output mismatch: {vm_out:?}");
    assert_eq!(jit_out, "H9,1,2,", "jit cleanup output mismatch: {jit_out:?}");
}

#[test]
fn probe_cranelift_and_vm_callee_trap_with_drop_struct_holding_string() {
    // Same attack specifically with `Holder` holding a `Vec<i32>` / `String` + `Drop`
    let src = r#"
trait Drop { fn drop(mut self); }
struct Holder {
    tag: i32,
    label: String,
    nums: Vec<i32>,
}
impl Drop for Holder {
    fn drop(mut self) uses { Console } {
        print("H{self.tag},");
    }
}
fn boom() -> i32 {
    assert false;
    0i32
}
fn run() -> i32 uses { Console } {
    let mut nums: Vec<i32> = Vec.new();
    nums.push(11i32);
    nums.push(22i32);
    let _h = Holder { tag: 7i32, label: String.from("heap_label_for_trap"), nums };
    boom()
}
"#;
    let mir = compile_mir("probe_callee_trap_str", src, PointerWidth::W64);
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default().with_verify(true))
        .expect("jit session");
    assert!(jit.call_by_name("run", vec![]).is_err(), "jit should trap");
    let jit_out = jit.take_stdout();
    assert_eq!(jit_out, "H7,", "jit cleanup output mismatch: {jit_out:?}");
}

#[test]
fn probe_vec_of_drop_with_box_dyn_and_nested_vec() {
    let src = r#"
trait Drop { fn drop(mut self); }
trait Speak { fn code(self) -> i32; }
struct Tok { id: i32 }
impl Drop for Tok {
    fn drop(mut self) uses { Console } {
        print("{self.id},");
    }
}
impl Speak for Tok {
    fn code(self) -> i32 { self.id }
}
fn test_box_dyn() uses { Console } {
    let b: Box<dyn Speak> = Box.new(Tok { id: 1i32 });
    print("b={b.code()},");
}
fn test_nested_vec() uses { Console } {
    let mut outer: Vec<Vec<Tok>> = Vec.new();
    let mut inner: Vec<Tok> = Vec.new();
    inner.push(Tok { id: 2i32 });
    inner.push(Tok { id: 3i32 });
    outer.push(inner);
}
fn test_vec_remove_and_retain() uses { Console } {
    let mut xs: Vec<Tok> = Vec.new();
    xs.push(Tok { id: 4i32 });
    xs.push(Tok { id: 5i32 });
    xs.push(Tok { id: 6i32 });
    let _ = xs.swap_remove(0usize);
    xs.clear();
}
@export
pub fn main() uses { Console } {
    test_box_dyn();
    test_nested_vec();
    test_vec_remove_and_retain();
}
"#;
    let mir = compile_mir("probe_dyn_nested", src, PointerWidth::W64);
    let mut vm = Vm::new(&mir);
    vm.call_by_name("main", vec![]).expect("vm");
    let vm_out = vm.take_stdout();
    let san_out = run_native_asan(&mir, "dyn_nested_asan");
    assert_eq!(vm_out, san_out, "vm vs asan mismatch");
    assert_eq!(vm_out, "b=1,1,2,3,5,6,4,", "unexpected drop order: {vm_out:?}");
    let _ = (compile_native, compile_wasm, Target::Wasm32);
}

#[test]
fn probe_table_overwrite_and_remove_and_map_overwrite_and_clear() {
    let src = r#"
trait Drop { fn drop(mut self); }
struct Row { id: i32, label: String }
impl Drop for Row {
    fn drop(mut self) uses { Console } { print("{self.id},"); }
}
@export
pub fn main() uses { Console } {
    {
        let mut tbl = table.<Row>.with_capacity(4u32);
        let id1 = tbl.insert(Row { id: 1i32, label: String.from("tbl_a_11111111111") });
        let _id2 = tbl.insert(Row { id: 2i32, label: String.from("tbl_b_22222222222") });
        let _ = tbl.remove(id1);
    }
    let mut m: Map<i32, Row> = Map.new();
    m.insert(1i32, Row { id: 3i32, label: String.from("map_a_33333333333") });
    m.insert(1i32, Row { id: 4i32, label: String.from("map_b_44444444444") });
    m.insert(2i32, Row { id: 5i32, label: String.from("map_c_55555555555") });
    m.clear();
}
"#;
    let mir = compile_mir("probe_map_tbl_clear", src, PointerWidth::W64);
    let mut vm = Vm::new(&mir);
    vm.call_by_name("main", vec![]).expect("vm");
    let vm_out = vm.take_stdout();
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default().with_verify(true)).expect("jit");
    let jit_res = jit.call_by_name("main", vec![]).map(|_| jit.take_stdout());
    let san_res = std::panic::catch_unwind(|| run_native_asan(&mir, "map_tbl_clear_asan"));
    eprintln!("[map_tbl_clear] vm={vm_out:?} jit={jit_res:?} asan={san_res:?}");
    for id in 1..=5 {
        assert_eq!(
            vm_out.matches(&format!("{id},")).count(),
            1,
            "vm expected id {id} dropped once, got {vm_out:?}"
        );
    }
    assert_eq!(jit_res.expect("jit ok"), vm_out, "jit vs vm mismatch");
    assert_eq!(san_res.expect("asan ok"), vm_out, "asan vs vm mismatch");
}

#[test]
fn probe_generic_concrete_drop_is_rejected_with_e0320() {
    let src = r#"
trait Drop { fn drop(mut self); }
struct Wrap<T> { val: T }
impl Drop for Wrap<i32> {
    fn drop(mut self) uses { Console } {
        print("{self.val},");
    }
}
@export
pub fn main() uses { Console } {
    let w1 = Wrap { val: 42i32 };
    let w2 = Wrap { val: String.from("hello_heap_string_not_i32") };
    print("{w1.val},{w2.val.len()},");
}
"#;
    let res = compile_to_mir_for_target_with_edition(
        "probe_concrete_wrap",
        src,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    );
    assert!(
        res.is_err_and(|ds| ds.iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E0320"))),
        "specialized impl Drop for Wrap<i32> must be rejected with E0320"
    );
}

#[test]
fn probe_nested_collections_string_drop_and_partial_div_zero_trap() {
    let src = r#"
trait Drop { fn drop(mut self); }
struct Inner { id: i32, tag: String }
impl Drop for Inner {
    fn drop(mut self) uses { Console } { print("I{self.id},"); }
}
struct OuterRow { id: i32, tag: String, inner_tbl: table<Inner> }
impl Drop for OuterRow {
    fn drop(mut self) uses { Console } { print("O{self.id},"); }
}
@export
pub fn main() uses { Console } {
    let mut outer = table.<OuterRow>.with_capacity(2u32);
    let mut sub = table.<Inner>.with_capacity(2u32);
    let _ = sub.insert(Inner { id: 1i32, tag: String.from("sub_heap_1") });
    let _ = outer.insert(OuterRow { id: 9i32, tag: String.from("out_heap_9"), inner_tbl: sub });
    let mut m: Map<String, Inner> = Map.new();
    m.insert(String.from("k"), Inner { id: 2i32, tag: String.from("v1_heap") });
    m.insert(String.from("k"), Inner { id: 3i32, tag: String.from("v2_heap") });
    m.clear();
}
"#;
    let mir = compile_mir("probe_nested_tbl_and_str_map", src, PointerWidth::W64);
    let mut vm = Vm::new(&mir);
    vm.call_by_name("main", vec![]).expect("vm");
    let vm_out = vm.take_stdout();
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default().with_verify(true)).expect("jit");
    jit.call_by_name("main", vec![]).expect("jit");
    let jit_out = jit.take_stdout();
    let san_out = run_native_asan(&mir, "nested_tbl_str_map_asan");
    assert_eq!(vm_out, "I2,I3,O9,I1,", "unexpected vm nested drop output: {vm_out:?}");
    assert_eq!(jit_out, vm_out, "jit vs vm mismatch");
    assert_eq!(san_out, vm_out, "asan vs vm mismatch");

    let trap_src = r#"
trait Drop { fn drop(mut self); }
struct Tok { id: i32 }
impl Drop for Tok {
    fn drop(mut self) uses { Console } { print("{self.id},"); }
}
struct Pair { a: Tok, b: Tok }
fn consume(take t: Tok) -> i32 uses { Console } { t.id }
fn boom_div(z: i32) -> i32 uses { Console } {
    let p = Pair { a: Tok { id: 1i32 }, b: Tok { id: 2i32 } };
    let _ = consume(take p.a);
    10i32 / z
}
"#;
    let tmir = compile_mir("probe_partial_div_zero", trap_src, PointerWidth::W64);
    let mut tvm = Vm::new(&tmir);
    assert!(tvm.call_by_name("boom_div", vec![slime_vm::Value::I32(0)]).is_err());
    let tout = tvm.take_stdout();
    assert_eq!(tout, "1,2,", "partial move + div_zero trap must drop a(1) once and b(2) once, got {tout:?}");
}

#[test]
fn probe_cond_move_partial_reinit_and_partial_only_b_individually() {
    let cases = [
        (
            "cond_move",
            r#"
trait Drop { fn drop(mut self); }
struct Tok { id: i32 }
impl Drop for Tok { fn drop(mut self) uses { Console } { print("{self.id}"); } }
fn consume(take t: Tok) -> i32 uses { Console } { t.id }
@export
pub fn main() uses { Console } {
    let t1 = Tok { id: 1i32 };
    if true { let _ = consume(take t1); }
    let t2 = Tok { id: 2i32 };
    if false { let _ = consume(take t2); }
}
"#,
            "12",
        ),
        (
            "partial_and_reinit",
            r#"
trait Drop { fn drop(mut self); }
struct Tok { id: i32 }
impl Drop for Tok { fn drop(mut self) uses { Console } { print("{self.id}"); } }
struct Pair { a: Tok, b: Tok }
fn consume(take t: Tok) -> i32 uses { Console } { t.id }
@export
pub fn main() uses { Console } {
    let mut p = Pair { a: Tok { id: 2i32 }, b: Tok { id: 3i32 } };
    let _ = consume(take p.a);
    p.a = Tok { id: 4i32 };
}
"#,
            "234",
        ),
        (
            "partial_only_b",
            r#"
trait Drop { fn drop(mut self); }
struct Tok { id: i32 }
impl Drop for Tok { fn drop(mut self) uses { Console } { print("{self.id}"); } }
struct Pair { a: Tok, b: Tok }
fn consume(take t: Tok) -> i32 uses { Console } { t.id }
@export
pub fn main() uses { Console } {
    let p = Pair { a: Tok { id: 5i32 }, b: Tok { id: 6i32 } };
    let _ = consume(take p.a);
}
"#,
            "56",
        ),
    ];
    let mut failures = Vec::new();
    for (label, src, expected) in cases {
        let mir = compile_mir(label, src, PointerWidth::W64);
        let mut vm = Vm::new(&mir);
        let vm_res = vm.call_by_name("main", vec![]).map(|_| vm.take_stdout());
        let mut jit = LiveSession::new(mir.clone(), JitOptions::default().with_verify(true)).expect("jit");
        let jit_res = jit.call_by_name("main", vec![]).map(|_| jit.take_stdout());
        let san_res = std::panic::catch_unwind(|| run_native_asan(&mir, label));
        eprintln!("[{label}] expected={expected:?} vm={vm_res:?} jit={jit_res:?} asan={san_res:?}");
        if vm_res.ok().as_deref() != Some(expected)
            || jit_res.ok().as_deref() != Some(expected)
            || san_res.ok().as_deref() != Some(expected)
        {
            failures.push(label);
        }
    }
    assert!(failures.is_empty(), "isolated failures: {failures:?}");
}
