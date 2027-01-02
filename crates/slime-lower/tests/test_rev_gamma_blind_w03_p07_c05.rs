//! Independent blind adversarial tests for W03 (`ColumnsView.project` chaining)
//! and P07 (`mod raw` flattening & `Ptr<Struct>`/`MutPtr<Struct>` lending).
//! Authored by rev-gamma strictly before reading author's `helium2_*` test files.

use std::collections::BTreeMap;
use std::fs;
use std::process::Command;

use slime_check::{check_module_for_target, Edition, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_diagnostics::{FileId, Span};
use slime_hir::{lower_scoped_module, ModuleId, ModuleScopes};
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_source, compile_to_mir, verify_mir};
use slime_syntax::parse_with_edition;
use slime_vm::{NullCapabilities, Value, Vm};

fn run_vm_i64(src: &str, entry: &str, args: Vec<Value>) -> i64 {
    let mut mir = compile_to_mir("blind_vm", src).expect("lower");
    verify_mir(&mut mir).expect("verify");
    let fid = mir.functions.iter().find(|f| f.name == entry).expect("entry").id;
    let mut vm = Vm::new(&mir);
    match vm.call(fid, args, &mut NullCapabilities, None).expect("vm call") {
        Value::I64(v) => v,
        other => panic!("expected I64, got {other:?}"),
    }
}

