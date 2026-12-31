//! D02 everyday syntax regression suite and baseline probes.
use slime_check::{check_module_for_target, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession};
use slime_diagnostics::FileId;
use slime_hir::{lower_module_for_target, ModuleId};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target_with_edition, verify_mir, BuildProfile};
use slime_syntax::{format_source_with_edition, parse_with_edition, Edition};
use slime_vm::{Value, Vm};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn compile_v05(name: &str, src: &str) -> Result<slime_mir::Module, String> {
    let mut mir = compile_to_mir_for_target_with_edition(
        name,
        src,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    )
    .map_err(|diags| {
        diags
            .iter()
            .map(|d| format!("{}: {}", d.code.as_ref().map_or("?", |c| c.as_str()), d.message))
            .collect::<Vec<_>>()
            .join("; ")
    })?;
    verify_mir(&mut mir).map_err(|e| format!("MIR verify: {e:?}"))?;
    Ok(mir)
}

fn check_v05(src: &str) -> Result<(), String> {
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    if parsed.diagnostics.has_errors() {
        return Err(format!("parse: {:?}", parsed.diagnostics.into_vec()));
    }
    let hir = lower_module_for_target(ModuleId(0), &parsed.module, PointerWidth::W64);
    if hir.diagnostics.has_errors() {
        return Err(format!("hir: {:?}", hir.diagnostics.into_vec()));
    }
    let checked = check_module_for_target(&hir, PointerWidth::W64);
    if checked.diagnostics.has_errors() {
        return Err(format!("check: {:?}", checked.diagnostics.into_vec()));
    }
    Ok(())
}

fn capture_print(src: &str, entry: &str) -> Result<String, String> {
    let mir = compile_v05("d02_probe", src)?;
    let mut vm = Vm::new(&mir);
    let _ = vm.call_by_name(entry, vec![]).map_err(|e| format!("vm: {e:?}"))?;
    Ok(vm.stdout().to_owned())
}

#[test]
fn d02_passing_controls() {
    // 1. Escaped quote inside interpolation (already works or control)
    let escaped = r#"
pub fn run() -> String {
    let x = "ok"
    "val={x}"
}
"#;
    let mir = compile_v05("ctrl_interp", escaped).expect("basic interpolation control");
    let _ = Vm::new(&mir).call_by_name("run", vec![]).expect("run ctrl_interp");

    // 2. Suffixed 42i32.to_string() with explicit `use std.str.*`
    let str_ctrl = r#"
use std.str.*
pub fn run() -> String {
    42i32.to_string()
}
"#;
    let mir = compile_v05("ctrl_to_string", str_ctrl).expect("42i32.to_string() control");
    let _ = Vm::new(&mir).call_by_name("run", vec![]).expect("run ctrl_to_string");

    // 3. JSON literal in V05 string
    let json_ctrl = r#"
pub fn run() -> String {
    "{\"a\": 1}"
}
"#;
    let mir = compile_v05("ctrl_json", json_ctrl).expect("JSON literal control");
    let _ = Vm::new(&mir).call_by_name("run", vec![]).expect("run ctrl_json");
}

#[test]
fn d02_quotes_inside_format_braces() {
    let src = r#"
fn pick(a: str, b: str, flag: bool) -> str from a, b {
    if flag { a } else { b }
}
pub fn run() -> String {
    let mut out = String.new()
    let s1 = "hello {"world"}"
    let s2 = "pick={pick("yes", "no", true)}"
    let s3 = "nested={if false { "a" } else { "b:c" }}"
    let s4 = "escaped={pick(\"x\", \"y\", false)}"
    out.push_str(s1.as_str())
    out.push_str("|")
    out.push_str(s2.as_str())
    out.push_str("|")
    out.push_str(s3.as_str())
    out.push_str("|")
    out.push_str(s4.as_str())
    out
}
"#;
    let formatted = format_source_with_edition(src, Edition::V05).expect("format quotes in interp");
    assert_eq!(
        format_source_with_edition(&formatted, Edition::V05).expect("format idempotent"),
        formatted
    );
    let mir = compile_v05("d02_quotes", src).expect("compile quotes inside {}");
    let out = capture_print(
        &format!("{src}\npub fn main() {{ println(run().as_str()) }}"),
        "main",
    )
    .expect("run quotes inside {}");
    assert_eq!(out.trim_end(), "hello world|pick=yes|nested=b:c|escaped=y");
    let _ = mir;
}

