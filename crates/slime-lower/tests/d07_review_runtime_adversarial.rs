//! Independent blind adversarial runtime, sanitizer, and cross-backend tests for D07 across
//! VM (W64/W32), Cranelift JIT (+ shadow-memory verify), LLVM native (-O0 ASan+UBSan, -O3),
//! and freestanding Wasm32 (Node.js).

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
        "slime_d07_rev_{label}_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn host_mjs_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("runtime")
        .join("slime-rt-web")
        .join("slime_host.mjs")
}

fn file_url(path: &Path) -> String {
    let canonical = path.canonicalize().expect("canonical path");
    let text = canonical.to_string_lossy();
    #[cfg(windows)]
    let path = {
        let text = text.strip_prefix(r"\\?\").unwrap_or(&text).replace('\\', "/");
        if text.starts_with('/') { text } else { format!("/{text}") }
    };
    #[cfg(not(windows))]
    let path = text.into_owned();
    let mut url = String::from("file://");
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            url.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(url, "%{byte:02X}");
        }
    }
    url
}

fn compile_mir(name: &str, src: &str, width: PointerWidth) -> slime_mir::Module {
    let mut m =
        compile_to_mir_for_target_with_edition(name, src, BuildProfile::Dev, width, Edition::V05)
            .unwrap_or_else(|d| panic!("{name} lower failed: {d:#?}"));
    verify_mir(&mut m).unwrap_or_else(|d| panic!("{name} verify failed: {d:#?}"));
    m
}

fn clang_path() -> &'static str {
    if Path::new("/opt/homebrew/opt/llvm/bin/clang").exists() {
        "/opt/homebrew/opt/llvm/bin/clang"
    } else {
        "clang"
    }
}

fn run_native_stdout(mir: &slime_mir::Module, opt: OptLevel, san: bool) -> String {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: opt,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit native IR");
    let renamed = emitted
        .llvm_ir
        .replace("define void @main(", "define void @__slime_user_main(");
    let dir = unique_tmp(if san { "native_san" } else { "native_o3" });
    let bin = dir.join(if cfg!(windows) { "bin.exe" } else { "bin" });
    if san {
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
        let out = cmd
            .arg("-o")
            .arg(&bin)
            .output()
            .expect("clang san");
        if !out.status.success() {
            let _ = fs::remove_dir_all(&dir);
            panic!("clang san failed:\n{}", String::from_utf8_lossy(&out.stderr));
        }
    } else {
        let harness =
            "extern void __slime_user_main(void);\nint main(void) { __slime_user_main(); return 0; }\n";
        compile_native(&renamed, &bin, &opts, Some(harness)).expect("compile native");
    }
    let out = Command::new(&bin).output().expect("run native");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "native (san={san}) failed ({:?}):\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

fn run_wasm_stdout(mir: &slime_mir::Module) -> String {
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        wasm_exports: vec!["main".to_owned()],
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit wasm IR");
    let dir = unique_tmp("wasm");
    let wasm = dir.join("out.wasm");
    compile_wasm(&emitted.llvm_ir, &wasm, &opts).expect("compile wasm");
    let driver = dir.join("run.mjs");
    let host_url = file_url(&host_mjs_path());
    fs::write(
        &driver,
        format!(
            "import fs from 'node:fs';\n\
             import {{ loadSlimeWasm }} from '{host_url}';\n\
             let out = '';\n\
             const bytes = fs.readFileSync(process.argv[2]);\n\
             const mod = await loadSlimeWasm(bytes, {{ onPrint: (s) => {{ out += s; }} }});\n\
             mod.call('main');\n\
             process.stdout.write(out);\n"
        ),
    )
    .expect("write driver");
    let out = Command::new("node")
        .arg(&driver)
        .arg(&wasm)
        .output()
        .expect("run node wasm");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "wasm failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 wasm stdout")
}

