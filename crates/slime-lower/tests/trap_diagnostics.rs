//! End-to-end 4-backend differential crash-location, operand-value, multi-file
//! span, GPU span, and zero-release-byte invariance tests (T02).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_diagnostics::{FileId, SourceMap};
use slime_gpu::{
    lower_and_emit, validate_gpu_module, BackendLimits, CompileOptions, GpuAddressSpace,
    GpuErrorKind, GpuExpr, GpuFunction, GpuGlobalVar, GpuIoBinding, GpuLiteral, GpuModule,
    GpuParam, GpuReturn, GpuSpan, GpuStage, GpuStmt, GpuStructDef, GpuStructField, GpuType,
};
use slime_llvm::{
    compile_native, compile_wasm, emit_module_with_sources, write_trap_sidecar, CodegenOptions,
    OptLevel, Target, TrapMode,
};
use slime_lower::{compile_to_mir, verify_mir, BuildProfile};
use slime_mir::{
    AggregateKind, BasicBlock, BlockId, ConstValue, ElemTypeId, EnumDef, FuncId, Function,
    LocalDecl, Module, Operand, Place, Projection, Rvalue, Span, Statement, TableDef, TableId,
    TableTypeDef, Terminator, TrapCode, TrapTable, Type, VariantDef,
};
use slime_vm::{NullCapabilities, Value, Vm, VmConfig, VmError};

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

fn temp_dir(prefix: &str) -> PathBuf {
    let n = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{n}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    dir
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crate parent")
        .parent()
        .expect("repo root")
        .to_path_buf()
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

fn resolve_span(sources: &SourceMap, span: Span) -> (String, u32, u32, String) {
    if span.is_synthetic() {
        return (String::new(), 0, 0, String::new());
    }
    if let Some(src) = sources.get(FileId(span.file)) {
        let pos = src.line_col(span.start);
        let raw = src.slice(slime_diagnostics::Span::new(
            FileId(span.file),
            span.start,
            span.end,
        ));
        let label = slime_mir::clean_expr_label(raw);
        let expr = if slime_mir::is_internal_temp_name(&label) {
            String::new()
        } else {
            label
        };
        return (src.name().to_string(), pos.line as u32, pos.column as u32, expr);
    }
    (format!("file#{}", span.file), 0, 0, String::new())
}

fn build_trap_fixture_source() -> &'static str {
    r#"
fn inner_add_ovf(a: i32, b: i32) -> i32 {
    a + b
}
fn mid_add_ovf(a: i32, b: i32) -> i32 {
    inner_add_ovf(a, b)
}
pub fn trig_add_ovf() -> i32 {
    mid_add_ovf(2147483647, 1)
}

pub fn trig_sub_ovf() -> i32 {
    let min: i32 = -2147483647 - 1
    min - 1
}

pub fn trig_mul_ovf() -> i32 {
    let a: i32 = 100000
    a * a
}

pub fn trig_neg_ovf() -> i32 {
    let min: i32 = -2147483647 - 1
    -min
}

pub fn trig_div_ovf() -> i32 {
    let min: i32 = -2147483647 - 1
    min / -1
}

pub fn trig_shl_ovf() -> i32 {
    let x: i32 = 1
    x << 32u32
}

pub fn trig_cast_ovf() -> u32 {
    let neg: i32 = -1
    neg.to_u32()
}

pub fn trig_div_zero() -> i32 {
    let a: i32 = 42
    let z: i32 = 0
    a / z
}

pub fn trig_rem_zero() -> i32 {
    let a: i32 = 42
    let z: i32 = 0
    a % z
}

pub fn trig_array_bounds() -> i32 {
    let arr: [i32; 3] = [10, 20, 30]
    let idx: usize = 5
    arr[idx]
}

pub fn trig_slice_range() -> i32 {
    let arr: [i32; 4] = [1, 2, 3, 4]
    let sub = arr[3..1]
    sub.len().to_i32()
}

pub fn trig_task_failure() -> i32 {
    tasks { spawn { let n = 1u32 } }
    0
}

pub fn trig_assert() -> i32 {
    let ok: bool = false
    assert ok
    0
}

pub fn trig_invalid_refinement() -> u32 {
    let step: i32 = -3
    let mut total: u32 = 0u32
    for x in (1u32..=9u32).step_by(step) {
        total += x
    }
    total
}

fn recurse(n: i32) -> i32 {
    recurse(n + 1) + 1
}

pub fn trig_call_depth() -> i32 {
    recurse(0)
}
"#
}

fn compile_native_trap_bin(
    dir: &Path,
    name: &str,
    llvm_ir: &str,
    table: &TrapTable,
    harness_c: &str,
) -> (PathBuf, PathBuf) {
    let bin = dir.join(name);
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapSite,
        tree_shake: false,
        ..CodegenOptions::default()
    };
    compile_native(llvm_ir, &bin, &opts, Some(harness_c)).expect("native TrapSite build");
    let sidecar = write_trap_sidecar(&bin, table).expect("native sidecar");
    (bin, sidecar)
}