#[test]
fn d02_literal_to_string_without_suffix_or_import() {
    let src = r#"
pub fn main() {
    println(42.to_string().as_str())
    println((-42).to_string().as_str())
    println((1.5).to_string().as_str())
    println(true.to_string().as_str())
    println("{42.to_string()}")
}
"#;
    let out = capture_print(src, "main").expect("42.to_string() without import");
    assert_eq!(out, "42\n-42\n1.5\ntrue\n42\n");
}

#[test]
fn d02_standalone_inline_modules() {
    let src = r#"
mod math {
    pub const BASE: i32 = 10
    pub fn add(a: i32, b: i32) -> i32 {
        a + b + BASE
    }
    pub mod inner {
        pub fn twice(x: i32) -> i32 {
            x * 2
        }
    }
}
pub fn run() -> i32 {
    math.add(3, math.inner.twice(4))
}
"#;
    let mir = compile_v05("d02_inline_mod", src).expect("standalone inline mod");
    assert_eq!(
        Vm::new(&mir).call_by_name("run", vec![]),
        Ok(Value::I32(21))
    );
}

#[test]
fn d02_negative_hex_width() {
    let src = r#"
pub fn main() {
    let a: i8 = -1i8
    let b: i16 = -1i16
    let c: i32 = -1i32
    let d: i64 = -1i64
    let e: i32 = -42i32
    println("{a:x}")
    println("{b:x}")
    println("{c:x}")
    println("{d:x}")
    println("{e:08x}")
    println("{-1:x}")
    println("{-1i8:04x}")
    println("{-1i32:010x}")
    println("{-42i32:X}")
}
"#;
    let out = capture_print(src, "main").expect("negative hex width");
    assert_eq!(
        out,
        "ff\nffff\nffffffff\nffffffffffffffff\nffffffd6\nffffffff\n00ff\n00ffffffff\nFFFFFFD6\n"
    );
}

#[test]
fn d02_defer_and_errdefer() {
    let src = r#"
pub fn test_defer_order() -> String {
    let mut log = String.new()
    {
        defer log.push_str("1")
        defer log.push_str("2")
        log.push_str("body")
    }
    log
}
pub fn test_errdefer(fail: bool) -> String {
    let mut log = String.new()
    let _ = helper(fail, mut log)
    log
}
fn maybe_fail(fail: bool) -> Result<i32, str> {
    if fail { Err("boom") } else { Ok(7) }
}
fn helper(fail: bool, mut log: String) -> Result<i32, str> {
    defer log.push_str("D1")
    errdefer log.push_str("E1")
    defer log.push_str("D2")
    let _v = maybe_fail(fail)?
    errdefer log.push_str("E2")
    Ok(1)
}
"#;
    let mir = compile_v05("d02_defer", src).expect("defer/errdefer compile");
    let _ = mir;
    let out = capture_print(
        &format!(
            "{src}\npub fn main() {{ println(test_defer_order().as_str()); println(test_errdefer(false).as_str()); println(test_errdefer(true).as_str()) }}"
        ),
        "main",
    )
    .expect("run defer/errdefer");
    assert_eq!(out, "body21\nD2D1\nD2E1D1\n");
}

#[test]
fn d02_quotes_edge_cases_and_v04_compat() {
    let v05_src = r#"
fn pick(a: str, b: str, flag: bool) -> str from a, b {
    if flag { a } else { b }
}
pub fn main() {
    println("empty={""}")
    println("inner_esc={"a\"b"}")
    println("inner_bs={"a\\b"}")
    println("inner_uni={"\u{41}"}")
    println("char_q={'\"'}|char_b={'}'}|char_s={'\''}")
    println("outer={"inner {pick("x", "y", true)}"}")
    println("brace_in={"a{{b}}c"}")
    println("after_nl\n{"world"}")
    println("utf8=猫{pick("犬", "鳥", false)}")
    println("json={{\"k\": 1}} {pick("ok", "no", true)}")
    println("spec={"a:b":>5}")
    println("json_only={\"a\": 1}")
}
"#;
    let formatted = format_source_with_edition(v05_src, Edition::V05).expect("format v05 edge cases");
    assert_eq!(
        format_source_with_edition(&formatted, Edition::V05).expect("idempotent v05 format"),
        formatted
    );
    let out = capture_print(v05_src, "main").expect("run v05 quotes edge cases");
    assert_eq!(
        out,
        "empty=\ninner_esc=a\"b\ninner_bs=a\\b\ninner_uni=A\nchar_q=\"|char_b=}|char_s='\nouter=inner x\nbrace_in=a{b}c\nafter_nl\nworld\nutf8=猫鳥\njson={\"k\": 1} ok\nspec=  a:b\njson_only={\"a\": 1}\n"
    );

    // V04 must keep braces completely literal and unaffected.
    let v04_parsed = parse_with_edition(FileId(0), "pub fn s() -> str { \"hello {world}\" }", Edition::V04);
    assert!(!v04_parsed.diagnostics.has_errors(), "{:?}", v04_parsed.diagnostics);
    let v04_bad = parse_with_edition(FileId(0), "pub fn s() -> str { \"hello {\"world\"}\" }", Edition::V04);
    assert!(v04_bad.diagnostics.has_errors(), "V04 must not enable unescaped quotes inside braces");

    // Malformed V05 format strings must diagnose cleanly without panicking.
    for bad in [
        "pub fn f() -> String { \"hello {\" }",
        "pub fn f() -> String { \"hello {\"unterminated}\" }",
        "pub fn f() -> String { \"hello {pick(\"a\", +)}\" }",
        "pub fn f() -> String { \"hello {1 + }\" }",
    ] {
        let parsed = parse_with_edition(FileId(0), bad, Edition::V05);
        assert!(parsed.diagnostics.has_errors(), "expected error for: {bad}");
    }
}

