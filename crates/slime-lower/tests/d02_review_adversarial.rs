//! Independent blind adversarial end-to-end tests for D02 across check, MIR verify,
//! VM (W64/W32), Cranelift JIT, LLVM native, and freestanding Wasm32.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_diagnostics::FileId;
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target_with_edition, verify_mir, BuildProfile};
use slime_syntax::{parse_with_edition, Edition};
use slime_vm::{Value, Vm};

fn unique_tmp(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime_d02_rev_{label}_{}_{nanos}",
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

fn check_err(src: &str) -> Vec<slime_diagnostics::Diagnostic> {
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    if parsed.diagnostics.has_errors() {
        return parsed.diagnostics.into_vec();
    }
    let hir = slime_hir::lower_module_for_target(
        slime_hir::ModuleId(0),
        &parsed.module,
        PointerWidth::W64,
    );
    if hir.diagnostics.has_errors() {
        return hir.diagnostics.into_vec();
    }
    let checked = slime_check::check_module_for_target(&hir, PointerWidth::W64);
    if checked.diagnostics.has_errors() {
        return checked.diagnostics.into_vec();
    }
    match compile_to_mir_for_target_with_edition(
        "d02_rev_err",
        src,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    ) {
        Ok(mut m) => match verify_mir(&mut m) {
            Ok(()) => Vec::new(),
            Err(d) => d,
        },
        Err(d) => d,
    }
}

fn compile_checked(name: &str, src: &str, width: PointerWidth) -> slime_mir::Module {
    let mut m =
        compile_to_mir_for_target_with_edition(name, src, BuildProfile::Dev, width, Edition::V05)
            .unwrap_or_else(|d| panic!("{name} lower failed: {d:#?}"));
    verify_mir(&mut m).unwrap_or_else(|d| panic!("{name} verify failed: {d:#?}"));
    m
}

fn run_vm_stdout(mir: &slime_mir::Module) -> String {
    let mut vm = Vm::new(mir);
    let ret = vm.call_by_name("main", vec![]).expect("vm run");
    assert_eq!(ret, Value::Unit, "expected unit main");
    vm.stdout().to_owned()
}

fn run_jit_stdout(mir: &slime_mir::Module) -> String {
    let mut session = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit session");
    let _ = session.call_by_name("main", vec![]).expect("jit run");
    session.take_stdout()
}

fn run_native_stdout(mir: &slime_mir::Module) -> String {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit native IR");
    let renamed = emitted
        .llvm_ir
        .replace("define void @main(", "define void @__slime_user_main(");
    let harness =
        "extern void __slime_user_main(void);\nint main(void) { __slime_user_main(); return 0; }\n";
    let dir = unique_tmp("native");
    let bin = dir.join("bin");
    compile_native(&renamed, &bin, &opts, Some(harness)).expect("compile native");
    let out = Command::new(&bin).output().expect("run native");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "native failed: {}",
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
    let script = format!(
        "import {{ readFileSync }} from 'node:fs';\n\
         import {{ loadSlimeWasm }} from '{host}';\n\
         const bytes = readFileSync('{wasm}');\n\
         let out = '';\n\
         const app = await loadSlimeWasm(bytes, {{ onPrint: (s) => {{ out += s; }} }});\n\
         app.call('main');\n\
         process.stdout.write(out);\n",
        host = file_url(&host_mjs_path()),
        wasm = wasm.to_string_lossy().replace('\\', "/"),
    );
    let out = Command::new("node")
        .args(["--input-type=module", "-e", &script])
        .output()
        .expect("run node wasm");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "wasm failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

fn assert_all_engines_stdout(name: &str, src: &str, expected: &str) {
    let mir64 = compile_checked(name, src, PointerWidth::W64);
    let mir32 = compile_checked(&format!("{name}_w32"), src, PointerWidth::W32);
    let vm64 = run_vm_stdout(&mir64);
    let vm32 = run_vm_stdout(&mir32);
    let jit = run_jit_stdout(&mir64);
    let native = run_native_stdout(&mir64);
    let wasm = run_wasm_stdout(&mir32);
    assert_eq!(vm64, expected, "{name} vm64 mismatch");
    assert_eq!(vm32, expected, "{name} vm32 mismatch");
    assert_eq!(jit, expected, "{name} jit mismatch");
    assert_eq!(native, expected, "{name} native mismatch");
    assert_eq!(wasm, expected, "{name} wasm mismatch");
}

#[test]
fn quotes_in_braces_all_engines_parity() {
    let src = r#"
fn pick(ok: bool) -> String {
    "pick={if ok {"yes"} else {"no"}}"
}
fn main() {
    println("hi {"world"}")
    println("hi {\"world\"}")
    println("len={"hello".len()}")
    println(pick(true).as_str())
    println(pick(false).as_str())
    println("colon={if true {"a:b"} else {"c:d"}}")
    println("brace={if true {"{{}}"} else {"x"}}")
    println("raw_b={if true {r"{}"} else {"x"}}")
    println("esc={"a\"b"}")
    println("bs={"a\\"}")
    println("aligned={"hi":>5}")
    println("nested={"a {"b"}"}")
    println("match={match 1 { 1 => "one", _ => "other" }}")
    println("json={\"a\": 1}")
}
"#;
    let expected = concat!(
        "hi world\n",
        "hi world\n",
        "len=5\n",
        "pick=yes\n",
        "pick=no\n",
        "colon=a:b\n",
        "brace={}\n",
        "raw_b={}\n",
        "esc=a\"b\n",
        "bs=a\\\n",
        "aligned=   hi\n",
        "nested=a b\n",
        "match=one\n",
        "json={\"a\": 1}\n",
    );
    assert_all_engines_stdout("quotes_in_braces", src, expected);
}

#[test]
fn to_string_all_widths_bases_and_late_inference() {
    let src = r#"
fn main() {
    println(42.to_string().as_str())
    println(0.to_string().as_str())
    println((-42).to_string().as_str())
    println(0x2a.to_string().as_str())
    println(0b101010.to_string().as_str())
    println(0o52.to_string().as_str())
    println((-128i8).to_string().as_str())
    println(255u8.to_string().as_str())
    println((-32768i16).to_string().as_str())
    println(65535u16.to_string().as_str())
    println((-2147483648i32).to_string().as_str())
    println(4294967295u32.to_string().as_str())
    println((-9223372036854775808i64).to_string().as_str())
    println(18446744073709551615u64.to_string().as_str())
    println(true.to_string().as_str())
    println(false.to_string().as_str())
    println(1.5.to_string().as_str())
    println(0.0.to_string().as_str())
    println((-0.0).to_string().as_str())
    println("v={42.to_string()} len={42.to_string().len()}")
    let n = 4294967296
    let ns = n.to_string()
    let _: u64 = n
    println(ns.as_str())
    let b = 200
    let bs = b.to_string()
    let _: u8 = b
    println(bs.as_str())
}
"#;
    let expected = concat!(
        "42\n0\n-42\n42\n42\n42\n",
        "-128\n255\n-32768\n65535\n-2147483648\n4294967295\n",
        "-9223372036854775808\n18446744073709551615\n",
        "true\nfalse\n1.5\n0\n-0\n",
        "v=42 len=2\n",
        "4294967296\n200\n",
    );
    assert_all_engines_stdout("to_string", src, expected);

    // Precedence: `-42.to_string()` is `-(42.to_string())` and must NOT compile as `(-42).to_string()`.
    let errs = check_err("fn main() { let _ = -42.to_string() }");
    assert!(!errs.is_empty(), "expected type error for -42.to_string()");

    // Argument rejection on literal receiver.
    let errs = check_err("fn main() { let _ = 42.to_string(1) }");
    assert!(!errs.is_empty(), "expected arity error for 42.to_string(1)");

    // E0316 still rejects user inherent impl on builtin inside inline mod std.
    let errs = check_err("mod std { impl i32 { fn evil(self) -> bool { true } } }\nfn main() {}");
    assert!(
        errs.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0316")),
        "expected E0316 for mod std impl i32, got {errs:#?}"
    );
}

#[test]
fn inline_modules_nested_isolation_privacy_pub_use_and_constants() {
    let src = r#"
fn helper() -> i32 { 100 }
mod a {
    fn helper() -> i32 { 1 }
    pub fn get() -> i32 { helper() + 10 }
    pub const BASE: i32 = 5
    pub struct Pt { pub x: i32, pub y: i32 }
    impl Pt {
        pub fn sum(self) -> i32 { self.x + self.y }
    }
    pub enum Flag { On, Off }
    pub mod inner {
        use super.get
        pub fn deep() -> i32 { get() + 1 }
        pub fn id<T>(x: T) -> T { x }
    }
}
mod b {
    fn helper() -> i32 { 2 }
    pub fn get() -> i32 { helper() + 20 }
    pub struct Pt { pub z: i32 }
    impl Pt {
        pub fn sum(self) -> i32 { self.z * 2 }
    }
}
use a.BASE
use a.inner.deep as d
fn main() {
    let pa = a.Pt { x: 3, y: 4 }
    let pb = b.Pt { z: 9 }
    let f = a.Flag.On
    let fv = match f { a.Flag.On => 1, a.Flag.Off => 0 }
    println("{helper()},{a.get()},{b.get()},{BASE},{d()},{a.inner.id(7)},{pa.sum()},{pb.sum()},{fv}")
}
"#;
    assert_all_engines_stdout("inline_mods", src, "100,11,22,5,12,7,7,18,1\n");

    // Privacy: cannot call private helper from outside inline mod.
    let errs = check_err("mod m { fn secret() -> i32 { 1 } }\nfn main() { let _ = m.secret() }");
    assert!(!errs.is_empty(), "private inline mod fn must not be callable");

    // Privacy: cannot import private item via `use m.secret`.
    let errs = check_err("mod m { fn secret() -> i32 { 1 } }\nuse m.secret\nfn main() { let _ = secret() }");
    assert!(!errs.is_empty(), "private inline mod fn must not be importable");

    // Duplicate inline mod -> E0211.
    let errs = check_err("mod m {}\nmod m {}\nfn main() {}");
    assert!(
        errs.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0211")),
        "expected E0211 for duplicate mod, got {errs:#?}"
    );

    // `pub use` re-export from inline module.
    let reexport_src = r#"
mod inner { pub fn val() -> i32 { 42 } }
mod outer { pub use inner.val }
fn main() { println("{outer.val()}") }
"#;
    assert_all_engines_stdout("inline_pub_use", reexport_src, "42\n");
}

#[test]
fn negative_hex_width_runtime_and_pointer_width() {
    let src = r#"
fn id_i8(x: i8) -> i8 { x }
fn id_i16(x: i16) -> i16 { x }
fn id_i32(x: i32) -> i32 { x }
fn id_i64(x: i64) -> i64 { x }
fn id_isize(x: isize) -> isize { x }
fn main() {
    let a = id_i8(-1i8)
    let b = id_i16(-1i16)
    let c = id_i32(-42i32)
    let d = id_i32(-2147483648i32)
    let e = id_i64(-1i64)
    let f = id_i64(-9223372036854775808i64)
    let g = id_isize(-1isize)
    println("{a:x}|{a:X}|{a:b}|{b:x}|{c:x}|{d:x}|{e:x}|{f:x}|{g:x}|{-1:08x}|{-1:>10x}|{-1:<10x}|{42i32:08x}|{0i32:x}")
}
"#;
    let mir64 = compile_checked("neg_hex_w64", src, PointerWidth::W64);
    let mir32 = compile_checked("neg_hex_w32", src, PointerWidth::W32);
    let exp64 = "ff|FF|11111111|ffff|ffffffd6|80000000|ffffffffffffffff|8000000000000000|ffffffffffffffff|ffffffff|  ffffffff|ffffffff  |0000002a|0\n";
    let exp32 = "ff|FF|11111111|ffff|ffffffd6|80000000|ffffffffffffffff|8000000000000000|ffffffff|ffffffff|  ffffffff|ffffffff  |0000002a|0\n";
    assert_eq!(run_vm_stdout(&mir64), exp64);
    assert_eq!(run_jit_stdout(&mir64), exp64);
    assert_eq!(run_native_stdout(&mir64), exp64);
    assert_eq!(run_vm_stdout(&mir32), exp32);
    assert_eq!(run_wasm_stdout(&mir32), exp32);
}

#[test]
fn defer_and_errdefer_semantics_all_engines() {
    let src = r#"
fn push_val(mut log: Vec<i32>, v: i32) { log.push(v) }
fn tail_snapshot(mut log: Vec<i32>) -> i32 {
    let mut x = 10
    defer {
        x = 99
        log.push(x)
    }
    x
}
fn ret_snapshot(mut log: Vec<i32>, early: bool) -> i32 {
    let mut x = 5
    defer {
        log.push(1)
        x = 77
    }
    if early {
        defer log.push(2)
        return x
    }
    log.push(3)
    x
}
fn block_and_loop(mut log: Vec<i32>) {
    log.push(0)
    {
        defer log.push(1)
        log.push(2)
    }
    log.push(3)
    if false {
        defer log.push(999)
    }
    for i in 0..4 {
        defer log.push(100 + i)
        if i == 1 { continue }
        if i == 3 { break }
        log.push(200 + i)
    }
}
fn may_fail(fail: bool) -> Result<i32, i32> {
    if fail { Err(7) } else { Ok(3) }
}
fn mixed(mut log: Vec<i32>, mode: i32) -> Result<i32, i32> {
    defer log.push(1)
    errdefer log.push(2)
    defer log.push(3)
    errdefer log.push(4)
    if mode == 0 {
        let mut v = 10
        errdefer { v = 99 }
        return Ok(v)
    }
    if mode == 1 {
        let mut e = 20
        errdefer { e = 88 }
        return Err(e)
    }
    let _ = may_fail(true)?
    errdefer log.push(999)
    Ok(0)
}
fn dynamic_res(mut log: Vec<i32>, fail: bool) -> Result<i32, i32> {
    errdefer log.push(50)
    defer log.push(60)
    let r = may_fail(fail)
    r
}
fn opt_errdefer(mut log: Vec<i32>, none: bool) -> Option<i32> {
    errdefer log.push(7)
    defer log.push(8)
    if none { None } else { Some(1) }
}
fn nested_closure(mut log: Vec<i32>) -> i32 {
    defer log.push(1)
    let f = |mut l: Vec<i32>| -> i32 {
        defer l.push(2)
        42
    }
    let r = f(mut log)
    log.push(3)
    r
}
fn nested_block_errdefer(mut log: Vec<i32>) -> Result<i32, i32> {
    errdefer log.push(1)
    {
        errdefer log.push(2)
        Err(9)
    }
}
fn dump(log: Vec<i32>) {
    let mut i = 0usize
    while i < log.len() {
        if i > 0 { print(",") }
        print("{log[i]}")
        i += 1usize
    }
    println("")
}
fn main() {
    let mut log: Vec<i32> = Vec.new()
    let t = tail_snapshot(mut log)
    let r = ret_snapshot(mut log, true)
    print("{t},{r}|")
    dump(log)

    let mut l2: Vec<i32> = Vec.new()
    block_and_loop(mut l2)
    dump(l2)

    let mut l3: Vec<i32> = Vec.new()
    let _ = mixed(mut l3, 0)
    dump(l3)

    let mut l4: Vec<i32> = Vec.new()
    let m1 = mixed(mut l4, 1)
    print("{match m1 { Err(e) => e, Ok(v) => v }}|")
    dump(l4)

    let mut l5: Vec<i32> = Vec.new()
    let _ = mixed(mut l5, 2)
    dump(l5)

    let mut l6: Vec<i32> = Vec.new()
    let _ = dynamic_res(mut l6, false)
    let _ = dynamic_res(mut l6, true)
    dump(l6)

    let mut l7: Vec<i32> = Vec.new()
    let _ = opt_errdefer(mut l7, false)
    let _ = opt_errdefer(mut l7, true)
    dump(l7)

    let mut l8: Vec<i32> = Vec.new()
    let _ = nested_closure(mut l8)
    dump(l8)

    let mut l9: Vec<i32> = Vec.new()
    let _ = nested_block_errdefer(mut l9)
    dump(l9)
}
"#;
    let expected = concat!(
        "10,5|99,2,1\n",
        "0,2,1,3,200,100,101,202,102,103\n",
        "3,1\n",
        "20|4,3,2,1\n",
        "4,3,2,1\n",
        "60,60,50\n",
        "8,8,7\n",
        "2,3,1\n",
        "2,1\n",
    );
    assert_all_engines_stdout("defer_errdefer", src, expected);
}

#[test]
fn defer_and_errdefer_loop_writeback_and_trap() {
    // Verify `defer` inside `for mut` preserves writeback on break/continue.
    let src = r#"
fn main() {
    let mut xs = [1, 2, 3]
    let mut seen = 0
    for mut x in xs {
        defer { seen += 1 }
        x = x * 10
        if x == 20 { break }
    }
    println("{xs[0]},{xs[1]},{xs[2]},{seen}")
}
"#;
    assert_all_engines_stdout("defer_for_mut", src, "10,20,3,2\n");

    // Verify `defer { assert false }` still traps cleanly and verifies MIR.
    let trap_src = r#"
fn main() {
    defer { println("after_trap") }
    defer { assert false }
}
"#;
    let mir = compile_checked("defer_trap", trap_src, PointerWidth::W64);
    let mut vm = Vm::new(&mir);
    let err = vm.call_by_name("main", vec![]);
    assert!(err.is_err(), "expected trap from defer assert false, got {err:?}");
    assert!(
        !vm.stdout().contains("after_trap"),
        "later defer must not overwrite trap terminator"
    );
}

#[test]
fn defer_and_errdefer_negative_controls_and_closure_test_leak() {
    let cases = [
        ("errdefer_in_i32_fn", "fn f() -> i32 { errdefer { let _ = 1 }; 0 }"),
        ("errdefer_in_unit_fn", "fn f() { errdefer { let _ = 1 } }"),
        ("return_in_defer", "fn f() -> i32 { defer { return 1 }; 0 }"),
        ("break_in_defer", "fn f() { loop { defer { break }; break } }"),
        ("continue_in_defer", "fn f() { loop { defer { continue }; break } }"),
        ("try_in_defer", "fn g() -> Result<i32, i32> { Ok(1) }\nfn f() -> Result<i32, i32> { defer { let _ = g()? }; Ok(0) }"),
        ("return_in_errdefer", "fn f() -> Result<i32, i32> { errdefer { return Err(1) }; Ok(0) }"),
        ("defer_use_after_move", "fn f() -> String { let mut s = String.from(\"a\"); defer { s.push_str(\"b\") }; s }"),
        ("defer_invalidate_returned_view", "fn f(mut s: String) -> str from s { defer { s.clear() }; s.as_str() }"),
        (
            "errdefer_in_non_result_closure_inside_test",
            "test \"t\" { let c = || -> i32 { errdefer { let _ = 1 }; 0 }; assert c() == 0 }",
        ),
    ];
    for (name, src) in cases {
        let errs = check_err(src);
        assert!(
            !errs.is_empty(),
            "negative control `{name}` unexpectedly passed:\n{src}"
        );
    }
}

#[test]
fn number_inference_precision_conflicts_and_ambiguity() {
    let src = r#"
fn take_u16(n: u16) -> u16 { n }
fn main() {
    let a: u8 = 255
    let b: i8 = -128
    let c = take_u16(500)
    let d: f64 = 0.1
    let e: f32 = 0.1
    let v: Vec<u8> = [1, 2, 255]
    let w: Vec<u16> = [1, 500, 65535]
    let shift = 1u64 << 40
    println("{a},{b},{c},{d == 0.1f64},{e == 0.1f32},{v[2]},{w[2]},{shift}")
}
"#;
    assert_all_engines_stdout(
        "num_infer",
        src,
        "255,-128,500,true,true,255,65535,1099511627776\n",
    );

    // W32 vs W64 usize range check.
    let usize_src = "fn main() { let x: usize = 4294967296; let _ = x }";
    let w64 = compile_to_mir_for_target_with_edition(
        "usize_w64",
        usize_src,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    );
    assert!(w64.is_ok(), "4294967296 fits usize on W64: {:?}", w64.err());
    let w32 = compile_to_mir_for_target_with_edition(
        "usize_w32",
        usize_src,
        BuildProfile::Dev,
        PointerWidth::W32,
        Edition::V05,
    );
    assert!(w32.is_err(), "4294967296 must fail usize on W32");

    // Range and conflict errors.
    for (name, bad) in [
        ("i8_neg_overflow", "fn main() { let _x: i8 = -129 }"),
        ("i8_pos_overflow", "fn main() { let _x: i8 = 128 }"),
        ("u8_neg", "fn main() { let _x: u8 = -1 }"),
        ("u8_overflow", "fn main() { let _x: u8 = 256 }"),
        ("conflict", "fn main() { let x = 42; let _a: i32 = x; let _b: i64 = x }"),
        ("int_as_float", "fn main() { let _x: f64 = 42 }"),
        ("float_as_int", "fn main() { let _x: i32 = 1.5 }"),
    ] {
        let errs = check_err(bad);
        assert!(!errs.is_empty(), "expected error for `{name}`: {bad}");
    }
}

#[test]
fn extra_adversarial_linear_errdefer_and_option_none_and_format_braces() {
    // 1. Linear resource moved BEFORE `?` while `errdefer` also consumes it -> must reject double-consume!
    let linear_double = r#"
@linear struct Tok { id: i32 }
fn close(take t: Tok) { let _ = t.id }
fn step() -> Result<i32, i32> { Err(1) }
fn run() -> Result<i32, i32> {
    let t = Tok { id: 7 }
    errdefer close(take t)
    close(take t)
    let _ = step()?
    Ok(0)
}
"#;
    let errs = check_err(linear_double);
    assert!(
        !errs.is_empty(),
        "errdefer consuming linear resource already moved before `?` must be rejected"
    );

    // 2. Defer referencing a std method used nowhere else must load that method.
    let defer_std = r#"
fn main() {
    defer { println("hi".to_uppercase().as_str()) }
}
"#;
    assert_all_engines_stdout("defer_std_only", defer_std, "HI\n");

    // 3. `nested_escaped_literal_braces` runtime meaning before and after formatting.
    let orig = r#"fn main() { println("out={"{{x}}"}") }"#;
    let formatted = slime_syntax::format_source_with_edition(orig, Edition::V05).expect("fmt");
    assert_all_engines_stdout("nested_esc_orig", orig, "out={x}\n");
    assert_all_engines_stdout("nested_esc_fmt", &formatted, "out={x}\n");

    // 4. `errdefer` inside `Option`-returning fn returning bare `None` (no payload).
    let opt_none = r#"
fn go(mut log: Vec<i32>) -> Option<i32> {
    errdefer log.push(42)
    return None
}
fn main() {
    let mut log: Vec<i32> = Vec.new()
    let _ = go(mut log)
    println("{log.len()}")
}
"#;
    assert_all_engines_stdout("opt_none_errdefer", opt_none, "1\n");

    // 5. `defer` inside `test` block with `errdefer` — `test` cannot return error, verify behavior.
    // 6. `defer` with `if` inside `match` arm.
    let match_defer = r#"
fn f(x: i32, mut log: Vec<i32>) -> i32 {
    defer log.push(1)
    match x {
        1 => {
            defer log.push(2)
            return 10
        }
        _ => {
            defer log.push(3)
            20
        }
    }
}
fn main() {
    let mut l: Vec<i32> = Vec.new()
    let a = f(1, mut l)
    let b = f(2, mut l)
    println("{a},{b}|{l[0]},{l[1]},{l[2]},{l[3]}")
}
"#;
    assert_all_engines_stdout("match_defer", match_defer, "10,20|2,1,3,1\n");

    // 7. `Option` `?` with `errdefer` registered BEFORE `defer` runs LIFO (`8,7`).
    let opt_q = r#"
fn none_fn() -> Option<i32> { None }
fn go(mut log: Vec<i32>) -> Option<i32> {
    errdefer log.push(7)
    defer log.push(8)
    let _ = none_fn()?
    Some(1)
}
fn main() {
    let mut log: Vec<i32> = Vec.new()
    let _ = go(mut log)
    println("{log[0]},{log[1]}")
}
"#;
    assert_all_engines_stdout("opt_q_errdefer", opt_q, "8,7\n");

    // 8. Standalone inline `mod` with `pub fn` must NOT drop private `fn main()` from native IR.
    let inline_main_src = r#"
mod a { pub fn get() -> i32 { 11 } }
fn main() { println("{a.get()}") }
"#;
    assert_all_engines_stdout("inline_private_main", inline_main_src, "11\n");

    // 9. `pub use` re-export from inline module.
    let reexport_src = r#"
mod inner { pub fn val() -> i32 { 42 } }
mod outer { pub use inner.val }
fn main() { println("{outer.val()}") }
"#;
    assert_all_engines_stdout("inline_pub_use", reexport_src, "42\n");

    // 10. `defer` and `return` inside `for mut` run writeback before returning/observing `xs`.
    let for_ret = r#"
fn run(mut xs: [i32; 3], mut seen: Vec<i32>) -> [i32; 3] {
    for mut x in xs {
        defer { seen.push(xs[0]) }
        x = 99
        return xs
    }
    xs
}
fn main() {
    let mut seen: Vec<i32> = Vec.new()
    let out = run(mut [1, 2, 3], mut seen)
    println("{out[0]}|{seen[0]}")
}
"#;
    assert_all_engines_stdout("for_mut_ret_writeback", for_ret, "99|99\n");
}