fn run_native_trap(bin: &Path, sidecar: &Path, arg: &str) -> String {
    let out = Command::new(bin)
        .arg(arg)
        .env("SLIME_TRAPS_PATH", sidecar)
        .output()
        .expect("run native trap binary");
    assert!(!out.status.success(), "expected trap for {arg}");
    String::from_utf8_lossy(&out.stderr).trim_end().to_string()
}

fn run_wasm_trap(wasm_path: &Path, sidecar_path: &Path, fn_name: &str) -> String {
    let host_mjs = repo_root().join("runtime/slime-rt-web/slime_host.mjs");
    let host_url = file_url(&host_mjs);
    let script = format!(
        r#"
import {{ readFileSync }} from "node:fs";
import {{ loadSlimeWasm }} from {host_url:?};
const bytes = readFileSync({wasm:?});
const traps = JSON.parse(readFileSync({sidecar:?}, "utf8"));
const host = await loadSlimeWasm(bytes, {{ traps }});
try {{
  host.call({fn_name:?});
  process.exit(99);
}} catch (err) {{
  process.stdout.write(err.report ?? err.message);
  process.exit(0);
}}
"#,
        host_url = host_url,
        wasm = wasm_path.to_string_lossy(),
        sidecar = sidecar_path.to_string_lossy(),
        fn_name = fn_name,
    );
    let out = Command::new("node")
        .args(["--input-type=module", "-e", &script])
        .output()
        .expect("run node wasm trap");
    assert!(
        out.status.success(),
        "wasm trap harness failed for {fn_name}:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    String::from_utf8_lossy(&out.stdout).trim_end().to_string()
}

fn assert_no_internal_temps(text: &str, ctx: &str) {
    for bad in ["_t0", "_t1", "_t2", "local_0", "local_1", "local_2", "local_3"] {
        assert!(!text.contains(bad), "leaked internal temp `{bad}` in {ctx}:\n{text}");
    }
}

#[test]
fn four_backend_differential_traps_match_byte_for_byte() {
    let source = build_trap_fixture_source();
    let mut sources = SourceMap::new();
    sources.add_file("fixtures/traps.slime", source);

    let mut module = compile_to_mir("trap_suite", source).expect("lower trap suite");
    // Exercise the join failure path even on backends where trapping directly
    // inside a worker would terminate the process before the parent resumes.
    let worker = module.functions.iter_mut()
        .find(|f| f.name.starts_with("__task_fn_"))
        .expect("generated task worker");
    worker.blocks[0].terminator = Terminator::Return {
        value: Operand::Const(ConstValue::I32(TrapCode::DivideByZero as i32)),
        span: worker.span,
    };
    verify_mir(&mut module).expect("verify trap suite");

    let cases: &[(&str, &str)] = &[
        ("trig_add_ovf", "2147483647 + 1 overflowed i32"),
        ("trig_sub_ovf", "-2147483648 - 1 overflowed i32"),
        ("trig_mul_ovf", "100000 * 100000 overflowed i32"),
        ("trig_neg_ovf", "-(-2147483648) overflowed i32"),
        ("trig_div_ovf", "-2147483648 / -1 overflowed i32"),
        ("trig_shl_ovf", "shift left amount 32 >= bit width 32"),
        ("trig_cast_ovf", "cast operand -1 out of range"),
        ("trig_div_zero", "42 / 0"),
        ("trig_rem_zero", "42 % 0"),
        ("trig_array_bounds", "index 5 >= len 3"),
        ("trig_slice_range", "range start 3 > end 1"),
        ("trig_assert", "assertion failed"),
        ("trig_task_failure", "panic after child task trapped with DivideByZero (2)"),
        ("trig_invalid_refinement", "refinement failed for value -3"),
        ("trig_call_depth", "call depth 512 exceeded limit 512"),
    ];

    let dir = temp_dir("slime_t02_4backend");
    let native_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapSite,
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let native_emitted =
        emit_module_with_sources(&module, &native_opts, Some(&sources)).expect("emit native IR");
    let mut harness = String::from("#include <stdint.h>\n#include <string.h>\n");
    for &(name, _) in cases {
        harness.push_str(&format!("extern int32_t {name}(void);\n"));
    }
    harness.push_str("int main(int argc, char **argv) {\n  if (argc < 2) return 2;\n");
    for &(name, _) in cases {
        harness.push_str(&format!(
            "  if (strcmp(argv[1], \"{name}\") == 0) return {name}();\n"
        ));
    }
    harness.push_str("  return 3;\n}\n");
    let (native_bin, native_sidecar) = compile_native_trap_bin(
        &dir,
        "trap_suite",
        &native_emitted.llvm_ir,
        &native_emitted.trap_table,
        &harness,
    );

    let wasm_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapSite,
        tree_shake: false,
        wasm_exports: cases.iter().map(|(n, _)| (*n).to_string()).collect(),
        ..CodegenOptions::default()
    };
    let wasm_emitted =
        emit_module_with_sources(&module, &wasm_opts, Some(&sources)).expect("emit wasm IR");
    let wasm_path = dir.join("trap_suite.wasm");
    compile_wasm(&wasm_emitted.llvm_ir, &wasm_path, &wasm_opts).expect("compile wasm");
    let wasm_sidecar = write_trap_sidecar(&wasm_path, &wasm_emitted.trap_table).expect("wasm sidecar");

    // Verify TrapTable JSON round-trip and absence of internal temps.
    let roundtrip = TrapTable::from_json(&fs::read_to_string(&wasm_sidecar).expect("read wasm sidecar"))
        .expect("parse wasm sidecar JSON");
    assert_eq!(roundtrip.sites.len(), wasm_emitted.trap_table.sites.len());
    for site in &roundtrip.sites {
        assert_no_internal_temps(&site.expr_label, "TrapTable expr_label");
    }

    let mut jit = LiveSession::new(
        module.clone(),
        JitOptions {
            opt_level: "none",
            max_call_depth: 512,
            ..JitOptions::default()
        },
    )
    .expect("create JIT");

    for &(fn_name, expected_substr) in cases {
        let mut vm = Vm::with_config(
            &module,
            VmConfig {
                max_steps: 10_000_000,
                max_call_depth: 512,
            },
        );
        let fid = module.func_by_name(fn_name).expect("fixture function").id;
        let vm_err = vm.call(fid, vec![], &mut NullCapabilities, None);
        assert!(matches!(vm_err, Err(VmError::Trap { .. })), "VM should trap in {fn_name}: {vm_err:?}");
        let vm_report = vm
            .format_last_trap_with(|s| resolve_span(&sources, s))
            .expect("VM trap report");

        let jit_err = jit.call(fid, vec![], &mut NullCapabilities);
        assert!(
            matches!(jit_err, Err(CraneliftError::Trap { .. })),
            "JIT should trap in {fn_name}: {jit_err:?}"
        );
        let jit_report = jit
            .format_last_trap_with(|s| resolve_span(&sources, s))
            .expect("JIT trap report");

        let native_report = run_native_trap(&native_bin, &native_sidecar, fn_name);
        let wasm_report = run_wasm_trap(&wasm_path, &wasm_sidecar, fn_name);

        assert!(
            vm_report.contains(expected_substr),
            "{fn_name}: expected `{expected_substr}` in VM report:\n{vm_report}"
        );
        assert!(
            vm_report.contains("fixtures/traps.slime:"),
            "{fn_name}: missing file:line:col in VM report:\n{vm_report}"
        );
        assert_no_internal_temps(&vm_report, fn_name);

        if fn_name == "trig_call_depth" {
            // Check core header and top frame (recursive frames can differ only in depth check ordering).
            for (label, report) in [
                ("cranelift", &jit_report),
                ("native", &native_report),
                ("wasm32", &wasm_report),
            ] {
                assert!(
                    report.lines().next() == vm_report.lines().next(),
                    "{fn_name}: {label} header mismatch:\nVM:\n{vm_report}\n{label}:\n{report}"
                );
                assert!(
                    report.contains("fixtures/traps.slime:"),
                    "{fn_name}: {label} missing file:line:col:\n{report}"
                );
            }
        } else {
            assert_eq!(
                jit_report, vm_report,
                "{fn_name}: Cranelift != VM\nVM:\n{vm_report}\nCranelift:\n{jit_report}"
            );
            assert_eq!(
                native_report, vm_report,
                "{fn_name}: Native LLVM != VM\nVM:\n{vm_report}\nNative:\n{native_report}"
            );
            assert_eq!(
                wasm_report, vm_report,
                "{fn_name}: Wasm32 != VM\nVM:\n{vm_report}\nWasm32:\n{wasm_report}"
            );
        }
        if fn_name == "trig_add_ovf" {
            assert!(
                vm_report.contains("0: inner_add_ovf (fixtures/traps.slime:3:5)")
                    && vm_report.contains("1: mid_add_ovf (fixtures/traps.slime:6:5)")
                    && vm_report.contains("2: trig_add_ovf (fixtures/traps.slime:9:5)"),
                "unexpected call chain in trig_add_ovf:\n{vm_report}"
            );
        }
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn direct_mir_traps_and_multifile_spans_match_across_four_backends() {
    let f0 = "fn outer() -> i32 { middle() }\n";
    let f1 = "fn middle() -> i32 {\n    boom()\n}\nfn boom() -> i32 {\n    panic\n}\n";
    let mut sources = SourceMap::new();
    let id0 = sources.add_file("pkg_app/main.slime", f0);
    let id1 = sources.add_file("pkg_math/ops.slime", f1);

    let s_outer_fn = Span::new(id0.0, 0, f0.len() as u32);
    let s_call_mid = Span::new(id0.0, 20, 28);
    let s_mid_fn = Span::new(id1.0, 0, 33);
    let s_call_boom = Span::new(id1.0, 25, 31);
    let s_boom_fn = Span::new(id1.0, 34, f1.len() as u32);
    let s_panic = Span::new(id1.0, 57, 62);
    let s_other = Span::new(id1.0, 34, 41);

    let mut m = Module::new("multifile_traps");
    let e_id = m.enums.len() as u32;
    m.enums.push(EnumDef {
        id: slime_mir::EnumId(e_id),
        name: "State".into(),
        variants: vec![
            VariantDef {
                name: "A".into(),
                payload: vec![],
                span: s_boom_fn,
            },
            VariantDef {
                name: "B".into(),
                payload: vec![Type::I32],
                span: s_boom_fn,
            },
        ],
        is_copy: true,
        span: s_boom_fn,
    });
    let make_fn = |id: u32, name: &str, ret_ty: Type, span: Span, blocks: Vec<BasicBlock>, locals: Vec<LocalDecl>| {
        Function {
            id: FuncId(id),
            name: name.into(),
            locals,
            param_count: 0,
            param_takes: vec![],
            carried_transfer: vec![],
            ret_ty,
            blocks,
            entry_block: BlockId(0),
            is_pub: true,
            is_no_alloc: false,
            step_budget: None,
            is_real_time: false,
            is_may_park: false,
            is_worker_blocking: false,
            is_world_ctor: false,
            is_step: false,
            is_render: false,
            gpu_stage: None,
            needs: if name == "trig_cap" {
                slime_mir::CapabilitySet::from_names(["Clock"])
            } else {
                Default::default()
            },
            narrow_views: Default::default(),
            narrow_local_shapes: Default::default(),
            secret_locals: Default::default(),
            call_cleanup: Default::default(),
            trap_cleanup: Default::default(),
            gpu_io: vec![],
            span,
            lexical_scopes: vec![],
            return_loan_shared_mask: 0,
            return_loan_mut_mask: 0,
            is_fast_math: false,
            extern_c: None,
            intrinsic: None,
        }
    };

    // f0: outer -> middle
    m.functions.push(make_fn(
        0,
        "outer",
        Type::I32,
        s_outer_fn,
        vec![
            BasicBlock {
                id: BlockId(0),
                stmts: vec![],
                terminator: Terminator::Call {
                    callee: Operand::FuncRef(FuncId(1)),
                    args: vec![],
                    dst: Some(Place::local(slime_mir::LocalId(0))),
                    next: BlockId(1),
                    span: s_call_mid,
                },
            },
            BasicBlock {
                id: BlockId(1),
                stmts: vec![],
                terminator: Terminator::Return {
                    value: Operand::Copy(Place::local(slime_mir::LocalId(0))),
                    span: s_outer_fn,
                },
            },
        ],
        vec![LocalDecl {
            id: slime_mir::LocalId(0),
            name: "r".into(),
            ty: Type::I32,
            mutable: true,
            is_temporary: false,
            span: s_outer_fn,
        }],
    ));
    // f1: middle -> boom
    m.functions.push(make_fn(
        1,
        "middle",
        Type::I32,
        s_mid_fn,
        vec![
            BasicBlock {
                id: BlockId(0),
                stmts: vec![],
                terminator: Terminator::Call {
                    callee: Operand::FuncRef(FuncId(2)),
                    args: vec![],
                    dst: Some(Place::local(slime_mir::LocalId(0))),
                    next: BlockId(1),
                    span: s_call_boom,
                },
            },
            BasicBlock {
                id: BlockId(1),
                stmts: vec![],
                terminator: Terminator::Return {
                    value: Operand::Copy(Place::local(slime_mir::LocalId(0))),
                    span: s_mid_fn,
                },
            },
        ],
        vec![LocalDecl {
            id: slime_mir::LocalId(0),
            name: "r".into(),
            ty: Type::I32,
            mutable: true,
            is_temporary: false,
            span: s_mid_fn,
        }],
    ));
    // f2: boom -> Panic with assertion_messages
    m.assertion_messages.insert(s_panic, "boom panic".into());
    m.functions.push(make_fn(
        2,
        "boom",
        Type::I32,
        s_boom_fn,
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![],
            terminator: Terminator::Trap {
                code: TrapCode::Panic,
                span: s_panic,
            },
        }],
        vec![],
    ));
    // f3: unreachable
    m.functions.push(make_fn(
        3,
        "trig_unreach",
        Type::I32,
        s_boom_fn,
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![],
            terminator: Terminator::Unreachable { span: s_other },
        }],
        vec![],
    ));
    // f4: missing capability
    m.functions.push(make_fn(
        4,
        "trig_cap",
        Type::I32,
        s_boom_fn,
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![Statement::CapabilityCall {
                cap: "Clock".into(),
                method: "delta_ms".into(),
                args: vec![],
                dst: None,
                span: s_other,
            }],
            terminator: Terminator::Return {
                value: Operand::Const(ConstValue::I32(0)),
                span: s_boom_fn,
            },
        }],
        vec![],
    ));
    // f5: invalid enum tag via Downcast on variant A (tag 0) downcast to B (1)
    let mut bad_down = Place::local(slime_mir::LocalId(0));
    bad_down.projections.push(Projection::Downcast(1));
    bad_down.projections.push(Projection::Field(0));
    m.functions.push(make_fn(
        5,
        "trig_enum_tag",
        Type::I32,
        s_boom_fn,
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![Statement::Assign {
                place: Place::local(slime_mir::LocalId(0)),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Enum {
                        enum_id: slime_mir::EnumId(e_id),
                        variant: 0,
                    },
                    operands: vec![],
                },
                span: s_other,
            }],
            terminator: Terminator::Return {
                value: Operand::Copy(bad_down),
                span: s_other,
            },
        }],
        vec![LocalDecl {
            id: slime_mir::LocalId(0),
            name: "s".into(),
            ty: Type::Enum(slime_mir::EnumId(e_id)),
            mutable: true,
            is_temporary: false,
            span: s_boom_fn,
        }],
    ));

    // f6: noop callback for TablePairMut
    let tbl_tid = m.table_types.len() as u32;
    m.table_types.push(TableTypeDef {
        id: ElemTypeId(tbl_tid),
        name: "i32".into(),
        elem_ty: Type::I32,
        buffer: None,
    });
    let mut cb_fn = make_fn(
        6,
        "pair_cb",
        Type::Unit,
        s_boom_fn,
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![],
            terminator: Terminator::Return {
                value: Operand::Const(ConstValue::Unit),
                span: s_boom_fn,
            },
        }],
        vec![
            LocalDecl {
                id: slime_mir::LocalId(0),
                name: "a".into(),
                ty: Type::Ref {
                    inner: Box::new(Type::I32),
                    mutable: true,
                },
                mutable: false,
                is_temporary: false,
                span: s_boom_fn,
            },
            LocalDecl {
                id: slime_mir::LocalId(1),
                name: "b".into(),
                ty: Type::Ref {
                    inner: Box::new(Type::I32),
                    mutable: true,
                },
                mutable: false,
                is_temporary: false,
                span: s_boom_fn,
            },
        ],
    );
    cb_fn.param_count = 2;
    m.functions.push(cb_fn);

    m.tables.push(TableDef {
        id: TableId(0),
        name: "items".into(),
        elem_type: ElemTypeId(tbl_tid),
    });
    let handle_ty = Type::Handle(TableId(0));
    let tbl_ty = Type::Table(ElemTypeId(tbl_tid));
    let make_tbl_locals = || {
        vec![
            LocalDecl {
                id: slime_mir::LocalId(0),
                name: "t".into(),
                ty: tbl_ty.clone(),
                mutable: true,
                is_temporary: false,
                span: s_boom_fn,
            },
            LocalDecl {
                id: slime_mir::LocalId(1),
                name: "h".into(),
                ty: handle_ty.clone(),
                mutable: true,
                is_temporary: false,
                span: s_boom_fn,
            },
            LocalDecl {
                id: slime_mir::LocalId(2),
                name: "out".into(),
                ty: Type::I32,
                mutable: true,
                is_temporary: false,
                span: s_boom_fn,
            },
        ]
    };

    // f7: stale generational handle (remove + TableGet)
    m.functions.push(make_fn(
        7,
        "trig_stale_handle",
        Type::I32,
        s_boom_fn,
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![
                Statement::Assign {
                    place: Place::local(slime_mir::LocalId(0)),
                    rvalue: Rvalue::TableNew {
                        table_id: TableId(0),
                        capacity: Operand::Const(ConstValue::U32(4)),
                    },
                    span: s_boom_fn,
                },
                Statement::Assign {
                    place: Place::local(slime_mir::LocalId(1)),
                    rvalue: Rvalue::TableInsert {
                        table: Place::local(slime_mir::LocalId(0)),
                        value: Operand::Const(ConstValue::I32(7)),
                    },
                    span: s_boom_fn,
                },
                Statement::TableRemove {
                    table: Place::local(slime_mir::LocalId(0)),
                    handle: Operand::Copy(Place::local(slime_mir::LocalId(1))),
                    dst: None,
                    span: s_boom_fn,
                },
                Statement::Assign {
                    place: Place::local(slime_mir::LocalId(2)),
                    rvalue: Rvalue::TableGet {
                        table: Place::local(slime_mir::LocalId(0)),
                        handle: Operand::Copy(Place::local(slime_mir::LocalId(1))),
                    },
                    span: s_other,
                },
            ],
            terminator: Terminator::Return {
                value: Operand::Copy(Place::local(slime_mir::LocalId(2))),
                span: s_boom_fn,
            },
        }],
        make_tbl_locals(),
    ));

    // f8: aliased mutable pair (TablePairMut with h, h)
    m.functions.push(make_fn(
        8,
        "trig_aliased_pair",
        Type::I32,
        s_boom_fn,
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![
                Statement::Assign {
                    place: Place::local(slime_mir::LocalId(0)),
                    rvalue: Rvalue::TableNew {
                        table_id: TableId(0),
                        capacity: Operand::Const(ConstValue::U32(4)),
                    },
                    span: s_boom_fn,
                },
                Statement::Assign {
                    place: Place::local(slime_mir::LocalId(1)),
                    rvalue: Rvalue::TableInsert {
                        table: Place::local(slime_mir::LocalId(0)),
                        value: Operand::Const(ConstValue::I32(5)),
                    },
                    span: s_boom_fn,
                },
                Statement::TablePairMut {
                    table: Place::local(slime_mir::LocalId(0)),
                    handle_a: Operand::Copy(Place::local(slime_mir::LocalId(1))),
                    handle_b: Operand::Copy(Place::local(slime_mir::LocalId(1))),
                    callback: FuncId(6),
                    extra_args: vec![],
                    span: s_other,
                },
            ],
            terminator: Terminator::Return {
                value: Operand::Const(ConstValue::I32(0)),
                span: s_boom_fn,
            },
        }],
        make_tbl_locals(),
    ));

    // f9: wrong table handle (table 1 handle passed to table 0 remove)
    m.tables.push(TableDef {
        id: TableId(1),
        name: "other_items".into(),
        elem_type: ElemTypeId(tbl_tid),
    });
    m.functions.push(make_fn(
        9,
        "trig_wrong_table",
        Type::I32,
        s_boom_fn,
        vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![
                Statement::Assign {
                    place: Place::local(slime_mir::LocalId(0)),
                    rvalue: Rvalue::TableNew {
                        table_id: TableId(0),
                        capacity: Operand::Const(ConstValue::U32(4)),
                    },
                    span: s_boom_fn,
                },
                Statement::Assign {
                    place: Place::local(slime_mir::LocalId(1)),
                    rvalue: Rvalue::TableNew {
                        table_id: TableId(1),
                        capacity: Operand::Const(ConstValue::U32(4)),
                    },
                    span: s_boom_fn,
                },
                Statement::Assign {
                    place: Place::local(slime_mir::LocalId(2)),
                    rvalue: Rvalue::TableInsert {
                        table: Place::local(slime_mir::LocalId(1)),
                        value: Operand::Const(ConstValue::I32(9)),
                    },
                    span: s_boom_fn,
                },
                Statement::TableRemove {
                    table: Place::local(slime_mir::LocalId(0)),
                    handle: Operand::Copy(Place::local(slime_mir::LocalId(2))),
                    dst: None,
                    span: s_other,
                },
            ],
            terminator: Terminator::Return {
                value: Operand::Const(ConstValue::I32(0)),
                span: s_boom_fn,
            },
        }],
        vec![
            LocalDecl {
                id: slime_mir::LocalId(0),
                name: "t0".into(),
                ty: tbl_ty.clone(),
                mutable: true,
                is_temporary: false,
                span: s_boom_fn,
            },
            LocalDecl {
                id: slime_mir::LocalId(1),
                name: "t1".into(),
                ty: tbl_ty,
                mutable: true,
                is_temporary: false,
                span: s_boom_fn,
            },
            LocalDecl {
                id: slime_mir::LocalId(2),
                name: "h1".into(),
                ty: Type::Handle(TableId(0)),
                mutable: true,
                is_temporary: false,
                span: s_boom_fn,
            },
        ],
    ));

    // Multi-file DebugInfo verification follows.

    let dir = temp_dir("slime_t02_multifile");
    let native_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapSite,
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let native_em = emit_module_with_sources(&m, &native_opts, Some(&sources)).expect("emit multifile native IR");
    // Verify DebugInfo emits separate !DIFile nodes for both files.
    assert_eq!(native_em.llvm_ir.matches("!DIFile(").count(), 2);
    assert!(native_em.llvm_ir.contains("main.slime") && native_em.llvm_ir.contains("ops.slime"));

    let harness = r#"