#[test]
fn d02_to_string_edge_cases() {
    let src = r#"
use std.str.*
pub fn main() {
    let x = 42
    let s1 = x.to_string()
    let y: u64 = x
    let f = 1.5
    let s2 = f.to_string()
    let g: f64 = f
    let big = 4294967296
    let s3 = big.to_string()
    let big_i64: i64 = big
    let mn: i64 = -9223372036854775808i64
    let umx: u64 = 18446744073709551615u64
    println("{s1}:{y}:{s2}:{g}:{s3}:{big_i64}")
    println(mn.to_string().as_str())
    println(umx.to_string().as_str())
    println((-128i8).to_string().as_str())
    println(false.to_string().as_str())
}
"#;
    let out = capture_print(src, "main").expect("to_string edge cases");
    assert_eq!(
        out,
        "42:42:1.5:1.5:4294967296:4294967296\n-9223372036854775808\n18446744073709551615\n-128\nfalse\n"
    );
    assert!(check_v05("pub fn f() -> String { 42.to_string(1) }").is_err());
    assert!(check_v05("pub fn f() -> i32 { -42.to_string() }").is_err());
}

#[test]
fn d02_inline_modules_privacy_imports_and_collisions() {
    let src = r#"
use std.str.*
mod a {
    pub struct Point {
        pub x: i32,
        pub y: i32,
    }
    impl Point {
        pub fn sum(self) -> i32 { self.x + self.y }
    }
    fn secret() -> i32 { 7 }
    pub fn val() -> i32 { secret() }
    mod hidden {
        pub fn code() -> i32 { 99 }
    }
    pub fn via_hidden() -> i32 { hidden.code() }
}
mod b {
    use super.a.val as a_val
    use std.str.*
    pub fn val() -> i32 { a_val() + 1 }
    pub fn label() -> String { val().to_string() }
}
pub fn val() -> i32 { 100 }
pub fn main() {
    let p: a.Point = a.Point { x: 2, y: 3 }
    println("{val()}:{a.val()}:{b.val()}:{p.sum()}:{a.via_hidden()}:{b.label()}")
}
"#;
    let formatted = format_source_with_edition(src, Edition::V05).expect("format inline mod");
    assert_eq!(
        format_source_with_edition(&formatted, Edition::V05).expect("idempotent inline mod"),
        formatted
    );
    let out = capture_print(src, "main").expect("inline mod full");
    assert_eq!(out, "100:7:8:5:99:8\n");

    // Private item / private nested module must not leak.
    assert!(compile_v05("priv_fn", "mod a { fn secret() -> i32 { 1 } }\npub fn f() -> i32 { a.secret() }").is_err());
    assert!(compile_v05("priv_mod", "mod a { mod h { pub fn x() -> i32 { 1 } } }\npub fn f() -> i32 { a.h.x() }").is_err());
    assert!(compile_v05("dup_mod", "mod a { pub fn x() -> i32 { 1 } }\nmod a { pub fn y() -> i32 { 2 } }").is_err());
}