#[test]
fn w03_chained_project_inline_and_locals_vm_jit_native_parity() {
    let src = r#"
@copy
struct Row { x: i64, y: i64, z: i64 }

pub fn sum_chained() -> i64 {
    let mut cols: columns<Row> = columns.with_capacity(4usize)
    cols.push(Row { x: 10i64, y: 20i64, z: 30i64 })
    cols.push(Row { x: 5i64, y: 7i64, z: 11i64 })
    let v1 = cols.project(x, y)
    let v2 = v1.project(y)
    let inline_x = cols.project(x, z).project(z)
    let ys = v2.y
    let zs = inline_x.z
    ys[0usize] + ys[1usize] + zs[0usize] + zs[1usize]
}
"#;
    let mut mir = compile_to_mir("blind_w03", src).expect("lower");
    verify_mir(&mut mir).expect("verify");
    let fid = mir.functions.iter().find(|f| f.name == "sum_chained").expect("entry").id;

    let mut vm = Vm::new(&mir);
    let vm_out = match vm.call(fid, vec![], &mut NullCapabilities, None).expect("vm") {
        Value::I64(v) => v,
        other => panic!("expected I64, got {other:?}"),
    };
    assert_eq!(vm_out, 20 + 7 + 30 + 11);

    let mut session = LiveSession::new(
        mir.clone(),
        JitOptions {
            verify_mode: VerifyMode::Full,
            ..Default::default()
        },
    )
    .expect("jit load");
    let jit_out = match session.call_by_name("sum_chained", vec![]).expect("jit") {
        Value::I64(v) => v,
        other => panic!("expected I64, got {other:?}"),
    };
    assert_eq!(jit_out, vm_out);

    let native_src = format!(
        "{src}\npub fn main() -> i32 {{ if sum_chained() == 68i64 {{ 0i32 }} else {{ 1i32 }} }}\n"
    );
    let mut nmir = compile_to_mir("blind_w03_nat", &native_src).expect("lower native");
    verify_mir(&mut nmir).expect("verify native");
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O0, ..Default::default() };
    let emitted = emit_module(&nmir, &opts).expect("emit");
    let tmp = std::env::temp_dir().join(format!("rg_blind_w03_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let bin = tmp.join("main");
    compile_native(&emitted.llvm_ir, &bin, &opts, None).expect("compile_native");
    let status = Command::new(&bin).status().expect("run");
    let _ = fs::remove_dir_all(&tmp);
    assert_eq!(status.code(), Some(0), "native parity failed: {status:?}");
}

#[test]
fn w03_dropped_field_in_inner_project_emits_e0302() {
    let src = r#"
@copy
struct Row { x: i64, y: i64, z: i64 }

pub fn bad() -> i64 {
    let mut cols: columns<Row> = columns.with_capacity(2usize)
    cols.push(Row { x: 1i64, y: 2i64, z: 3i64 })
    let v1 = cols.project(x, y)
    let v2 = v1.project(z)
    v2.z[0usize]
}
"#;
    let err = compile_source(src).expect_err("dropped field in inner project must fail");
    assert!(
        err.iter().any(|d| d.code.is_some_and(|c| c.0 == "E0302")),
        "expected E0302, got {err:?}"
    );
}

#[test]
fn w03_if_else_distinct_backing_columns_project_soundness() {
    // Adversarial: `columns_view_origins` is a flat HashMap<LocalId, Place> updated in emit order.
    // If `v` receives `c1.project(x, y)` in then-branch and `c2.project(x, y)` in else-branch,
    // re-projecting `v.project(x)` must read `c1` when `flag == true`, NOT `c2`!
    let src = r#"
@copy
struct Row { x: i64, y: i64 }

pub fn pick(flag: bool) -> i64 {
    let mut c1: columns<Row> = columns.with_capacity(2usize)
    let mut c2: columns<Row> = columns.with_capacity(2usize)
    c1.push(Row { x: 10i64, y: 1i64 })
    c2.push(Row { x: 99i64, y: 2i64 })
    let v = if flag { c1.project(x, y) } else { c2.project(x, y) }
    let v2 = v.project(x)
    v2.x[0usize]
}
"#;
    if compile_to_mir("blind_w03_branch", src).is_ok() {
        let t = run_vm_i64(src, "pick", vec![Value::Bool(true)]);
        let f = run_vm_i64(src, "pick", vec![Value::Bool(false)]);
        assert_eq!((t, f), (10, 99), "distinct backing columns aliased in columns_view_origins!");
    }
}

#[test]
fn p07_mod_raw_distinct_scope_vs_same_scope_e0210() {
    // Distinct scopes: root `pub fn add_pair` wraps `raw.add_pair` (extern "c").
    let raw_src = r#"@!trusted
extern "c" fn add_pair(a: i64, b: i64) -> i64"#;
    let root_src = r#"pub fn add_pair(a: i64, b: i64) -> i64 { raw.add_pair(a, b) }"#;
    let combined = format!("{raw_src}\n{root_src}\n");
    let parsed = parse_with_edition(FileId(0), &combined, Edition::V05);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let mut scopes = ModuleScopes::default();
    let raw_end = raw_src.len() as u32;
    let total_end = combined.len() as u32;
    scopes.insert(
        Span::new(FileId(0), 0, raw_end),
        BTreeMap::from([("add_pair".to_owned(), "add_pair".to_owned())]),
    );
    scopes.insert(
        Span::new(FileId(0), raw_end + 1, total_end),
        BTreeMap::from([
            ("add_pair".to_owned(), "add_pair".to_owned()),
            ("raw.add_pair".to_owned(), "add_pair".to_owned()),
        ]),
    );
    let hir = lower_scoped_module(ModuleId(0), &parsed.module, PointerWidth::W64, &scopes);
    let checked = check_module_for_target(&hir, PointerWidth::W64);
    assert!(
        hir.diagnostics.is_empty() && checked.diagnostics.is_empty(),
        "hir={:?} check={:?}",
        hir.diagnostics,
        checked.diagnostics
    );

    // Same scope duplicate must still emit E0210.
    let dup_src = r#"
extern "c" fn dup_fn(a: i64) -> i64
pub fn dup_fn(a: i64) -> i64 { a }
"#;
    let dup_parsed = parse_with_edition(FileId(0), dup_src, Edition::V05);
    let mut dup_scopes = ModuleScopes::default();
    dup_scopes.insert(
        Span::new(FileId(0), 0, dup_src.len() as u32),
        BTreeMap::from([("dup_fn".to_owned(), "dup_fn".to_owned())]),
    );
    let dup_hir = lower_scoped_module(ModuleId(0), &dup_parsed.module, PointerWidth::W64, &dup_scopes);
    assert!(
        dup_hir.diagnostics.as_slice().iter().any(|d| d.code.is_some_and(|c| c.0 == "E0210")),
        "same-scope duplicate must emit E0210, got {:?}",
        dup_hir.diagnostics
    );
}

#[test]
fn p07_padded_nested_struct_ptr_lending_and_negative_controls() {
    // 1. Negative: struct containing managed `String` field must be rejected.
    let bad_managed = r#"
@!trusted
struct Bad { name: str, val: i64 }
extern "c" fn take_bad(p: Ptr<Bad>) -> i64
pub fn call_bad(b: Bad) -> i64 { take_bad(b) }
"#;
    assert!(compile_source(bad_managed).is_err(), "managed field struct must be rejected for Ptr<Bad>");

    // 2. Negative: MutPtr<Padded> missing call-site `mut` must emit E0406.
    let bad_mut = r#"
@!trusted
@copy
struct Padded { tag: u8, val: i64, tail: u16 }
extern "c" fn bump(p: MutPtr<Padded>) -> i64
pub fn call_bad(mut p: Padded) -> i64 { bump(p) }
"#;
    let err_mut = compile_source(bad_mut).expect_err("MutPtr without call-site mut must fail");
    assert!(
        err_mut.iter().any(|d| d.code.is_some_and(|c| c.0 == "E0406")),
        "expected E0406, got {err_mut:?}"
    );

    // 3. Negative: MutPtr<Padded> on immutable binding must fail.
    let bad_imm = r#"
@!trusted
@copy
struct Padded { tag: u8, val: i64, tail: u16 }
extern "c" fn bump(p: MutPtr<Padded>) -> i64
pub fn call_imm(p: Padded) -> i64 { bump(mut p) }
"#;
    assert!(compile_source(bad_imm).is_err(), "immutable binding with MutPtr must fail");

    // 4. Positive: padded struct + nested struct + fixed array round-trip via C ABI (Native).
    let ok_src = r#"
@!trusted
@copy
struct Inner { a: u16, b: i64 }

@copy
struct Padded { tag: u8, inner: Inner, arr: [i32; 2], tail: u8 }

extern "c" fn slime_rg_mutate_padded(p: MutPtr<Padded>) -> i64

pub fn run_padded() -> i64 {
    let mut s = Padded {
        tag: 3u8,
        inner: Inner { a: 5u16, b: 10i64 },
        arr: [7i32, 11i32],
        tail: 13u8,
    }
    let rc = slime_rg_mutate_padded(mut s)
    rc + s.inner.b + s.arr[1usize].to_i64() + s.tail.to_i64()
}

pub fn main() -> i32 {
    if run_padded() == 100i64 { 0i32 } else { 1i32 }
}
"#;
    let mut mir = compile_to_mir("blind_p07_nat", ok_src).expect("lower ok_src");
    verify_mir(&mut mir).expect("verify ok_src");
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O0, ..Default::default() };
    let emitted = emit_module(&mir, &opts).expect("emit");
    let tmp = std::env::temp_dir().join(format!("rg_blind_p07_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let harness = r#"
#include <stdint.h>
typedef struct { uint16_t a; int64_t b; } Inner;
typedef struct { uint8_t tag; Inner inner; int32_t arr[2]; uint8_t tail; } Padded;
int64_t slime_rg_mutate_padded(Padded *p) {
    if (p->tag != 3 || p->inner.a != 5 || p->inner.b != 10 || p->arr[0] != 7 || p->arr[1] != 11 || p->tail != 13) {
        return -1;
    }
    p->inner.b = 40;
    p->arr[1] = 25;
    p->tail = 15;
    return 20; // 20 + 40 + 25 + 15 == 100
}
"#;
    let bin = tmp.join("main");
    compile_native(&emitted.llvm_ir, &bin, &opts, Some(harness)).expect("compile_native");
    let status = Command::new(&bin).status().expect("run");
    let _ = fs::remove_dir_all(&tmp);
    assert_eq!(status.code(), Some(0), "padded C ABI roundtrip failed: {status:?}");
}