fn assert_all_engines_stdout(name: &str, src: &str, expected: &str) {
    let mir64 = compile_mir(name, src, PointerWidth::W64);
    let mir32 = compile_mir(&format!("{name}_w32"), src, PointerWidth::W32);

    let mut vm64 = Vm::new(&mir64);
    vm64.call_by_name("main", vec![]).expect("vm64 main");
    assert_eq!(vm64.take_stdout(), expected, "{name} vm64");

    let mut vm32 = Vm::new(&mir32);
    vm32.call_by_name("main", vec![]).expect("vm32 main");
    assert_eq!(vm32.take_stdout(), expected, "{name} vm32");

    let mut jit = LiveSession::new(mir64.clone(), JitOptions::default().with_verify(true))
        .expect("jit session");
    jit.call_by_name("main", vec![]).expect("jit main");
    assert_eq!(jit.take_stdout(), expected, "{name} jit-verify");

    assert_eq!(
        run_native_stdout(&mir64, OptLevel::O0, true),
        expected,
        "{name} native-asan"
    );
    assert_eq!(
        run_native_stdout(&mir64, OptLevel::O3, false),
        expected,
        "{name} native-O3"
    );
    assert_eq!(run_wasm_stdout(&mir32), expected, "{name} wasm32");
}

#[test]
fn lifo_shadowing_early_return_and_defer_ordering() {
    let src = r#"
trait Drop { fn drop(mut self); }
struct Tok { id: i32 }
impl Drop for Tok {
    fn drop(mut self) uses { Console } {
        print("{self.id}");
    }
}
fn early(flag: bool) -> i32 uses { Console } {
    let _a = Tok { id: 1i32 };
    let _b = Tok { id: 2i32 };
    if flag {
        let _c = Tok { id: 3i32 };
        defer { print("9"); }
        return 10i32;
    }
    let _d = Tok { id: 4i32 };
    20i32
}
@export
pub fn main() uses { Console } {
    {
        let _x = Tok { id: 1i32 };
        {
            let _x = Tok { id: 2i32 };
        }
        print("8");
    }
    let _ = early(true);
    let _ = early(false);
}
"#;
    assert_all_engines_stdout("lifo_early_ret", src, "2819321421");
}

#[test]
fn try_error_partial_struct_init_and_labeled_break_continue() {
    let src = r#"
trait Drop { fn drop(mut self); }
struct Tok { id: i32 }
impl Drop for Tok {
    fn drop(mut self) uses { Console } {
        print("{self.id}");
    }
}
struct Trio { a: Tok, b: Tok, c: Tok }
fn mk(id: i32) -> Tok { Tok { id } }
fn fail(code: i32) -> Result<Tok, i32> { Err(code) }
fn try_in_struct() -> Result<i32, i32> uses { Console } {
    let _pre = mk(1i32);
    let t = Trio {
        a: mk(2i32),
        b: fail(9i32)?,
        c: mk(3i32),
    };
    Ok(t.a.id)
}
fn loop_exits() -> Tok uses { Console } {
    let mut i = 0i32;
    while i < 0i32 {
        let _never = mk(9i32);
        i += 1i32;
    }
    'outer: loop {
        let _o = mk(4i32);
        let mut j = 0i32;
        while j < 3i32 {
            let _w = mk(5i32);
            if j == 0i32 {
                j += 1i32;
                continue;
            }
            let keep = mk(6i32);
            break 'outer keep;
        }
        break 'outer mk(8i32);
    }
}
@export
pub fn main() uses { Console } {
    let _ = try_in_struct();
    let kept = loop_exits();
    print("7");
    let _ = kept;
}
"#;
    // try_in_struct: a(2), _pre(1) -> "21";
    // loop_exits: j=0 continue drops _w(5), j=1 break 'outer drops _w(5), _o(4) -> "554";
    // marker "7", kept(6) drops -> "2155476".
    assert_all_engines_stdout("try_and_loops", src, "2155476");
}