#[test]
fn d02_negative_hex_width_edges_and_rejections() {
    let src = r#"
pub fn main() {
    println("{-1i8:X}:{-1i8:b}")
    println("{-1i16:06x}:{-32768i16:x}")
    println("{-128i8:x}:{-2147483648i32:x}:{-9223372036854775808i64:x}")
    println("[{-42i32:>10x}][{-42i32:<10x}][{-42i32:^10x}]")
}
"#;
    let out = capture_print(src, "main").expect("negative hex edges");
    assert_eq!(
        out,
        "FF:11111111\n00ffff:8000\n80:80000000:8000000000000000\n[  ffffffd6][ffffffd6  ][ ffffffd6 ]\n"
    );
    assert!(compile_v05("bad_neg_w", "pub fn f() -> String { \"{42:-8x}\" }").is_err());
    assert!(compile_v05("bad_plus_x", "pub fn f() -> String { \"{-1i32:+x}\" }").is_err());
    assert!(compile_v05("bad_zero_x", "pub fn f() -> String { \"{-1i32:0x}\" }").is_err());
}

#[test]
fn d02_defer_and_errdefer_control_flow_and_diagnostics() {
    let src = r#"
fn tail_snapshot() -> i32 {
    let mut x = 10
    defer { x = 99 }
    x
}
fn ret_snapshot() -> i32 {
    let mut x = 5
    {
        defer { x = 88 }
        return x
    }
}
fn loop_defers(mut log: String) {
    defer log.push_str("FN")
    let mut i = 0
    while i < 4 {
        defer log.push_str("L")
        i += 1
        if i == 2 {
            defer log.push_str("C")
            continue
        }
        if i == 3 {
            defer log.push_str("B")
            break
        }
        log.push_str("X")
    }
}
fn for_defers(mut log: String) {
    for i in 0..4 {
        defer log.push_str("F")
        if i == 1 {
            defer log.push_str("C")
            continue
        }
        if i == 2 {
            defer log.push_str("B")
            break
        }
        log.push_str("X")
    }
}
fn opt_errdefer(some: bool, mut log: String) -> Option<i32> {
    defer log.push_str("D")
    errdefer log.push_str("E")
    if some { Some(1) } else { None }
}
fn tail_res_errdefer(ok: bool, mut log: String) -> Result<String, String> {
    defer log.push_str("D")
    errdefer log.push_str("E")
    if ok { Ok(String.from("good")) } else { Err(String.from("bad")) }
}
fn ret_res_errdefer(ok: bool, mut log: String) -> Result<i32, str> {
    defer log.push_str("D")
    errdefer log.push_str("E")
    if ok { return Ok(1) }
    return Err("no")
}
fn nested_loop_and_closure() -> String {
    let mut log = String.new()
    let f = || {
        defer {
            let mut k = 0
            loop {
                k += 1
                if k == 1 { break }
            }
            log.push_str("CL")
        }
        return 1
    }
    let _ = f()
    log
}
pub fn main() {
    let mut l0 = String.new()
    loop_defers(mut l0)
    let mut lf = String.new()
    for_defers(mut lf)
    let mut l1 = String.new()
    let _ = opt_errdefer(true, mut l1)
    let mut l2 = String.new()
    let _ = opt_errdefer(false, mut l2)
    let mut l3 = String.new()
    let r3 = tail_res_errdefer(true, mut l3)
    let mut l4 = String.new()
    let r4 = tail_res_errdefer(false, mut l4)
    let mut l5 = String.new()
    let _ = ret_res_errdefer(true, mut l5)
    let mut l6 = String.new()
    let _ = ret_res_errdefer(false, mut l6)
    let ok3 = match r3 { Ok(s) => s, Err(e) => e }
    let err4 = match r4 { Ok(s) => s, Err(e) => e }
    println("{tail_snapshot()}:{ret_snapshot()}:{l0}:{lf}")
    println("{l1}:{l2}:{l3}:{ok3}:{l4}:{err4}:{l5}:{l6}:{nested_loop_and_closure()}")
}
"#;
    let formatted = format_source_with_edition(src, Edition::V05).expect("format defer");
    assert_eq!(
        format_source_with_edition(&formatted, Edition::V05).expect("idempotent defer"),
        formatted
    );
    let out = capture_print(src, "main").expect("run defer edges");
    assert_eq!(out, "10:5:XLCLBLFN:XFCFBF\nD:ED:D:good:ED:bad:D:ED:CL\n");

    // Forbidden control flow leaving defer / errdefer and dead errdefer in non-Result fn.
    for bad in [
        "pub fn f() -> i32 { defer { return 1 }; 0 }",
        "pub fn f() { loop { defer { break }; break } }",
        "pub fn f() { loop { defer { continue }; break } }",
        "pub fn f() -> Result<i32, str> { defer { let _ = Ok(1)?; }; Ok(0) }",
        "pub fn f() -> i32 { errdefer { let _ = 1 }; 0 }",
    ] {
        assert!(check_v05(bad).is_err(), "expected error for: {bad}");
    }

    // Borrow safety: defer invalidating a returned view or mutating a moved return must be rejected.
    let uaf = r#"
pub fn f(mut s: String) -> str from s {
    defer s.clear()
    s.as_str()
}
"#;
    assert!(compile_v05("defer_uaf", uaf).is_err(), "defer clear before returning view must be rejected");
    let moved_ret = r#"
pub fn f() -> String {
    let mut s = String.new()
    defer s.push_str("FN")
    s
}
"#;
    assert!(compile_v05("defer_moved_ret", moved_ret).is_err(), "defer mutating moved return must be rejected");
}

