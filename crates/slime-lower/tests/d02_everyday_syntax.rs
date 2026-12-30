//! D02 everyday syntax regression suite and baseline probes.
use slime_check::{check_module_for_target, PointerWidth};
use slime_diagnostics::FileId;
use slime_hir::{lower_module_for_target, ModuleId};
use slime_lower::{compile_to_mir_for_target_with_edition, verify_mir, BuildProfile};
use slime_syntax::{format_source_with_edition, parse_with_edition, Edition};
use slime_vm::{Value, Vm};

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
fn pick(a: str, b: str, flag: bool) -> str {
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
    ];
    for (name, src) in cases {
        check_v05(src).unwrap_or_else(|e| panic!("case `{name}` failed: {e}"));
    }
}
