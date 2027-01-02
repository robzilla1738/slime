//! Proof-first tests for Wave 2B Slice 4: G01 std frontend sweep, W03 ColumnsView.project
//! chaining, and P07 mod raw flattening + Ptr<Struct>/MutPtr<Struct> lending.

use std::path::PathBuf;

use slime_hir::{std_module_edition, PointerWidth};
use slime_lower::{compile_source, compile_std_source_for_target_with_edition, lower_to_mir};
use slime_vm::{Value, Vm};

fn std_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../std")
}

#[test]
fn g01_std_modules_have_zero_frontend_errors() {
    let mut files: Vec<PathBuf> = std::fs::read_dir(std_dir())
        .expect("read std/")
        .filter_map(|e| e.ok().map(|d| d.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("slime"))
        .collect();
    files.sort();
    let mut errs = Vec::new();
    for path in &files {
        let stem = path.file_stem().expect("stem").to_string_lossy().into_owned();
        let src = std::fs::read_to_string(path).expect("read std file");
        let edition = std_module_edition(&stem).unwrap_or(slime_hir::Edition::V05);
        match compile_std_source_for_target_with_edition(
            &stem,
            &src,
            PointerWidth::W64,
            edition,
        ) {
            Err(diags) => {
                let msg = diags
                    .iter()
                    .take(4)
                    .map(|d| {
                        let code = d.code.as_ref().map_or("ERR", |c| c.as_str());
                        format!("{code}: {}", d.message)
                    })
                    .collect::<Vec<_>>()
                    .join(" | ");
                errs.push(format!("std/{stem}.slime CHECK: {msg}"));
            }
            Ok((hir, check)) => {
                if let Err(diags) = lower_to_mir(&stem, &hir, &check) {
                    let msg = diags
                        .iter()
                        .take(4)
                        .map(|d| {
                            let code = d.code.as_ref().map_or("ERR", |c| c.as_str());
                            format!("{code}: {}", d.message)
                        })
                        .collect::<Vec<_>>()
                        .join(" | ");
                    errs.push(format!("std/{stem}.slime MIR: {msg}"));
                }
            }
        }
    }
    assert!(
        errs.is_empty(),
        "std frontend errors ({}/{}):\n{}",
        errs.len(),
        files.len(),
        errs.join("\n")
    );
}

#[test]
fn w03_columns_view_project_chaining_works() {
    let src = r#"
struct Row { x: i32, y: i32, z: i32 }

fn run() -> i32 {
    let mut cols: columns<Row> = columns.with_capacity(4usize)
    cols.push(Row { x: 10, y: 20, z: 30 })
    cols.push(Row { x: 1, y: 2, z: 3 })
    let v1 = cols.project(x, y)
    let v2 = v1.project(y)
    let inline = cols.project(x, z).project(z)
    v2.y[0usize] + v2.y[1usize] + inline.z[0usize] + inline.z[1usize]
}
"#;
    let (hir, check) = compile_source(src).expect("chained project should typecheck");
    let mir = lower_to_mir("w03_chain", &hir, &check).expect("chained project should lower");
    slime_mir::verify_all(&mut mir.clone()).expect("mir verify");
    let mut vm = Vm::new(&mir);
    let out = vm.call_by_name("run", vec![]).expect("vm call");
    assert_eq!(out, Value::I32(20 + 2 + 30 + 3));
}

#[test]
fn w03_columns_view_project_rejects_dropped_field() {
    let src = r#"
struct Row { x: i32, y: i32, z: i32 }

fn bad() -> i32 {
    let mut cols: columns<Row> = columns.with_capacity(2usize)
    cols.push(Row { x: 1, y: 2, z: 3 })
    let v1 = cols.project(x, y)
    let v2 = v1.project(z)
    v2.z[0usize]
}
"#;
    assert!(
        compile_source(src).is_err(),
        "projecting a field excluded by outer ColumnsView must fail typecheck"
    );
}

#[test]
fn w03_columns_view_project_chaining_vm_jit_native_parity() {
    use slime_cranelift::{JitOptions, LiveSession};
    use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
    use std::process::Command;

    let src = r#"
struct Row { x: i32, y: i32, z: i32 }

pub fn run() -> i32 {
    let mut cols: columns<Row> = columns.with_capacity(4usize)
    cols.push(Row { x: 10, y: 20, z: 30 })
    cols.push(Row { x: 1, y: 2, z: 3 })
    let v1 = cols.project(x, y)
    let v2 = v1.project(y)
    let inline = cols.project(x, z).project(z)
    v2.y[0usize] + v2.y[1usize] + inline.z[0usize] + inline.z[1usize]
}
"#;
    let (hir, check) = compile_source(src).expect("check");
    let mut mir = lower_to_mir("w03_parity", &hir, &check).expect("lower");
    slime_mir::verify_all(&mut mir).expect("verify");

    let mut vm = Vm::new(&mir);
    let vm_val = vm.call_by_name("run", vec![]).expect("vm run");
    assert_eq!(vm_val, Value::I32(55));

    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
    let jit_val = jit.call_by_name("run", vec![]).expect("jit run");
    assert_eq!(jit_val, Value::I32(55));

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let emitted = emit_module(&mir, &opts).expect("emit llvm");
    let dir = std::env::temp_dir().join(format!("slime_w03_chain_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let exe = dir.join("w03_chain_bin");
    let harness = "#include <stdio.h>\n#include <stdint.h>\nextern int32_t run(void);\nint main(void) { printf(\"%d\\n\", run()); return 0; }\n";
    compile_native(&emitted.llvm_ir, &exe, &opts, Some(harness)).expect("compile native");
    let out = Command::new(&exe).output().expect("exec native");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "native failed: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "55");
}

#[test]
fn p07_mod_raw_flattening_and_duplicate_negative_control() {
    use slime_diagnostics::FileId;
    use slime_hir::{lower_scoped_module, ModuleScopes};
    use slime_syntax::ast::{Item, Module as AstModule};
    use slime_syntax::parse;
    use std::collections::BTreeMap;

    // Multi-file root package layout matching `slime-pkg`'s `linked_source.rs`:
    // `raw.slime` (FileId 1) exports unmangled `extern "c" fn slime_p07_add`, and
    // `lib.slime` (FileId 0) defines unmangled `pub fn slime_p07_add` calling `raw.slime_p07_add`.
    let raw_src = "@!trusted\nextern \"c\" fn slime_p07_add(a: i32, b: i32) -> i32\n";
    let lib_src = "@!trusted\npub fn slime_p07_add(a: i32, b: i32) -> i32 { raw.slime_p07_add(a, b) }\n";
    let raw_res = parse(FileId(1), raw_src);
    assert!(raw_res.diagnostics.is_empty(), "raw parse diags: {:?}", raw_res.diagnostics);
    let lib_res = parse(FileId(0), lib_src);
    assert!(lib_res.diagnostics.is_empty(), "lib parse diags: {:?}", lib_res.diagnostics);

    let mut items: Vec<Item> = Vec::new();
    items.extend(raw_res.module.items);
    items.extend(lib_res.module.items);
    let mut attrs = lib_res.module.attrs;
    attrs.extend(raw_res.module.attrs);
    let merged = AstModule {
        edition: lib_res.module.edition,
        attrs,
        inner_docs: lib_res.module.inner_docs,
        items,
        span: lib_res.module.span,
    };
    let mut scopes = ModuleScopes::default();
    scopes.insert(
        slime_diagnostics::Span::new(FileId(1), 0, raw_src.len() as u32),
        BTreeMap::from([("slime_p07_add".to_owned(), "slime_p07_add".to_owned())]),
    );
    scopes.insert(
        slime_diagnostics::Span::new(FileId(0), 0, lib_src.len() as u32),
        BTreeMap::from([
            ("slime_p07_add".to_owned(), "slime_p07_add".to_owned()),
            ("raw.slime_p07_add".to_owned(), "slime_p07_add".to_owned()),
        ]),
    );
    let hir = lower_scoped_module(slime_hir::ModuleId(0), &merged, PointerWidth::W64, &scopes);
    assert!(
        !hir.diagnostics.has_errors(),
        "root-package mod raw flattening must succeed without E0210: {:?}",
        hir.diagnostics.as_slice()
    );
    let extern_fns: Vec<_> = hir.defs.iter().filter(|d| d.kind == slime_hir::DefKind::ExternFn).collect();
    let regular_fns: Vec<_> = hir.defs.iter().filter(|d| d.kind == slime_hir::DefKind::Fn).collect();
    assert_eq!(extern_fns.len(), 1);
    assert_eq!(regular_fns.len(), 1);
    // Verify wrapper calls the ExternFn DefId (not infinite self-recursion!).
    let ext_id = extern_fns[0].id;
    let wrapper_fn = hir.fns.get(&regular_fns[0].id).expect("wrapper HirFn");
    let body_txt = format!("{:?}", wrapper_fn.body);
    assert!(
        body_txt.contains(&format!("Def({ext_id:?})")) || body_txt.contains(&format!("{ext_id:?}")),
        "wrapper body must call extern fn {ext_id:?}, got {body_txt}"
    );

    // Same-scope duplicate must still emit E0210.
    let dup_src = r#"
@!trusted
extern "c" fn slime_p07_dup(a: i32) -> i32
pub fn slime_p07_dup(a: i32) -> i32 { a }
"#;
    let diags = compile_source(dup_src).expect_err("same-scope duplicate must emit E0210");
    assert!(
        diags.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0210")),
        "expected E0210, got {diags:?}"
    );
}

#[test]
fn p07_ptr_and_mut_ptr_struct_lending_and_negative_controls() {
    let src = r#"
@!trusted
@copy
struct Pair { a: i32, b: i64 }

extern "c" fn c_read_pair(p: Ptr<Pair>) -> i64
extern "c" fn c_bump_pair(p: MutPtr<Pair>, delta: i64) -> i64
extern "c" fn c_sum_pairs(p: Ptr<Pair>, n: usize) -> i64

pub fn run_lend() -> i64 {
    let p = Pair { a: 3, b: 10i64 }
    let mut mp = Pair { a: 4, b: 20i64 }
    let arr = [Pair { a: 1, b: 5i64 }, Pair { a: 2, b: 7i64 }]
    c_read_pair(p) + c_bump_pair(mut mp, 5i64) + mp.b + c_sum_pairs(arr, 2usize)
}
"#;
    let (hir, check) = compile_source(src).unwrap_or_else(|d| panic!("struct lend check: {d:?}"));
    let mut mir = lower_to_mir("p07_lend", &hir, &check).expect("struct lend lower");
    slime_mir::verify_all(&mut mir).expect("struct lend verify");
    assert_eq!(mir.extern_fns.len(), 3);

    // Negative control: missing `mut` at call site emits E0406.
    let missing_mut = r#"
@!trusted
@copy
struct Pair { a: i32, b: i64 }
extern "c" fn c_bump_pair(p: MutPtr<Pair>) -> i64
pub fn bad() -> i64 {
    let mut p = Pair { a: 1, b: 2i64 }
    c_bump_pair(p)
}
"#;
    let mm_diags = compile_source(missing_mut).expect_err("missing `mut` must fail");
    assert!(
        mm_diags.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0406")),
        "expected E0406, got {mm_diags:?}"
    );

    // Negative control: immutable binding cannot lend to MutPtr<Struct>.
    let immut_mut_ptr = r#"
@!trusted
@copy
struct Pair { a: i32, b: i64 }
extern "c" fn c_bump_pair(p: MutPtr<Pair>) -> i64
pub fn bad() -> i64 {
    let p = Pair { a: 1, b: 2i64 }
    c_bump_pair(mut p)
}
"#;
    assert!(
        compile_source(immut_mut_ptr).is_err(),
        "immutable Pair must not lend to MutPtr<Pair>"
    );

    // Negative control: struct containing managed String cannot lend to Ptr<Struct>.
    let non_c_struct = r#"
@!trusted
struct Bad { name: string, count: i32 }
extern "c" fn c_bad(p: Ptr<Bad>) -> i32
pub fn bad(b: Bad) -> i32 {
    c_bad(b)
}
"#;
    assert!(
        compile_source(non_c_struct).is_err(),
        "struct containing String must not lend to Ptr<Struct>"
    );

    // Execute real C ABI native binary verifying exact ABI layout & mutation semantics.
    use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
    use std::process::Command;
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let emitted = emit_module(&mir, &opts).expect("emit llvm");
    let harness = r#"
#include <stdio.h>
#include <stdint.h>
#include <stddef.h>
struct Pair { int32_t a; int64_t b; };
int64_t c_read_pair(const struct Pair* p) { return (int64_t)p->a + p->b; }
int64_t c_bump_pair(struct Pair* p, int64_t delta) { p->b += delta; return p->b; }
int64_t c_sum_pairs(const struct Pair* p, size_t n) {
    int64_t s = 0;
    for (size_t i = 0; i < n; i++) s += (int64_t)p[i].a + p[i].b;
    return s;
}
extern int64_t run_lend(void);
int main(void) {
    printf("%lld\n", (long long)run_lend());
    return 0;
}
"#;
    let dir = std::env::temp_dir().join(format!("slime_p07_lend_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let exe = dir.join("p07_lend_bin");
    compile_native(&emitted.llvm_ir, &exe, &opts, Some(harness)).expect("compile native p07");
    let out = Command::new(&exe).output().expect("exec native p07");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "native p07 failed: {}", String::from_utf8_lossy(&out.stderr));
    // c_read_pair(3,10)=13, c_bump_pair(4,20,5)=25, mp.b=25, c_sum_pairs([(1,5),(2,7)])=15 -> 78
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "78");
}