#[test]
fn d02_number_inference_from_use_and_ambiguity() {
    let cases = [
        ("let_i64_add", "pub fn f() -> i64 { let x: i64 = 1 + 2; x }"),
        ("arg_u8", "fn g(a: u8) -> u8 { a }\npub fn f() -> u8 { g(5) }"),
        ("index_lit", "pub fn f() -> i32 { let a = [10, 20, 30]; a[1] }"),
        ("bin_rhs_u64", "pub fn f() -> u64 { let x = 1; x + 2u64 }"),
        ("bin_lhs_u64", "pub fn f() -> u64 { let x = 1; 2u64 + x }"),
        ("float_f64", "pub fn f() -> f64 { let x = 1.5; let y: f64 = x; y }"),
        ("float_bin", "pub fn f() -> f64 { 1.5 + 2.5f64 }"),
        ("large_i64", "pub fn f() -> i64 { 5000000000 }"),
        ("method_abs", "pub fn f() -> i32 { (-42).abs() }"),
        ("method_to_f64", "pub fn f() -> f64 { 42.to_f64() }"),
        ("eq_u8", "pub fn f() -> bool { let x = 1; x == 2u8 }"),
        ("vec_u8", "pub fn f() -> Vec<u8> { let v: Vec<u8> = [1, 2, 3]; v }"),
        ("opt_u8", "pub fn f() -> Option<u8> { Some(42) }"),
        ("res_i64", "pub fn f() -> Result<i64, str> { Ok(42) }"),
        ("if_i64", "pub fn f(b: bool) -> i64 { if b { 1 } else { 2 } }"),
        ("shift_u64", "pub fn f() -> u64 { let x: u64 = 1 << 32; x }"),
        ("range_i64", "pub fn f() -> i64 { let mut s = 0; let n: i64 = 5; for i in 0..n { s += i }; s }"),
        ("match_u8", "pub fn f(x: u8) -> u8 { match x { 0 => 1, _ => 2 } }"),
        ("abs_i64", "pub fn f() -> i64 { let x = -42; let y: i64 = x.abs(); y }"),
        ("sqrt_f64", "pub fn f() -> f64 { let x = 4.0; let y: f64 = x.sqrt(); y }"),
    ];
    for (name, src) in cases {
        check_v05(src).unwrap_or_else(|e| panic!("case `{name}` failed: {e}"));
    }
    // Unannotated literal exceeding i32 must not silently truncate/default wrong.
    assert!(check_v05("pub fn f() { let _x = 5000000000 }").is_err());
    // Conflicting numeric constraints must error.
    assert!(check_v05("pub fn f() { let x = 1; let _a: i64 = x; let _b: u8 = x }").is_err());
    // Mixing int and float without explicit conversion must error.
    assert!(check_v05("pub fn f() { let _x = 1 + 2.0 }").is_err());
    // Negative literal flowing into unsigned type must error.
    assert!(check_v05("pub fn f() { let x = -1; let _y: u8 = x }").is_err());
    // Reverse propagation through arithmetic, shifts, indexing, and collections.
    for (name, src) in [
        ("rev_add_u8", "pub fn f() -> u8 { let x = 1; let y = 2; let z: u8 = x + y; z }"),
        ("rev_float_f64", "pub fn f() -> f64 { let x = 1.5; let y = x + 2.0; let z: f64 = y; z }"),
        ("rev_shift_u64", "pub fn f() -> u64 { let x = 1 << 40; let y: u64 = x; y }"),
        ("idx_var", "pub fn f() -> i32 { let a = [1, 2, 3]; let i = 1; a[i] }"),
        ("vec_push_u64", "pub fn f() -> Vec<u64> { let mut v = Vec.new(); v.push(1); v.push(2u64); v }"),
        ("const_typed", "const LIMIT: u8 = 200\npub fn f() -> u8 { LIMIT }"),
        ("float_call_f64", "fn g(x: f64) -> f64 { x }\npub fn f() -> f64 { g(1.25) }"),
    ] {
        check_v05(src).unwrap_or_else(|e| panic!("case `{name}` failed: {e}"));
    }
}