#include <stdint.h>
#include <string.h>
extern int32_t outer(void);
extern int32_t trig_unreach(void);
extern int32_t trig_cap(void);
extern int32_t trig_enum_tag(void);
extern int32_t trig_stale_handle(void);
extern int32_t trig_aliased_pair(void);
extern int32_t trig_wrong_table(void);
int main(int argc, char **argv) {
  if (argc < 2) return 2;
  if (strcmp(argv[1], "outer") == 0) return outer();
  if (strcmp(argv[1], "trig_unreach") == 0) return trig_unreach();
  if (strcmp(argv[1], "trig_cap") == 0) return trig_cap();
  if (strcmp(argv[1], "trig_enum_tag") == 0) return trig_enum_tag();
  if (strcmp(argv[1], "trig_stale_handle") == 0) return trig_stale_handle();
  if (strcmp(argv[1], "trig_aliased_pair") == 0) return trig_aliased_pair();
  if (strcmp(argv[1], "trig_wrong_table") == 0) return trig_wrong_table();
  return 3;
}
"#;
    let (native_bin, native_sidecar) =
        compile_native_trap_bin(&dir, "multifile", &native_em.llvm_ir, &native_em.trap_table, harness);

    let wasm_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapSite,
        tree_shake: false,
        wasm_exports: [
            "outer",
            "trig_unreach",
            "trig_cap",
            "trig_enum_tag",
            "trig_stale_handle",
            "trig_aliased_pair",
            "trig_wrong_table",
        ]
            .into_iter()
            .map(String::from)
            .collect(),
        ..CodegenOptions::default()
    };
    let wasm_em = emit_module_with_sources(&m, &wasm_opts, Some(&sources)).expect("emit multifile wasm IR");
    let wasm_path = dir.join("multifile.wasm");
    compile_wasm(&wasm_em.llvm_ir, &wasm_path, &wasm_opts).expect("compile multifile wasm");
    let wasm_sidecar = write_trap_sidecar(&wasm_path, &wasm_em.trap_table).expect("write multifile sidecar");

    for (name, expect) in [
        ("outer", "boom panic"),
        ("trig_unreach", "entered unreachable code"),
        ("trig_cap", "capability call `Clock.delta_ms` failed"),
        ("trig_enum_tag", "invalid enum tag 0 (expected 1)"),
        ("trig_stale_handle", "stale handle (table 1, slot 0, got gen 1, expected gen 2)"),
        ("trig_aliased_pair", "aliased mutable pair (table 1, slot 0)"),
        ("trig_wrong_table", "handle belongs to table 2, expected table 1"),
    ] {
        let mut vm = Vm::new(&m);
        let mut jit = LiveSession::new(
            m.clone(),
            JitOptions {
                opt_level: "none",
                ..JitOptions::default()
            },
        )
        .expect("create multifile JIT");
        let fid = m.func_by_name(name).expect("multifile function").id;
        assert!(vm.call(fid, vec![], &mut NullCapabilities, None).is_err());
        let vm_rep = vm.format_last_trap_with(|s| resolve_span(&sources, s)).expect("VM report");
        assert!(jit.call(fid, vec![], &mut NullCapabilities).is_err());
        let jit_rep = jit.format_last_trap_with(|s| resolve_span(&sources, s)).expect("JIT report");
        let nat_rep = run_native_trap(&native_bin, &native_sidecar, name);
        let wasm_rep = run_wasm_trap(&wasm_path, &wasm_sidecar, name);

        assert!(vm_rep.contains(expect), "{name}: missing `{expect}` in:\n{vm_rep}");
        assert_eq!(jit_rep, vm_rep, "{name}: JIT != VM");
        assert_eq!(nat_rep, vm_rep, "{name}: Native != VM");
        assert_eq!(wasm_rep, vm_rep, "{name}: Wasm32 != VM");
        if name == "outer" {
            assert!(
                vm_rep.contains("0: boom (pkg_math/ops.slime:5:5)")
                    && vm_rep.contains("1: middle (pkg_math/ops.slime:2:5)")
                    && vm_rep.contains("2: outer (pkg_app/main.slime:1:21)"),
                "wrong multi-file stack:\n{vm_rep}"
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gpu_multifile_spans_and_naga_errors_preserve_file_id() {
    let mut gm = GpuModule::new("multifile_gpu");
    let bad_struct = gm.add_struct(GpuStructDef {
        name: "BadHost".into(),
        fields: vec![GpuStructField {
            name: "x".into(),
            ty: GpuType::f32(),
            binding: None,
        }],
        is_copy: false,
    });
    let expected_struct_span = GpuSpan {
        file: 1,
        start: 10,
        end: 24,
    };
    gm.set_struct_span(bad_struct, expected_struct_span);
    let verr = validate_gpu_module(&gm, &BackendLimits::default()).expect_err("expected validation error");
    assert_eq!(verr.span, Some(expected_struct_span));

    // Deliberately construct a Naga validation error on a compute entry point with file_id = 2.
    let mut gm2 = GpuModule::new("naga_err_gpu");
    let gid = gm2.add_global(GpuGlobalVar {
        name: "buf".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::RuntimeArray {
            elem: Box::new(GpuType::f32()),
        },
        source_table: None,
        source_column: None,
    });
    gm2.set_global_span(gid, GpuSpan { file: 2, start: 0, end: 12 });
    let entry_span = GpuSpan {
        file: 2,
        start: 20,
        end: 55,
    };
    let fid = gm2.add_function(GpuFunction {
        name: "bad_entry".into(),
        params: vec![GpuParam {
            name: "i".into(),
            ty: GpuType::u32(),
            binding: Some(GpuIoBinding::Builtin(slime_gpu::GpuBuiltin::GlobalInvocationId)),
            mutable: false,
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![GpuStmt::Return(Some(GpuExpr::Literal(GpuLiteral::F32(1.0))))],
    });
    gm2.set_func_span(fid, entry_span);
    let nerr = lower_and_emit(&gm2, &CompileOptions::default()).expect_err("expected Naga error");
    assert_eq!(nerr.kind, GpuErrorKind::NagaValidation);
    assert_eq!(nerr.span, Some(entry_span));
    assert!(!nerr.message.trim().is_empty());
}

#[test]
fn order_policy_release_wasm_keeps_zero_byte_overhead_and_writes_sidecar() {
    let src = fs::read_to_string(repo_root().join("packages/order_policy/src/lib.slime"))
        .expect("read order_policy");
    let mut sources = SourceMap::new();
    sources.add_file("packages/order_policy/src/lib.slime", &src);

    let mut module = slime_lower::compile_to_mir_with_profile(
        "order_policy",
        &src,
        BuildProfile::Release,
    )
    .expect("lower order_policy");
    verify_mir(&mut module).expect("verify order_policy");

    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::TrapCode,
        strip_wasm: true,
        host_allocator: false,
        profile: slime_mir::BuildProfile::Release,
        wasm_exports: vec![],
        export_aliases: vec![
            ("decide".into(), "order_policy_decide".into()),
            ("decide_code_ffi".into(), "order_policy_decide_code".into()),
            ("diff_cents_ffi".into(), "order_policy_diff_cents".into()),
        ],
        ..CodegenOptions::default()
    };
    let emitted = emit_module_with_sources(&module, &opts, Some(&sources)).expect("emit release IR");
    let dir = temp_dir("slime_t02_order_policy");
    let wasm_path = dir.join("order_policy.wasm");
    let artifact = compile_wasm(&emitted.llvm_ir, &wasm_path, &opts).expect("compile release wasm");
    let sidecar = write_trap_sidecar(&wasm_path, &emitted.trap_table).expect("write sidecar");
    assert!(sidecar.exists());
    let parsed = TrapTable::from_json(&fs::read_to_string(&sidecar).expect("read order_policy sidecar")).expect("valid JSON");
    assert!(!parsed.funcs.is_empty());
    assert_eq!(
        artifact.bytes, 734,
        "release order_policy.wasm grew from 734 B baseline to {} B",
        artifact.bytes
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn byte_array_subslice_reports_exact_bounds_trap() {
    let source = r#"
struct Packet { bytes: [u8; 3] }

pub fn local_oob(declared: u32) -> u32 {
    let payload = [65u8, 66u8, 67u8]
    let n = declared.to_usize()
    let body = payload[0usize..n]
    body.len().to_u32()
}

pub fn local_reversed() -> u32 {
    let payload = [65u8, 66u8, 67u8]
    let body = payload[2usize..1usize]
    body.len().to_u32()
}

pub fn field_oob(declared: u32) -> u32 {
    let p = Packet { bytes: [65u8, 66u8, 67u8] }
    let n = declared.to_usize()
    let body = p.bytes[0usize..n]
    body.len().to_u32()
}

pub fn utf8_oob(declared: u32) -> u32 {
    let label = "café!"
    let n = declared.to_usize()
    let body = label[0usize..n]
    body.len().to_u32()
}
"#;
    let module = compile_to_mir("byte_array_subslice", source).expect("lower fixture");
    for (name, args, expected) in [
        ("local_oob", vec![Value::U32(5)], "index 5 >= len 3"),
        ("local_reversed", vec![], "range start 2 > end 1"),
        ("field_oob", vec![Value::U32(5)], "index 5 >= len 3"),
        ("utf8_oob", vec![Value::U32(9)], "index out of bounds"),
    ] {
        let mut vm = Vm::new(&module);
        let fid = module.func_by_name(name).expect("fixture function").id;
        match vm.call(fid, args, &mut NullCapabilities, None) {
            Err(VmError::Trap {
                code: TrapCode::OutOfBounds,
                message,
                ..
            }) => assert_eq!(message, expected, "{name}"),
            other => panic!("expected OutOfBounds trap for {name}, got {other:?}"),
        }
    }
}