#[test]
fn conditional_move_partial_move_and_reinit_across_all_engines() {
    let src = r#"
trait Drop { fn drop(mut self); }
struct Tok { id: i32 }
impl Drop for Tok {
    fn drop(mut self) uses { Console } {
        print("{self.id}");
    }
}
struct Pair { a: Tok, b: Tok }
fn consume(take t: Tok) -> i32 uses { Console } { t.id }
fn cond_move(flag: bool) uses { Console } {
    let t = Tok { id: 1i32 };
    if flag {
        let _ = consume(take t);
    }
}
fn partial_and_reinit() uses { Console } {
    let mut p = Pair { a: Tok { id: 2i32 }, b: Tok { id: 3i32 } };
    let _ = consume(take p.a);
    p.a = Tok { id: 4i32 };
}
fn partial_only_b() uses { Console } {
    let p = Pair { a: Tok { id: 5i32 }, b: Tok { id: 6i32 } };
    let _ = consume(take p.a);
}
@export
pub fn main() uses { Console } {
    cond_move(true);
    cond_move(false);
    partial_and_reinit();
    partial_only_b();
}
"#;
    assert_all_engines_stdout("cond_partial_reinit", src, "1123456");

    let self_overwrite = r#"
trait Drop { fn drop(mut self); }
struct Tok { id: i32 }
impl Drop for Tok { fn drop(mut self) {} }
fn pass_through(take t: Tok) -> Tok { t }
pub fn f() {
    let mut x = Tok { id: 7i32 };
    x = pass_through(take x);
    let _ = x;
}
"#;
    let res = compile_to_mir_for_target_with_edition(
        "self_overwrite_e0407",
        self_overwrite,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    );
    assert!(
        res.is_err_and(|ds| ds.iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E0407"))),
        "expected E0407 on x = pass_through(take x)"
    );
}

#[test]
fn containers_with_string_and_user_drop_under_asan() {
    let src = r#"
trait Drop { fn drop(mut self); }
struct Row {
    id: i32,
    label: String,
}
impl Drop for Row {
    fn drop(mut self) uses { Console } {
        print("{self.id}");
    }
}
@export
pub fn main() uses { Console } {
    {
        let mut tbl = table.<Row>.with_capacity(4u32);
        let _ = tbl.insert(Row { id: 1i32, label: String.from("alpha_heap_string_1") });
        let _ = tbl.insert(Row { id: 2i32, label: String.from("beta_heap_string_2") });
    }
    print(",");
    {
        let mut cols = columns.<Row>.with_capacity(4u32);
        cols.push(Row { id: 3i32, label: String.from("gamma_heap_string_3") });
        cols.push(Row { id: 4i32, label: String.from("delta_heap_string_4") });
    }
    print(",");
    {
        let _arr = [
            Row { id: 5i32, label: String.from("arr_heap_5") },
            Row { id: 6i32, label: String.from("arr_heap_6") },
        ];
    }
}
"#;
    assert_all_engines_stdout("containers_string_drop", src, "12,34,65");
}

#[test]
fn vec_and_map_with_user_drop_elements() {
    let src = r#"
trait Drop { fn drop(mut self); }
struct Tok { id: i32 }
impl Drop for Tok {
    fn drop(mut self) uses { Console } {
        print("{self.id}");
    }
}
@export
pub fn main() uses { Console } {
    {
        let mut xs: Vec<Tok> = Vec.new();
        xs.push(Tok { id: 1i32 });
        xs.push(Tok { id: 2i32 });
        let _ = xs.pop();
    }
    print(",");
    {
        let mut m: Map<i32, Tok> = Map.new();
        m.insert(10i32, Tok { id: 3i32 });
        m.insert(20i32, Tok { id: 4i32 });
        let _ = m.remove(10i32);
    }
}
"#;
    assert_all_engines_stdout("vec_and_map_user_drop", src, "21,34");
}

#[test]
fn enum_overwrite_shared_and_outer_before_inner_drop_order() {
    let src = r#"
trait Drop { fn drop(mut self); }
struct Inner { id: i32 }
impl Drop for Inner {
    fn drop(mut self) uses { Console } {
        print("{self.id}");
    }
}
struct Outer { id: i32, a: Inner, b: Inner }
impl Drop for Outer {
    fn drop(mut self) uses { Console } {
        print("{self.id}");
    }
}
enum Holder { Empty, Full(Inner) }
@export
pub fn main() uses { Console } {
    {
        let _o = Outer { id: 1i32, a: Inner { id: 2i32 }, b: Inner { id: 3i32 } };
    }
    print(",");
    {
        let mut h = Holder.Full(Inner { id: 4i32 });
        h = Holder.Empty;
        let _ = h;
    }
    print(",");
    {
        let s1 = Shared.new(Inner { id: 5i32 });
        {
            let _s2 = s1.clone();
        }
        print("x");
    }
}
"#;
    assert_all_engines_stdout("outer_enum_shared", src, "132,4,x5");
}

#[test]
fn generic_wrapper_drops_only_when_inner_has_drop() {
    let src = r#"
trait Drop { fn drop(mut self); }
struct Tok { id: i32 }
impl Drop for Tok {
    fn drop(mut self) uses { Console } {
        print("{self.id}");
    }
}
struct Boxed<T> { val: T }
@export
pub fn main() uses { Console } {
    let b_i32 = Boxed { val: 42i32 };
    print("{b_i32.val}:");
    let _b_tok = Boxed { val: Tok { id: 7i32 } };
}
"#;
    assert_all_engines_stdout("generic_wrapper", src, "42:7");
}

#[test]
fn zero_cost_plain_llvm_ir_has_no_drop_glue_or_alloc() {
    let src = r#"
@copy
struct Vec2i { x: i32, y: i32 }
@export
pub fn main() -> i32 {
    let v = Vec2i { x: 20i32, y: 22i32 };
    v.x + v.y
}
"#;
    let mir = compile_mir("zero_cost_plain", src, PointerWidth::W64);
    assert!(mir.user_drops.is_empty());
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(&mir, &opts).expect("emit native IR");
    assert!(!emitted.llvm_ir.contains("__slime_user_drop_"));
    assert!(!emitted.llvm_ir.contains("__slime_alloc"));
}

#[test]
fn vm_trap_unwinds_assert_div_zero_and_bounds_cleanups() {
    let driver = r#"
trait Drop { fn drop(mut self); }
struct Tok { id: i32 }
impl Drop for Tok {
    fn drop(mut self) uses { Console } {
        print("{self.id}");
    }
}
fn trap_assert() -> i32 uses { Console } {
    let _g = Tok { id: 3i32 };
    assert false;
    0i32
}
fn mid_assert() -> i32 uses { Console } {
    let _g = Tok { id: 2i32 };
    trap_assert()
}
fn run_assert() -> i32 uses { Console } {
    let _g = Tok { id: 1i32 };
    mid_assert()
}
fn trap_div_zero(z: i32) -> i32 uses { Console } {
    let _g = Tok { id: 5i32 };
    10i32 / z
}
fn run_div_zero() -> i32 uses { Console } {
    let _g = Tok { id: 4i32 };
    trap_div_zero(0i32)
}
fn trap_bounds(idx: usize) -> i32 uses { Console } {
    let _g = Tok { id: 7i32 };
    let a = [10i32, 20i32];
    a[idx]
}
fn run_bounds() -> i32 uses { Console } {
    let _g = Tok { id: 6i32 };
    trap_bounds(9usize)
}
"#;
    let dmir = compile_mir("vm_trap_driver", driver, PointerWidth::W64);
    let mut mismatches = Vec::new();
    for (entry, expected) in [
        ("run_assert", "321"),
        ("run_div_zero", "54"),
        ("run_bounds", "76"),
    ] {
        let mut vm = Vm::new(&dmir);
        let res = vm.call_by_name(entry, vec![]);
        assert!(res.is_err(), "{entry} should trap");
        let got = vm.take_stdout();
        if got != expected {
            mismatches.push((entry, expected, got));
        }
    }
    assert!(
        mismatches.is_empty(),
        "LIFO trap cleanup mismatches: {mismatches:?}"
    );
}

#[test]
fn vm_partial_move_trap_must_not_double_drop() {
    let src = r#"
trait Drop { fn drop(mut self); }
struct Tok { id: i32 }
impl Drop for Tok {
    fn drop(mut self) uses { Console } {
        print("{self.id}");
    }
}
struct Outer { a: Tok, b: Tok }
fn trap_after_take(take t: Tok) -> i32 uses { Console } {
    let _ = t;
    assert false;
    0i32
}
fn run_partial() -> i32 uses { Console } {
    let o = Outer { a: Tok { id: 1i32 }, b: Tok { id: 2i32 } };
    trap_after_take(take o.a)
}
"#;
    let mir = compile_mir("vm_partial_trap", src, PointerWidth::W64);
    let mut vm = Vm::new(&mir);
    let res = vm.call_by_name("run_partial", vec![]);
    assert!(res.is_err(), "run_partial should trap");
    let got = vm.take_stdout();
    assert_eq!(
        got, "12",
        "partial move trap must drop o.a(1) once and o.b(2) once (expected \"12\"), got {got:?}"
    );
}

#[test]
fn full_pipeline_rejects_partial_move_after_move_and_errdefer() {
    let cases = [
        (
            "whole_after_partial_move",
            r#"
trait Drop { fn drop(mut self); }
struct Guard { id: i32 }
impl Drop for Guard { fn drop(mut self) {} }
struct Outer { a: Guard, b: Guard }
fn sink_g(take g: Guard) {}
fn sink_o(take o: Outer) {}
pub fn f() {
    let o = Outer { a: Guard { id: 1i32 }, b: Guard { id: 2i32 } };
    sink_g(take o.a);
    sink_o(take o);
}
"#,
        ),
        (
            "cond_whole_after_partial_move",
            r#"
trait Drop { fn drop(mut self); }
struct Guard { id: i32 }
impl Drop for Guard { fn drop(mut self) {} }
struct Outer { a: Guard, b: Guard }
fn sink_g(take g: Guard) {}
fn sink_o(take o: Outer) {}
pub fn f(cond: bool) {
    let o = Outer { a: Guard { id: 1i32 }, b: Guard { id: 2i32 } };
    if cond { sink_g(take o.a); }
    sink_o(take o);
}
"#,
        ),
        (
            "partial_move_in_errdefer_then_return_whole",
            r#"
trait Drop { fn drop(mut self); }
struct Guard { id: i32 }
impl Drop for Guard { fn drop(mut self) {} }
struct Outer { a: Guard, b: Guard }
fn sink_g(take g: Guard) {}
pub fn f(flag: bool) -> Result<Outer, i32> {
    let o = Outer { a: Guard { id: 1i32 }, b: Guard { id: 2i32 } };
    errdefer { sink_g(take o.a); }
    if flag { return Err(1i32); }
    Ok(o)
}
"#,
        ),
        (
            "enum_shorthand_move_out_of_drop",
            r#"
trait Drop { fn drop(mut self); }
enum Holder { Empty, Full(String) }
impl Drop for Holder { fn drop(mut self) {} }
pub fn f(take h: Holder) -> usize {
    match h {
        .Full(s) => s.len(),
        .Empty => 0usize,
    }
}
"#,
        ),
        (
            "result_nested_drop_destructure",
            r#"
trait Drop { fn drop(mut self); }
struct Owned { tag: String }
impl Drop for Owned { fn drop(mut self) {} }
pub fn f(take r: Result<Owned, i32>) -> usize {
    match r {
        Ok(Owned { tag }) => tag.len(),
        Err(_) => 0usize,
    }
}
"#,
        ),
        (
            "nested_tuple_drop_destructure",
            r#"
trait Drop { fn drop(mut self); }
struct Owned { tag: String }
impl Drop for Owned { fn drop(mut self) {} }
pub fn f() -> usize {
    let pair = (Owned { tag: String.from("hi") }, 7i32);
    let (Owned { tag }, _) = pair;
    tag.len()
}
"#,
        ),
    ];
    let mut accepted = Vec::new();
    for (name, src) in cases {
        let res = compile_to_mir_for_target_with_edition(
            name,
            src,
            BuildProfile::Dev,
            PointerWidth::W64,
            Edition::V05,
        )
        .and_then(|mut m| verify_mir(&mut m));
        if res.is_ok() {
            accepted.push(name);
        }
    }
    assert!(
        accepted.is_empty(),
        "full pipeline unexpectedly ACCEPTED illegal move-out / half-dropped cases: {accepted:?}"
    );
}

#[test]
fn no_alloc_rejects_allocating_destructor() {
    let src = r#"
trait Drop { fn drop(mut self); }
struct AllocDrop { tag: i32 }
impl Drop for AllocDrop {
    fn drop(mut self) {
        let mut xs: Vec<i32> = Vec.new();
        xs.push(self.tag);
    }
}
@no_alloc
pub fn hot() -> i32 {
    let a = AllocDrop { tag: 1i32 };
    a.tag
}
"#;
    let res = compile_to_mir_for_target_with_edition(
        "no_alloc_drop",
        src,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    )
    .and_then(|mut m| verify_mir(&mut m));
    assert!(
        res.is_err(),
        "@no_alloc function dropping an allocating Drop type must fail verification"
    );
}