fn d02_tmp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime_d02_{label}_{}_{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn d02_file_url(path: &Path) -> String {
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

fn run_d02_native(mir: &slime_mir::Module) -> String {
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
    let dir = d02_tmp_dir("native");
    let bin = dir.join("d02_bin");
    compile_native(&renamed, &bin, &opts, Some(harness)).expect("compile native");
    let out = Command::new(&bin).output().expect("run native");
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "native failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

fn run_d02_wasm(mir: &slime_mir::Module) -> String {
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        wasm_exports: vec!["main".to_owned()],
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit wasm IR");
    let dir = d02_tmp_dir("wasm");
    let wasm = dir.join("d02.wasm");
    compile_wasm(&emitted.llvm_ir, &wasm, &opts).expect("compile wasm");
    let host_mjs = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("runtime")
        .join("slime-rt-web")
        .join("slime_host.mjs");
    let driver = dir.join("run.mjs");
    fs::write(
        &driver,
        format!(
            "import fs from 'node:fs';\n\
             import {{ loadSlimeWasm }} from '{}';\n\
             let out = '';\n\
             const mod = await loadSlimeWasm(fs.readFileSync(process.argv[2]), {{ onPrint: (s) => {{ out += s; }} }});\n\
             mod.call('main');\n\
             process.stdout.write(out);\n",
            d02_file_url(&host_mjs)
        ),
    )
    .expect("write driver");
    let out = Command::new("node").arg(&driver).arg(&wasm).output().expect("run wasm");
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "wasm failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

#[test]
fn d02_cross_engine_parity_all_six_features() {
    let src = r#"
mod calc {
    pub fn pick(a: str, b: str, flag: bool) -> str from a, b {
        if flag { a } else { b }
    }
    pub fn add_u64(a: u64, b: u64) -> u64 { a + b }
    pub enum Color { Red, Blue }
    pub fn color_tag(c: Color) -> i32 {
        match c {
            Color.Red => 1,
            Color.Blue => 2,
        }
    }
}
fn fail_if(bad: bool) -> Result<i32, str> {
    if bad { Err("e") } else { Ok(5) }
}
fn trace_defer(bad: bool, mut log: String) -> Result<i32, str> {
    defer log.push_str("D")
    errdefer log.push_str("E")
    let v = fail_if(bad)?
    Ok(v)
}
pub fn main() {
    let q = "q={calc.pick("yes", "no", true)}"
    let s = 42.to_string()
    let big: u64 = calc.add_u64(1, 2)
    let c = calc.color_tag(calc.Color.Blue)
    let neg: isize = -1isize
    let mut l_ok = String.new()
    let _ = trace_defer(false, mut l_ok)
    let mut l_err = String.new()
    let _ = trace_defer(true, mut l_err)
    let mut l_loop = String.new()
    for i in 0..3 {
        defer l_loop.push_str("L")
        if i == 1 { continue }
        l_loop.push_str(i.to_string().as_str())
    }
    println("{q}|{s}|{big}|{c}|{-42i32:08x}|{neg:x}|{l_ok}|{l_err}|{l_loop}")
}
"#;
    let formatted = format_source_with_edition(src, Edition::V05).expect("format parity src");
    assert_eq!(
        format_source_with_edition(&formatted, Edition::V05).expect("idempotent parity format"),
        formatted
    );

    let expected_w64 = "q=yes|42|3|2|ffffffd6|ffffffffffffffff|D|ED|0LL2L\n";
    let expected_w32 = "q=yes|42|3|2|ffffffd6|ffffffff|D|ED|0LL2L\n";

    let mut mir64 = compile_to_mir_for_target_with_edition(
        "d02_parity64",
        src,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    )
    .expect("compile w64");
    verify_mir(&mut mir64).expect("verify w64");

    let mut vm64 = Vm::new(&mir64);
    vm64.call_by_name("main", vec![]).expect("vm64 main");
    assert_eq!(vm64.stdout(), expected_w64, "vm64 mismatch");

    let mut jit = LiveSession::new(
        mir64.clone(),
        JitOptions {
            opt_level: "none",
            ..JitOptions::default()
        },
    )
    .expect("jit init");
    jit.call_by_name("main", vec![]).expect("jit main");
    assert_eq!(jit.take_stdout(), expected_w64, "jit64 mismatch");

    assert_eq!(run_d02_native(&mir64), expected_w64, "native64 mismatch");

    let mut mir32 = compile_to_mir_for_target_with_edition(
        "d02_parity32",
        src,
        BuildProfile::Dev,
        PointerWidth::W32,
        Edition::V05,
    )
    .expect("compile w32");
    verify_mir(&mut mir32).expect("verify w32");

    let mut vm32 = Vm::new(&mir32);
    vm32.call_by_name("main", vec![]).expect("vm32 main");
    assert_eq!(vm32.stdout(), expected_w32, "vm32 mismatch");

    assert_eq!(run_d02_wasm(&mir32), expected_w32, "wasm32 mismatch");

    // Verify narrowed Vec<u8> / Vec<u16> literal coercion preserves packed table layout.
    let vec_src = r#"
pub fn main() {
    let a: Vec<u8> = [1, 2, 3]
    let b: Vec<u16> = [4, 5, 6]
    println("{a[2]}:{b[1]}")
}
"#;
    assert_eq!(capture_print(vec_src, "main").expect("Vec<u8>/Vec<u16> literal"), "3:5\n");
}

#[test]
fn d02_inline_mod_whole_file_and_coherence() {
    // Module spanning the entire file with no trailing newline (scope span == module span).
    let whole = "mod only { pub fn ans() -> i32 { 7 } }";
    check_v05(whole).expect("whole-file inline mod");
    // Coherent impl rule must still reject inherent impl on foreign primitive inside inline mod.
    assert!(check_v05("mod m { impl i32 { pub fn bad(self) -> i32 { self } } }").is_err());
}

#[test]
fn d02_round2_review_regressions() {
    // #1: Standalone inline `mod` with `pub fn` and `impl { pub fn }` must not drop private `fn main()` in native IR.
    let priv_main = r#"
mod a {
    pub struct Pt { pub x: i32 }
    impl Pt {
        pub fn val(self) -> i32 { self.x + 1 }
    }
    pub fn get() -> i32 {
        let p = Pt { x: 10 }
        p.val()
    }
}
fn main() {
    println("{a.get()}")
}
"#;
    let mir = compile_v05("d02_priv_main", priv_main).expect("priv main with pub mod fn");
    assert_eq!(run_d02_native(&mir), "11\n");

    // #3: format_source_with_edition preserves comments and formats quoted interpolation canonically.
    let with_comment = "// header\npub fn f() -> String {\n    \"hi {\"world\"}\" // trail\n}\n";
    let fmt1 = format_source_with_edition(with_comment, Edition::V05).expect("fmt comment + quoted interp");
    assert!(fmt1.contains("// header") && fmt1.contains("// trail") && fmt1.contains("\"hi {\"world\"}\""), "got:\n{fmt1}");
    let fmt2 = format_source_with_edition(&fmt1, Edition::V05).expect("fmt idempotent");
    assert_eq!(fmt1, fmt2);

    // #4: Nested block errdefer runs on error tail (both directly and through let).
    let nested_errdefer = r#"
fn nested_tail(mut log: Vec<i32>) -> Result<i32, i32> {
    errdefer log.push(1)
    {
        errdefer log.push(2)
        Err(9)
    }
}
fn nested_let(mut log: Vec<i32>) -> Result<i32, i32> {
    errdefer log.push(1)
    let _r = {
        errdefer log.push(2)
        Err(9)
    }
    Ok(0)
}
fn nested_ok(mut log: Vec<i32>) -> Result<i32, i32> {
    errdefer log.push(1)
    {
        errdefer log.push(2)
        Ok(9)
    }
}
pub fn main() {
    let mut a: Vec<i32> = Vec.new()
    let _ = nested_tail(mut a)
    let mut b: Vec<i32> = Vec.new()
    let _ = nested_let(mut b)
    let mut c: Vec<i32> = Vec.new()
    let _ = nested_ok(mut c)
    println("{a.len()}:{a[0]}:{a[1]}|{b.len()}:{b[0]}|{c.len()}")
}
"#;
    assert_eq!(capture_print(nested_errdefer, "main").expect("nested errdefer"), "2:2:1|1:2|0\n");

    // #5: errdefer inside a non-Result/Option closure inside a test block must be rejected.
    let bad_closure_test = r#"
test "t" {
    let c = || -> i32 {
        errdefer { let _ = 1 }
        0
    }
    assert c() == 0
}
"#;
    assert!(check_v05(bad_closure_test).is_err(), "errdefer in non-Result closure inside test must error");

    // #6: Standalone inline mod `pub use` re-exports (including chained re-exports).
    let reexport = r#"
mod inner {
    pub fn val() -> i32 { 42 }
}
mod outer {
    pub use inner.val
}
mod chain {
    pub use outer.val as cval
}
fn main() {
    println("{outer.val()}:{chain.cval()}")
}
"#;
    let mir_re = compile_v05("d02_reexport", reexport).expect("inline mod pub use re-export");
    assert_eq!(run_d02_native(&mir_re), "42:42\n");

    // #7: Format-string placeholder span stays exact after escapes and multibyte UTF-8.
    let src_span = "pub fn f() -> String { \"αβ \\\"\\n {unknown_var}\" }";
    let parsed = parse_with_edition(FileId(0), src_span, Edition::V05);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let slime_syntax::ast::ItemKind::Fn(func) = &parsed.module.items[0].kind else { panic!("expected fn") };
    let tail = func
        .body
        .as_ref()
        .expect("fn body")
        .tail
        .as_ref()
        .expect("format tail");
    let slime_syntax::ast::ExprKind::FormatString { parts } = &tail.kind else { panic!("expected format string") };
    let slime_syntax::ast::FormatPart::Expr { expr, .. } = parts
        .iter()
        .find(|p| matches!(p, slime_syntax::ast::FormatPart::Expr { .. }))
        .expect("format expr part")
    else {
        unreachable!()
    };
    assert_eq!(&src_span[expr.span.start as usize..expr.span.end as usize], "unknown_var");

    // #8: `defer` + `return` / `break` inside `for mut` sees written-back element.
    let wb = r#"
fn ret_wb_arr(mut seen: Vec<i32>) -> [i32; 2] {
    let mut xs = [1, 2]
    for mut x in xs {
        defer { seen.push(xs[0]) }
        x = 99
        return xs
    }
    xs
}
fn ret_wb_vec_no_uaf() -> Vec<i32> {
    let mut xs: Vec<i32> = [1, 2]
    for mut x in xs {
        x = 88
        return xs
    }
    xs
}
fn ret_wb_vec_borrow(mut xs: Vec<i32>, mut seen: Vec<i32>) -> i32 {
    for mut x in xs {
        defer { seen.push(xs[0]) }
        x = 66
        return xs[0]
    }
    0
}
fn brk_wb(mut seen: Vec<i32>) -> i32 {
    let mut xs: Vec<i32> = [1, 2]
    for mut x in xs {
        defer { seen.push(xs[0]) }
        x = 77
        break
    }
    xs[0]
}
pub fn main() {
    let mut s1: Vec<i32> = Vec.new()
    let r = ret_wb_arr(mut s1)
    let rv = ret_wb_vec_no_uaf()
    let mut xs3: Vec<i32> = [1, 2]
    let mut s3: Vec<i32> = Vec.new()
    let r3 = ret_wb_vec_borrow(mut xs3, mut s3)
    let mut s2: Vec<i32> = Vec.new()
    let b = brk_wb(mut s2)
    println("{r[0]}|{s1[0]}|{rv[0]}|{r3}|{s3[0]}|{b}|{s2[0]}")
}
"#;
    assert_eq!(capture_print(wb, "main").expect("for mut defer writeback"), "99|99|88|66|66|77|77\n");

    // Bonus: raw string inside format braces + `defer x = 3` / `errdefer n += 2` assignment syntax.
    let bonus = r##"
fn assign_defer(fail: bool, mut n: i32) -> Result<i32, str> {
    defer n += 1
    errdefer n += 2
    if fail { return Err("e") }
    Ok(0)
}
pub fn main() {
    let mut x = 0
    {
        defer x = 3
        x = 1
    }
    let mut a = 0
    let _ = assign_defer(false, mut a)
    let mut b = 0
    let _ = assign_defer(true, mut b)
    let raw = "raw={r#"a"b:c"#}"
    println("{x}|{a}|{b}|{raw}")
}
"##;
    let b_fmt = format_source_with_edition(bonus, Edition::V05).expect("format bonus");
    assert_eq!(format_source_with_edition(&b_fmt, Edition::V05).expect("idempotent bonus"), b_fmt);
    assert_eq!(capture_print(bonus, "main").expect("bonus runtime"), "3|1|3|raw=a\"b:c\n");
}
