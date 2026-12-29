//! End-to-end verification suite for the T11/T12/T13/T14/T18/T20/T21 `.slime` language surface:
//! - T18: scalar `f32`/`f64` `asin`/`acos` bit-exact 4-backend parity + `@fast_math` LLVM fast flags
//! - T11: private transitive `uses` inference, `pub fn` `E0315` + `MachineApplicable` fix, `test` sandbox,
//!   contextual `with { Cap: [dyn] provider }`
//! - T12: 50 compile-time data-race / concurrency negative tests + 4-backend parity for `AtomicU64`,
//!   `AtomicBool`, `Chan<T>`, `Lock<T>`, `tasks { spawn { ... } }`, and `par for` (`ParForReduce`)
//! - T13: `extern "c" fn`, `Ptr<T>`, `MutPtr<T>` gated to `trusted` (`E0221`) + `ExternFnDef` lowering
//! - T14: `Secret<T>` redaction in `print`/`println`/`dbg`/interpolation/`fmt_into` + nested types (`E0332`)
//! - T20: contextual `stored table<T>` / `stored Map<K, V>` + `sql_check.<T>("...")` (`E0334`)
//! - T21: `embed("relative/path")` bytes + path/symlink escape rejection (`E0333`)
//! - `format_source` idempotency for all new contextual syntax

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_check::{check_module_with_options, Edition, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_diagnostics::{Applicability, FileId};
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{lower_to_mir_with_embed_root, verify_mir, BuildProfile};
use slime_syntax::{format_source, parse_with_edition};
use slime_vm::{Value, Vm};

fn compile_mir_opts(
    name: &str,
    src: &str,
    pw: PointerWidth,
    ed: Edition,
    embed_root: Option<PathBuf>,
    trusted: bool,
) -> slime_mir::Module {
    let parsed = parse_with_edition(FileId(0), src, ed);
    assert!(!parsed.diagnostics.has_errors(), "{name} parse errors: {:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{name} hir errors: {:?}", hir.diagnostics);
    let check = check_module_with_options(&hir, pw, ed, embed_root.clone(), trusted);
    assert!(!check.diagnostics.has_errors(), "{name} check errors: {:?}", check.diagnostics);
    let mut mir = lower_to_mir_with_embed_root(name, &hir, &check, BuildProfile::Dev, embed_root)
        .unwrap_or_else(|e| panic!("{name} lower errors: {e:?}"));
    let v = verify_mir(&mut mir);
    assert!(v.is_ok(), "{name} MIR verify failed: {v:?}");
    mir
}

fn check_diags(src: &str, ed: Edition, embed_root: Option<PathBuf>, trusted: bool) -> Vec<slime_diagnostics::Diagnostic> {
    let parsed = parse_with_edition(FileId(0), src, ed);
    if parsed.diagnostics.has_errors() {
        return parsed.diagnostics.into_vec();
    }
    let hir = lower_module(ModuleId(0), &parsed.module);
    if hir.diagnostics.has_errors() {
        return hir.diagnostics.into_vec();
    }
    check_module_with_options(&hir, PointerWidth::W64, ed, embed_root, trusted)
        .diagnostics
        .into_vec()
}

fn diag_codes(diags: &[slime_diagnostics::Diagnostic]) -> Vec<String> {
    diags
        .iter()
        .filter(|d| d.severity == slime_diagnostics::Severity::Error)
        .filter_map(|d| d.code.as_ref().map(|c| c.as_str().to_owned()))
        .collect()
}

fn as_i32(v: Value) -> i32 {
    match v {
        Value::I32(x) => x,
        other => panic!("expected I32, got {other:?}"),
    }
}

fn as_u64(v: Value) -> u64 {
    match v {
        Value::U64(x) => x,
        other => panic!("expected U64, got {other:?}"),
    }
}

fn rt_tasks_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-tasks")
}

fn run_4_backends_i32(label: &str, src: &str, fns: &[(&str, i32)], link_rt_c: bool) {
    run_4_backends_i32_opts(label, src, fns, link_rt_c, true);
}

fn run_4_backends_i32_opts(
    label: &str,
    src: &str,
    fns: &[(&str, i32)],
    link_rt_c: bool,
    check_exact_vm_frees: bool,
) {
    let mir64 = compile_mir_opts(label, src, PointerWidth::W64, Edition::V05, None, false);
    let mir32 = compile_mir_opts(label, src, PointerWidth::W32, Edition::V05, None, false);

    // 1. VM (verifying no leaked handles/allocs)
    let mut vm = Vm::new(&mir64);
    for &(fname, want) in fns {
        let got = as_i32(vm.call_by_name(fname, vec![]).unwrap_or_else(|e| panic!("{label}::{fname} vm: {e:?}")));
        assert_eq!(got, want, "{label}::{fname} VM mismatch");
    }
    if check_exact_vm_frees {
        assert_eq!(
            vm.alloc_count, vm.free_count,
            "{label} VM leak: allocs={} frees={}",
            vm.alloc_count, vm.free_count
        );
    }

    // 2. Cranelift JIT (`--jit-verify`)
    let mut session = LiveSession::new(
        mir64.clone(),
        JitOptions { verify_mode: VerifyMode::Structural, verify_memory: true, ..Default::default() },
    )
    .unwrap_or_else(|e| panic!("{label} Cranelift compile failed: {e:?}"));
    for &(fname, want) in fns {
        let got = as_i32(session.call_by_name(fname, vec![]).unwrap_or_else(|e| panic!("{label}::{fname} jit: {e:?}")));
        assert_eq!(got, want, "{label}::{fname} Cranelift mismatch");
    }

    // 3. Native LLVM `-O0` ASan/UBSan + `-O3`
    let mut c_decls = String::new();
    let mut c_checks = String::new();
    for (idx, &(fname, want)) in fns.iter().enumerate() {
        c_decls.push_str(&format!("extern int32_t {fname}(void);\n"));
        c_checks.push_str(&format!("    if ({fname}() != {want}) return {};\n", idx + 1));
    }
    let harness = format!("#include <stdint.h>\n{c_decls}int main(void) {{\n{c_checks}    return 0;\n}}\n");
    let san_harness = format!(
        "{}\n{harness}", include_str!("sanitizer_trap.h")
    );
    for opt in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions { target: Target::Native, opt_level: opt, ..Default::default() };
        let ir = emit_module(&mir64, &opts).unwrap_or_else(|e| panic!("{label} emit native {opt:?}: {e:?}"));
        if opt == OptLevel::O0 {
            let dir = std::env::temp_dir().join(format!("slime_lang_{label}_asan_{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("mkdir");
            let ll = dir.join("mod.ll");
            let mc = dir.join("main.c");
            let bin = dir.join("bin");
            fs::write(&ll, &ir.llvm_ir).expect("write ll");
            fs::write(&mc, &san_harness).expect("write c");
            let mut cmd = Command::new("clang");
            // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
            // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); run the same harness
            // uninstrumented on Windows so the parity assertions still execute.
            cmd.args(["-O1", "-g", "-Wno-override-module"])
                .arg(&ll)
                .arg(&mc);
            #[cfg(not(target_os = "windows"))]
            cmd.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
            if link_rt_c {
                let rt = rt_tasks_dir();
                cmd.arg("-std=c11").arg("-I").arg(&rt).arg(rt.join("slime_tasks.c"));
                #[cfg(not(target_os = "windows"))]
                cmd.arg("-lpthread");
            }
            if ir.llvm_ir.contains("@slime_cap_clock_") {
                if !link_rt_c {
                    cmd.arg("-std=c11");
                }
                cmd.arg(rt_tasks_dir().join("../slime-rt-io/slime_cap_clock.c"));
            }
            #[cfg(target_os = "windows")]
            {
                // Runtime C sources include slime_win32.h from runtime/win32-compat.
                cmd.arg("-I").arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../runtime/win32-compat"));
            }
            #[cfg(not(target_os = "windows"))]
            cmd.arg("-lm");
            cmd.args(["-o"]).arg(&bin);
            let b = cmd.output().expect("clang asan");
            assert!(b.status.success(), "{label} ASan build failed:\n{}", String::from_utf8_lossy(&b.stderr));
            let r = Command::new(&bin)
                .env("ASAN_OPTIONS", "halt_on_error=1:detect_leaks=0")
                .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
                .output()
                .expect("run asan");
            let _ = fs::remove_dir_all(&dir);
            assert!(r.status.success(), "{label} ASan run failed: {:?} {}", r.status, String::from_utf8_lossy(&r.stderr));
        }
        let out_bin = std::env::temp_dir().join(format!("slime_lang_{label}_{opt:?}_{}", std::process::id()));
        let bin = compile_native(&ir.llvm_ir, &out_bin, &opts, Some(&harness))
            .unwrap_or_else(|e| panic!("{label} compile native {opt:?}: {e:?}"));
        let r = Command::new(&bin.path).output().expect("run native");
        let _ = fs::remove_file(&bin.path);
        assert!(r.status.success(), "{label} native {opt:?} failed: {:?} {}", r.status, String::from_utf8_lossy(&r.stderr));
    }

    // 4. Freestanding `wasm32` via Node.js
    let w_opts = CodegenOptions { target: Target::Wasm32, opt_level: OptLevel::O3, ..Default::default() };
    let w_ir = emit_module(&mir32, &w_opts).unwrap_or_else(|e| panic!("{label} emit wasm: {e:?}"));
    let w_dir = std::env::temp_dir().join(format!("slime_lang_{label}_wasm_{}", std::process::id()));
    let _ = fs::remove_dir_all(&w_dir);
    fs::create_dir_all(&w_dir).expect("mkdir wasm");
    let w_path = w_dir.join("mod.wasm");
    let wasm = compile_wasm(&w_ir.llvm_ir, &w_path, &w_opts)
        .unwrap_or_else(|e| panic!("{label} compile wasm: {e:?}"));
    let mut js_checks = String::new();
    for (idx, &(fname, want)) in fns.iter().enumerate() {
        js_checks.push_str(&format!(
            "const g{idx} = ex.{fname}();\nif (g{idx} !== {want}) {{ console.error('{fname}: ' + g{idx} + ' != {want}'); process.exit(1); }}\n"
        ));
    }
    let js = format!(
        "const fs = require('fs');\nconst bytes = fs.readFileSync({:?});\nWebAssembly.instantiate(bytes, {{}}).then(({{instance}}) => {{ const ex = instance.exports;\n{js_checks}}});\n",
        wasm.path.to_string_lossy()
    );
    let node = Command::new("node").args(["-e", &js]).output().expect("run node");
    let _ = fs::remove_dir_all(&w_dir);
    assert!(node.status.success(), "{label} wasm32 failed:\n{}", String::from_utf8_lossy(&node.stderr));
}

#[test]
fn t18_scalar_asin_acos_parity_and_fast_math() {
    let src = r#"
pub fn precise_asin_f32(x: f32) -> f32 { asin(x) }
pub fn precise_acos_f32(x: f32) -> f32 { acos(x) }
pub fn precise_asin_f64(x: f64) -> f64 { asin(x) }
pub fn precise_acos_f64(x: f64) -> f64 { acos(x) }

@fast_math
pub fn fast_asin_f32(x: f32) -> f32 { asin(x) }
@fast_math
pub fn fast_acos_f64(x: f64) -> f64 { acos(x) }
"#;
    let mir64 = compile_mir_opts("t18_asin", src, PointerWidth::W64, Edition::V05, None, false);
    let mir32 = compile_mir_opts("t18_asin", src, PointerWidth::W32, Edition::V05, None, false);

    let fast_fn = mir64.functions.iter().find(|f| f.name == "fast_asin_f32").expect("fast_asin_f32");
    assert!(fast_fn.is_fast_math, "@fast_math must propagate to MIR Function::is_fast_math");
    let fast_stub = mir64.functions.iter().find(|f| f.name == "__slime_asin_f32_fast").expect("fast stub");
    assert!(fast_stub.is_fast_math, "@fast_math must propagate onto asin wrapper stub per #212");

    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&mir64, &opts).expect("emit native");
    assert!(ir.llvm_ir.contains("call fast float @__slime_cr_asinf"), "expected fast __slime_cr_asinf:\n{}", ir.llvm_ir);
    assert!(ir.llvm_ir.contains("call fast double @__slime_cr_acos"), "expected fast __slime_cr_acos:\n{}", ir.llvm_ir);
    assert!(ir.llvm_ir.contains("@__slime_cr_asinf"), "precise asin_f32 must use 0-ULP __slime_cr_asinf");
    assert!(ir.llvm_ir.contains("@__slime_cr_acos"), "precise acos_f64 must use 0-ULP __slime_cr_acos");

    let w_opts = CodegenOptions { target: Target::Wasm32, opt_level: OptLevel::O3, ..Default::default() };
    let w_ir = emit_module(&mir32, &w_opts).expect("emit wasm");
    assert!(w_ir.llvm_ir.contains("@__slime_cr_asinf"), "wasm32 must use __slime_cr_asinf");

    let xs_f32 = [-1.0f32, -0.5, 0.0, 0.25, 0.5, 0.875, 1.0];
    let xs_f64 = [-1.0f64, -0.5, 0.0, 0.25, 0.5, 0.875, 1.0];

    let mut vm = Vm::new(&mir64);
    let mut jit = LiveSession::new(
        mir64.clone(),
        JitOptions { verify_mode: VerifyMode::Structural, verify_memory: true, ..Default::default() },
    )
    .expect("jit");

    let mut c_body = String::new();
    let mut js_body = String::new();
    for (i, &x) in xs_f32.iter().enumerate() {
        let want_s = match vm.call_by_name("precise_asin_f32", vec![Value::F32(x)]).expect("vm asin f32") {
            Value::F32(g) => g.to_bits(),
            other => panic!("{other:?}"),
        };
        let want_c = match vm.call_by_name("precise_acos_f32", vec![Value::F32(x)]).expect("vm acos f32") {
            Value::F32(g) => g.to_bits(),
            other => panic!("{other:?}"),
        };
        match jit.call_by_name("precise_asin_f32", vec![Value::F32(x)]).expect("jit asin f32") {
            Value::F32(g) => assert_eq!(g.to_bits(), want_s, "jit asin_f32({x})"),
            other => panic!("{other:?}"),
        }
        match jit.call_by_name("precise_acos_f32", vec![Value::F32(x)]).expect("jit acos f32") {
            Value::F32(g) => assert_eq!(g.to_bits(), want_c, "jit acos_f32({x})"),
            other => panic!("{other:?}"),
        }
        c_body.push_str(&format!(
            "  if (f32b(precise_asin_f32(bf32({}u))) != {want_s}u) return {};\n",
            x.to_bits(),
            i + 1
        ));
        c_body.push_str(&format!(
            "  if (f32b(precise_acos_f32(bf32({}u))) != {want_c}u) return {};\n",
            x.to_bits(),
            i + 20
        ));
        js_body.push_str(&format!(
            "f32v[0] = ex.precise_asin_f32({x}); if (u32v[0] !== {want_s}) process.exit({});\n",
            i + 1
        ));
        js_body.push_str(&format!(
            "f32v[0] = ex.precise_acos_f32({x}); if (u32v[0] !== {want_c}) process.exit({});\n",
            i + 20
        ));
    }
    for (i, &x) in xs_f64.iter().enumerate() {
        let want_s = match vm.call_by_name("precise_asin_f64", vec![Value::F64(x)]).expect("vm asin f64") {
            Value::F64(g) => g.to_bits(),
            other => panic!("{other:?}"),
        };
        let want_c = match vm.call_by_name("precise_acos_f64", vec![Value::F64(x)]).expect("vm acos f64") {
            Value::F64(g) => g.to_bits(),
            other => panic!("{other:?}"),
        };
        match jit.call_by_name("precise_asin_f64", vec![Value::F64(x)]).expect("jit asin f64") {
            Value::F64(g) => assert_eq!(g.to_bits(), want_s, "jit asin_f64({x})"),
            other => panic!("{other:?}"),
        }
        match jit.call_by_name("precise_acos_f64", vec![Value::F64(x)]).expect("jit acos f64") {
            Value::F64(g) => assert_eq!(g.to_bits(), want_c, "jit acos_f64({x})"),
            other => panic!("{other:?}"),
        }
        c_body.push_str(&format!(
            "  if (f64b(precise_asin_f64(bf64({}ULL))) != {want_s}ULL) return {};\n",
            x.to_bits(),
            i + 40
        ));
        c_body.push_str(&format!(
            "  if (f64b(precise_acos_f64(bf64({}ULL))) != {want_c}ULL) return {};\n",
            x.to_bits(),
            i + 60
        ));
        js_body.push_str(&format!(
            "f64v[0] = ex.precise_asin_f64({x}); if (u64v[0] !== {want_s}n) process.exit({});\n",
            i + 40
        ));
        js_body.push_str(&format!(
            "f64v[0] = ex.precise_acos_f64({x}); if (u64v[0] !== {want_c}n) process.exit({});\n",
            i + 60
        ));
    }

    let c_src = format!(
        "#include <stdint.h>\n#include <string.h>\n\
         static float bf32(uint32_t b){{float x;memcpy(&x,&b,4);return x;}}\n\
         static uint32_t f32b(float x){{uint32_t b;memcpy(&b,&x,4);return b;}}\n\
         static double bf64(uint64_t b){{double x;memcpy(&x,&b,8);return x;}}\n\
         static uint64_t f64b(double x){{uint64_t b;memcpy(&b,&x,8);return b;}}\n\
         extern float precise_asin_f32(float); extern float precise_acos_f32(float);\n\
         extern double precise_asin_f64(double); extern double precise_acos_f64(double);\n\
         int main(void){{\n{c_body}  return 0;\n}}\n"
    );
    let out_bin = std::env::temp_dir().join(format!("slime_t18_bin_{}", std::process::id()));
    let bin = compile_native(&ir.llvm_ir, &out_bin, &opts, Some(&c_src)).expect("native compile");
    let r = Command::new(&bin.path).output().expect("native run");
    let _ = fs::remove_file(&bin.path);
    assert!(r.status.success(), "native t18 failed: {:?}", r.status);

    let w_dir = std::env::temp_dir().join(format!("slime_t18_wasm_{}", std::process::id()));
    let _ = fs::remove_dir_all(&w_dir);
    fs::create_dir_all(&w_dir).expect("mkdir");
    let wasm = compile_wasm(&w_ir.llvm_ir, &w_dir.join("mod.wasm"), &w_opts).expect("wasm compile");
    let js = format!(
        "const fs = require('fs');\n\
         const buf = new ArrayBuffer(8); const f32v = new Float32Array(buf); const u32v = new Uint32Array(buf);\n\
         const f64v = new Float64Array(buf); const u64v = new BigUint64Array(buf);\n\
         WebAssembly.instantiate(fs.readFileSync({:?}), {{}}).then(({{instance}}) => {{ const ex = instance.exports;\n{js_body}}});\n",
        wasm.path.to_string_lossy()
    );
    let node = Command::new("node").args(["-e", &js]).output().expect("node");
    let _ = fs::remove_dir_all(&w_dir);
    assert!(node.status.success(), "wasm t18 failed: {:?} {}", node.status, String::from_utf8_lossy(&node.stderr));
}

#[test]
fn t11_private_inference_pub_boundary_fix_test_sandbox_and_with_bindings() {
    // 1. Private helpers infer transitive `uses { Clock }`; `pub fn` requires explicit `uses { Clock }`.
    let inferred_ok = r#"
fn inner() -> f32 { Clock.delta_secs() }
fn mid() -> f32 { inner() }
pub fn entry() -> f32 uses { Clock } { mid() }
"#;
    assert!(check_diags(inferred_ok, Edition::V05, None, false).iter().all(|d| d.severity != slime_diagnostics::Severity::Error));

    // 2. Missing `uses { Clock }` on `pub fn` emits `E0315` with a `MachineApplicable` Suggestion.
    let pub_missing = r#"
fn helper() -> f32 { Clock.delta_secs() }
pub fn exposed() -> f32 { helper() }
"#;
    let diags = check_diags(pub_missing, Edition::V05, None, false);
    let e0315 = diags.iter().find(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0315")).expect("expected E0315");
    assert!(e0315.message.contains("requires explicit `uses { Clock }`"), "msg: {}", e0315.message);
    assert!(
        e0315.suggestions.iter().any(|s| s.applicability == Applicability::MachineApplicable && s.replacement.contains("uses { Clock }")),
        "expected MachineApplicable suggestion, got {:?}",
        e0315.suggestions
    );

    // 3. `test "..."` allows `Console` by default, rejects `Clock` unless explicitly allowed.
    let test_console_ok = r#"
test "console ok" {
    println("hi")
}
"#;
    assert!(diag_codes(&check_diags(test_console_ok, Edition::V05, None, false)).is_empty());

    let test_clock_err = r#"
test "no ambient clock" {
    let _t = Clock.delta_secs()
}
"#;
    let tcodes = diag_codes(&check_diags(test_clock_err, Edition::V05, None, false));
    assert!(tcodes.iter().any(|c| c == "E0315"), "expected E0315 in test, got {tcodes:?}");

    // 4. Contextual `with { Cap: provider }` and `with { Cap: dyn provider }`.
    let with_src = r#"
@copy
struct FakeClock { t: f64 }
fn need_clock() -> f64 uses { Clock } { 1.0f64 }
pub fn run_with() -> f64 {
    let fc = FakeClock { t: 42.0f64 }
    let a = with { Clock: fc } { need_clock() }
    let b = with { Clock: dyn fc } { need_clock() }
    a + b
}
"#;
    assert!(diag_codes(&check_diags(with_src, Edition::V05, None, false)).is_empty(), "with bindings should pass");
}

#[test]
fn t12_fifty_data_race_and_concurrency_negative_tests() {
    let mut cases: Vec<(&str, String, &'static str)> = Vec::new();
    let add = |cases: &mut Vec<(&str, String, &'static str)>, name: &'static str, src: String, code: &'static str| {
        cases.push((name, src, code));
    };

    // 1..5: MutPtr / Ptr / mut capture / parent mut aliasing / spawn outside tasks
    add(&mut cases, "mut_ptr_capture", "@!trusted\npub fn f(p: MutPtr<i32>) { tasks { spawn { let _q = p } } }".into(), "E0420");
    add(&mut cases, "ptr_capture", "@!trusted\npub fn f(p: Ptr<i32>) { tasks { spawn { let _q = p } } }".into(), "E0422");
    add(&mut cases, "mut_capture_assign", "pub fn f() { let mut x = 0i32\ntasks { spawn { x = 1i32 } } }".into(), "E0421");
    add(&mut cases, "two_task_write_race", "pub fn f() { let mut x = 0i32\ntasks { spawn { x = 1i32 }\nspawn { x = 2i32 } } }".into(), "E0421");
    add(&mut cases, "spawn_outside_tasks", "pub fn f() { spawn { let _x = 1i32 } }".into(), "E0424");

    // 6..10: parent mut + read-write races + @linear without @on_cancel + par without for
    add(&mut cases, "parent_mut_while_borrowed", "pub fn f() { let mut x = 1i32\ntasks { spawn { let _y = x }\nx = 2i32 } }".into(), "E0421");
    add(&mut cases, "read_then_write_race", "pub fn f() { let mut x = 1i32\ntasks { spawn { let _a = x }\nspawn { x = 3i32 } } }".into(), "E0421");
    add(&mut cases, "write_then_read_race", "pub fn f() { let mut x = 1i32\ntasks { spawn { x = 3i32 }\nspawn { let _a = x } } }".into(), "E0421");
    add(&mut cases, "linear_without_on_cancel", "@linear struct Handle { id: i32 }\npub fn f(h: Handle) { tasks { spawn { let _k = h } } }".into(), "E0423");
    add(&mut cases, "mut_compound_assign", "pub fn f() { let mut x = 0i32\ntasks { spawn { x += 1i32 } } }".into(), "E0421");

    // 11..20: non-Sync captures inside `spawn { ... }`
    let non_sync_types = [
        ("fn_mut_capture", "FnMut(i32) -> i32"),
        ("fn_once_capture", "FnOnce(i32) -> i32"),
        ("box_dyn_capture", "Box<dyn TraitA>"),
        ("fn_unboxed_capture", "fn(i32) -> i32"),
        ("vec_mut_ptr_capture", "Vec<MutPtr<i32>>"),
        ("opt_ptr_capture", "Option<Ptr<i32>>"),
        ("tuple_mut_ptr_capture", "(i32, MutPtr<i32>)"),
        ("struct_ptr_capture", "WrapPtr"),
        ("enum_ptr_capture", "EnumPtr"),
        ("secret_ptr_capture", "Secret<Ptr<i32>>"),
    ];
    for (name, ty) in non_sync_types {
        let src = format!(
            "@!trusted\ntrait TraitA {{ fn run(self) -> i32 }}\nstruct WrapPtr {{ p: Ptr<i32> }}\nenum EnumPtr {{ One(MutPtr<i32>), None }}\npub fn f(v: {ty}) {{ tasks {{ spawn {{ let _c = v }} }} }}"
        );
        cases.push((name, src, "E0422"));
    }

    // 21..32: non-Send `Chan<T>` payloads
    let non_send_chan = [
        ("chan_mut_ptr", "MutPtr<i32>"),
        ("chan_ptr", "Ptr<i32>"),
        ("chan_str", "str"),
        ("chan_slice", "[i32]"),
        ("chan_fn_mut", "FnMut(i32) -> i32"),
        ("chan_fn_once", "FnOnce(i32) -> i32"),
        ("chan_box_dyn", "Box<dyn TraitA>"),
        ("chan_linear", "LinHandle"),
        ("chan_wrap_ptr", "WrapPtr"),
        ("chan_opt_mut_ptr", "Option<MutPtr<i32>>"),
        ("chan_tuple_ptr", "(i32, Ptr<i32>)"),
        ("chan_vec_ptr", "Vec<Ptr<i32>>"),
    ];
    for (name, ty) in non_send_chan {
        let src = format!(
            "@!trusted\ntrait TraitA {{ fn run(self) -> i32 }}\n@linear struct LinHandle {{ id: i32 }}\nstruct WrapPtr {{ p: Ptr<i32> }}\npub fn f() {{ let _c: Chan<{ty}> = Chan.bounded(4usize) }}"
        );
        cases.push((name, src, "E0425"));
    }

    // 33..42: non-Send `Lock<T>` payloads
    let non_send_lock = [
        ("lock_mut_ptr", "MutPtr<i32>"),
        ("lock_ptr", "Ptr<i32>"),
        ("lock_str", "str"),
        ("lock_slice", "[i32]"),
        ("lock_fn_mut", "FnMut(i32) -> i32"),
        ("lock_fn_once", "FnOnce(i32) -> i32"),
        ("lock_box_dyn", "Box<dyn TraitA>"),
        ("lock_linear", "LinHandle"),
        ("lock_wrap_ptr", "WrapPtr"),
        ("lock_opt_mut_ptr", "Option<MutPtr<i32>>"),
    ];
    for (name, ty) in non_send_lock {
        let src = format!(
            "@!trusted\ntrait TraitA {{ fn run(self) -> i32 }}\n@linear struct LinHandle {{ id: i32 }}\nstruct WrapPtr {{ p: Ptr<i32> }}\npub fn f(v: {ty}) {{ let _l = Lock.new(v) }}"
        );
        cases.push((name, src, "E0425"));
    }

    // 43..50: `par for` & `Lock.with` safety errors
    add(&mut cases, "par_for_outer_mut", "pub fn f(xs: [i32; 4]) -> i32 { let mut acc = 0i32\npar for x in xs { acc += x\nx } }".into(), "E0421");
    add(&mut cases, "par_for_outer_assign", "pub fn f(xs: [i32; 4]) -> i32 { let mut s = 0i32\npar for x in xs { s = x\nx } }".into(), "E0421");
    add(&mut cases, "par_for_ptr_capture", "@!trusted\npub fn f(xs: [i32; 4], p: Ptr<i32>) -> i32 { par for x in xs { let _q = p\nx } }".into(), "E0422");
    add(&mut cases, "par_for_mut_ptr_capture", "@!trusted\npub fn f(xs: [i32; 4], p: MutPtr<i32>) -> i32 { par for x in xs { let _q = p\nx } }".into(), "E0422");
    add(&mut cases, "par_for_linear_capture", "@linear struct L { v: i32 }\npub fn f(xs: [i32; 4], l: L) -> i32 { par for x in xs { let _q = l\nx } }".into(), "E0422");
    add(&mut cases, "par_for_scalar_iter", "pub fn f() -> i32 { par for x in 42i32 { x } }".into(), "E0301");
    add(&mut cases, "par_for_struct_reduce", "@copy struct Pair { a: i32, b: i32 }\npub fn f(xs: [i32; 4]) -> Pair { par for x in xs { Pair { a: x, b: x } } }".into(), "E0301");
    add(&mut cases, "lock_with_non_closure", "pub fn f(cb: Fn(mut i64) -> i64) -> i64 { let l = Lock.new(1i64)\nl.with(cb) }".into(), "E0422");

    assert_eq!(cases.len(), 50, "must have exactly 50 negative concurrency tests");
    for (name, src, want_code) in cases {
        let codes = diag_codes(&check_diags(&src, Edition::V05, None, false));
        assert!(
            codes.iter().any(|c| c == want_code),
            "case `{name}` expected {want_code}, got {codes:?}\n{src}"
        );
    }
}

#[test]
fn t12_conc_and_par_for_4_backend_parity() {
    let src = r#"
pub fn run_atomics() -> i32 {
    let a = AtomicU64.new(10u64)
    let prev = a.fetch_add(5u64)
    let cas = a.compare_exchange(15u64, 42u64)
    let cur = a.load()
    a.store(100u64)
    let fin = a.load()

    let b = AtomicBool.new(false)
    let was = b.swap(true)
    let now = b.load()
    b.store(false)
    let after = b.load()

    let b_score = (if was { 1i32 } else { 0i32 }) +
        (if now { 2i32 } else { 0i32 }) +
        (if after { 4i32 } else { 0i32 })
    (prev + cas + cur + fin).to_i32() + b_score
}

pub fn run_chan_lock_tasks() -> i32 {
    let ch: Chan<u64> = Chan.bounded(4usize)
    let _s1 = ch.send(11u64)
    let _s2 = ch.send(31u64)
    let v1 = match ch.recv() {
        Some(x) => x,
        None => 0u64,
    }
    let v2 = match ch.recv() {
        Some(x) => x,
        None => 0u64,
    }
    let empty_rc = ch.try_recv()
    ch.close()

    let lk = Lock.new(10i64)
    let lk_out = lk.with(|mut x| {
        x = x + 7i64
        x
    })

    let shared = AtomicU64.new(0u64)
    tasks {
        spawn { let _p = shared.fetch_add(13u64) }
        spawn { let _p = shared.fetch_add(29u64) }
    }
    let tsum = shared.load()

    (v1 + v2 + tsum).to_i32() + empty_rc + lk_out.to_i32()
}

pub fn run_par_for_range() -> i32 {
    let sum = par for i in 0u64..1000u64 {
        (i * 3u64 + 1u64)
    }
    sum.to_i32()
}

pub fn run_par_for_array() -> i32 {
    let arr = [1i32, 2i32, 3i32, 4i32, 5i32, 6i32, 7i32, 8i32]
    par for x in arr { x * x }
}
"#;
    // Expected values:
    // run_atomics: prev=10, cas=15, cur=42, fin=100 -> 167; b_score=0+2+0=2 -> 169
    // run_chan_lock_tasks: v1+v2=42, tsum=42, empty_rc=0, lk_out=17 -> 101
    // run_par_for_range: sum_{i=0..999} (3i+1) = 3*(999*1000/2) + 1000 = 1499500
    // run_par_for_array: 1+4+9+16+25+36+49+64 = 204
    let mir = compile_mir_opts("t12_check", src, PointerWidth::W64, Edition::V05, None, false);
    assert!(
        mir.functions.iter().any(|f| matches!(f.intrinsic, Some(slime_mir::MirIntrinsic::ParForReduce { .. }))),
        "par for range must lower directly to MirIntrinsic::ParForReduce"
    );
    assert!(
        mir.functions.iter().any(|f| matches!(f.intrinsic, Some(slime_mir::MirIntrinsic::TaskScopeRun { .. }))),
        "tasks {{ spawn }} must lower directly to MirIntrinsic::TaskScopeRun"
    );
    run_4_backends_i32(
        "t12_conc",
        src,
        &[
            ("run_atomics", 169),
            ("run_chan_lock_tasks", 101),
            ("run_par_for_range", 1_499_500),
            ("run_par_for_array", 204),
        ],
        true,
    );

    // Also verify bit-identical `f64` `ParForReduce` across threads = 0 (auto), 1, 2, 4, 8, 16 on VM + JIT + native!
    let f64_src = r#"
pub fn par_f64_sum() -> u64 {
    let s = par for i in 0u64..1000u64 {
        1.0f64 / (i.to_f64() + 1.0f64)
    }
    s.to_bits()
}
pub fn par_f32_short() -> u64 {
    let s = par for i in 0usize..4usize {
        1.0f32 / (i.to_f32() + 1.0f32)
    }
    s.to_bits().to_u64()
}
"#;
    let fmir = compile_mir_opts("t12_f64", f64_src, PointerWidth::W64, Edition::V05, None, false);
    let mut vm = Vm::new(&fmir);
    let vm_bits = as_u64(vm.call_by_name("par_f64_sum", vec![]).expect("vm f64"));
    let vm_short_bits = as_u64(vm.call_by_name("par_f32_short", vec![]).expect("vm short f32"));
    let par_fns: Vec<_> = fmir
        .functions
        .iter()
        .filter(|f| matches!(f.intrinsic, Some(slime_mir::MirIntrinsic::ParForReduce { .. })))
        .map(|f| f.id)
        .collect();
    assert_eq!(par_fns.len(), 2);
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let mut prev_bits = None;
    for threads in [0u64, 1, 2, 4, 8, 16] {
        let mut tm = fmir.clone();
        // Patch the `threads` argument inside both functions to test auto (0) and 1..16 threads.
        for f in &mut tm.functions {
            if f.name == "par_f64_sum" || f.name == "par_f32_short" {
                for bb in &mut f.blocks {
                    if let slime_mir::Terminator::Call { callee: slime_mir::Operand::FuncRef(fid), args, .. } = &mut bb.terminator {
                        if par_fns.contains(fid) {
                            args[0] = slime_mir::Operand::Const(slime_mir::ConstValue::U64(threads));
                        }
                    }
                }
            }
        }
        let mut jit = LiveSession::new(tm.clone(), JitOptions::default()).expect("jit compile");
        let jit_bits = as_u64(jit.call_by_name("par_f64_sum", vec![]).expect("jit f64"));
        let jit_short_bits = as_u64(jit.call_by_name("par_f32_short", vec![]).expect("jit short f32"));
        assert_eq!(jit_bits, vm_bits, "JIT par_f64_sum mismatch on threads={threads}");
        assert_eq!(jit_short_bits, vm_short_bits, "JIT par_f32_short mismatch on threads={threads}");
        let ir = emit_module(&tm, &opts).expect("emit");
        let c_src = format!(
            "#include <stdint.h>\nextern uint64_t par_f64_sum(void);\nextern uint64_t par_f32_short(void);\nint main(void) {{ return (par_f64_sum() == {vm_bits}ULL && par_f32_short() == {vm_short_bits}ULL) ? 0 : 1; }}\n"
        );
        let out_bin = std::env::temp_dir().join(format!("slime_pf_t{threads}_{}", std::process::id()));
        let bin = compile_native(&ir.llvm_ir, &out_bin, &opts, Some(&c_src)).expect("compile");
        let r = Command::new(&bin.path).output().expect("run");
        let _ = fs::remove_file(&bin.path);
        assert!(r.status.success(), "native par_for mismatch on threads={threads} vs VM bits {vm_bits}/{vm_short_bits}");
        if let Some(pb) = prev_bits {
            assert_eq!(pb, vm_bits);
        }
        prev_bits = Some(vm_bits);
    }
}

#[test]
fn t13_extern_c_gating_and_mir_lowering() {
    let untrusted = r#"
extern "c" fn slime_c_probe(ro: Ptr<u8>, rw: MutPtr<u8>) -> i32
pub fn use_it(ro: Ptr<u8>, rw: MutPtr<u8>) -> i32 {
    slime_c_probe(ro, rw)
}
"#;
    let diags = check_diags(untrusted, Edition::V05, None, false);
    assert!(
        diags.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0221") && d.helps.iter().any(|h| h.contains("slime.toml"))),
        "expected E0221 with slime.toml hint, got {diags:?}"
    );

    let trusted = format!("@!trusted\n{untrusted}");
    let mir = compile_mir_opts("t13_trusted", &trusted, PointerWidth::W64, Edition::V05, None, false);
    assert_eq!(mir.extern_fns.len(), 1, "expected 1 ExternFnDef");
    let ext = &mir.extern_fns[0];
    assert_eq!(ext.symbol, "slime_c_probe");
    assert_eq!(ext.param_is_mut_ptr, vec![false, true]);
    assert!(mir.functions.iter().any(|f| f.name == "slime_c_probe" && f.extern_c == Some(ext.id)));
}

#[test]
fn t14_secret_redaction_and_explicit_expose() {
    let nested_bad_cases = [
        r#"pub fn f() { let s = Secret.new("tok"); println(s) }"#,
        r#"pub fn f() { let s = Secret.new("tok"); print(s) }"#,
        r#"pub fn f() { let s = Secret.new("tok"); let _d = dbg(s) }"#,
        r#"pub fn f() { let s = Secret.new("tok"); let _m = "{s}" }"#,
        r#"struct Cred { key: Secret<str> }
pub fn f(c: Cred) { println(c) }"#,
        r#"enum Auth { Token(Secret<str>), None }
pub fn f(a: Auth) { let _m = "{a}" }"#,
    ];
    for (i, src) in nested_bad_cases.iter().enumerate() {
        let codes = diag_codes(&check_diags(src, Edition::V05, None, false));
        assert!(codes.iter().any(|c| c == "E0332"), "t14 case {i} expected E0332, got {codes:?}\n{src}");
    }

    let expose_ok = r#"
pub fn check_exposed() -> i32 {
    let s = Secret.new(42i32)
    s.expose_secret()
}
"#;
    run_4_backends_i32("t14_secret", expose_ok, &[("check_exposed", 42)], false);
}

#[test]
fn t20_stored_and_sql_check_and_t21_embed() {
    // T20: valid SQL + `stored` types
    let t20_ok = r#"
struct User { id: i64, name: string, email: string }
pub fn query_len() -> i32 {
    let q = sql_check.<User>("SELECT id, name FROM users WHERE email = :email")
    q.len().to_i32()
}
pub fn use_stored(t: stored table<User>, m: stored Map<i64, User>) -> i32 {
    t.len().to_i32() + m.len().to_i32()
}
"#;
    let mir = compile_mir_opts("t20_ok", t20_ok, PointerWidth::W64, Edition::V05, None, false);
    let mut vm = Vm::new(&mir);
    assert_eq!(as_i32(vm.call_by_name("query_len", vec![]).expect("vm sql")), 47);

    // T20: unknown column & `:param` emit E0334 with edit-distance hint
    let t20_bad = r#"
struct User { id: i64, name: string, email: string }
pub fn bad_sql() -> str {
    sql_check.<User>("SELECT emial FROM users WHERE nmae = :emal")
}
"#;
    let diags = check_diags(t20_bad, Edition::V05, None, false);
    let e0334: Vec<_> = diags.iter().filter(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0334")).collect();
    assert!(e0334.len() >= 2, "expected E0334 for unknown column & param, got {diags:?}");
    assert!(e0334.iter().any(|d| d.helps.iter().any(|h| h.contains("did you mean `email`?"))), "got {e0334:?}");

    // T21: `embed("relative/path")` reads bytes + rejects absolute / `..` / symlink / missing / non-literal
    let root = std::env::temp_dir().join(format!("slime_t21_root_{}", std::process::id()));
    let outside = std::env::temp_dir().join(format!("slime_t21_out_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&outside);
    fs::create_dir_all(root.join("assets")).expect("mkdir assets");
    fs::create_dir_all(&outside).expect("mkdir outside");
    fs::write(root.join("assets/hi.bin"), b"SLIME!").expect("write asset");
    fs::write(outside.join("secret.txt"), b"NOPE").expect("write outside");
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("assets/link.txt")).expect("symlink");

    let t21_ok = r#"
pub fn asset_len() -> i32 {
    let b = embed("assets/hi.bin")
    b.len().to_i32()
}
"#;
    let mir21 = compile_mir_opts("t21_ok", t21_ok, PointerWidth::W64, Edition::V05, Some(root.clone()), false);
    let mut vm21 = Vm::new(&mir21);
    assert_eq!(as_i32(vm21.call_by_name("asset_len", vec![]).expect("vm embed")), 6);

    let mut bad_paths = vec![
        r#"pub fn f() { let _b = embed("/etc/passwd") }"#,
        r#"pub fn f() { let _b = embed("../escape.bin") }"#,
        r#"pub fn f() { let _b = embed("assets/missing.bin") }"#,
        r#"pub fn f() { let _b = embed("") }"#,
        r#"pub fn f(p: str) { let _b = embed(p) }"#,
    ];
    if cfg!(unix) {
        bad_paths.push(r#"pub fn f() { let _b = embed("assets/link.txt") }"#);
    }
    for src in bad_paths {
        let codes = diag_codes(&check_diags(src, Edition::V05, Some(root.clone()), false));
        assert!(codes.iter().any(|c| c == "E0333"), "expected E0333 for `{src}`, got {codes:?}");
    }
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&outside);
}

#[test]
fn format_source_idempotent_for_new_contextual_syntax() {
    let samples = [
        "pub fn f(t: stored table<User>, m: stored Map<i64, User>) -> i32 {\n    0i32\n}\n",
        "pub fn f(a: AtomicU64) {\n    tasks {\n        spawn {\n            let _x = a.fetch_add(1u64)\n        }\n    }\n}\n",
        "pub fn f(xs: [i32; 4]) -> i32 {\n    par for x in xs {\n        x\n    }\n}\n",
        "pub fn f(p: FakeClock, r: FakeRand) -> f64 {\n    with { Clock: p, Random: dyn r } {\n        1.0f64\n    }\n}\n",
    ];
    for s in samples {
        let once = format_source(s).expect("format once");
        let twice = format_source(&once).expect("format twice");
        assert_eq!(once, twice, "formatter not idempotent:\nonce:\n{once}\ntwice:\n{twice}");
    }
}

#[test]
fn verifier_225_regression_tests() {
    // Item 1: unrelated `@on_cancel` fn in module must NOT suppress E0423 on another fn.
    let global_on_cancel = r#"
@on_cancel
fn unused_cleanup() {}
@linear struct Handle { id: i32 }
pub fn f(h: Handle) {
    tasks {
        spawn { let _k = h }
    }
}
"#;
    let codes = diag_codes(&check_diags(global_on_cancel, Edition::V05, None, false));
    assert!(codes.iter().any(|c| c == "E0423"), "item 1 expected E0423, got {codes:?}");

    // Item 2: `tasks` capturing direct owned `Vec<T>` emits E0323 (pass a slice `xs[..]` instead).
    let raw_vec_cap = r#"
pub fn f() {
    let mut xs: Vec<i32> = Vec.new()
    xs.push(1i32)
    tasks {
        spawn { let _n = xs.len() }
    }
}
"#;
    let p2v = parse_with_edition(FileId(0), raw_vec_cap, Edition::V05);
    let h2v = lower_module(ModuleId(0), &p2v.module);
    let c2v = check_module_with_options(&h2v, PointerWidth::W64, Edition::V05, None, false);
    assert!(!c2v.diagnostics.has_errors(), "raw_vec_cap check: {:?}", c2v.diagnostics);
    let e2v = lower_to_mir_with_embed_root("raw_vec_cap", &h2v, &c2v, BuildProfile::Dev, None)
        .expect_err("direct Vec capture in tasks must emit E0323");
    assert!(e2v.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0323")), "got {e2v:?}");

    // Item 2 (par for): `par for` with multiple captures lowers onto `ParForReduce` cleanly.
    let par_multi = r#"
pub fn sum_multi(a: u64, b: u64) -> u64 {
    par for i in 0u64..10u64 {
        i + a + b
    }
}
"#;
    let pm = compile_mir_opts("par_multi", par_multi, PointerWidth::W64, Edition::V05, None, false);
    assert!(pm.functions.iter().any(|f| matches!(f.intrinsic, Some(slime_mir::MirIntrinsic::ParForReduce { .. }))));
    let mut vm_m = Vm::new(&pm);
    assert_eq!(as_u64(vm_m.call_by_name("sum_multi", vec![Value::U64(100), Value::U64(7)]).expect("vm")), 45 + 1000 + 70);
    assert_eq!(vm_m.alloc_count, vm_m.free_count, "par_multi env leak check");

    // Item 4: nested `Ptr`/`MutPtr` in Option/Vec/tuple/struct/enum/let rejected with E0221 when untrusted.
    let nested_ptrs = [
        "pub fn f(x: Option<MutPtr<u8>>) {}",
        "pub fn f(x: Vec<Ptr<u8>>) {}",
        "pub fn f(x: (i32, MutPtr<u8>)) {}",
        "struct Bad { p: Ptr<u8> }",
        "enum BadE { P(MutPtr<u8>), None }",
        "pub fn f() { let _x: Option<Ptr<u8>> = None }",
    ];
    for src in nested_ptrs {
        let codes = diag_codes(&check_diags(src, Edition::V05, None, false));
        assert!(codes.iter().any(|c| c == "E0221"), "item 4 expected E0221 for `{src}`, got {codes:?}");
    }

    // Item 5: `Lock.with` capturing outer locals works across all 4 backends (via Shared<Env>).
    let lock_cap = r#"
pub fn run_lock_cap() -> i32 {
    let delta = 17i64
    let scale = 3i64
    let lk = Lock.new(10i64)
    lk.with(|mut x| {
        x = x * scale + delta
        x
    }).to_i32()
}
"#;
    run_4_backends_i32("lock_cap", lock_cap, &[("run_lock_cap", 47)], true);

    // Item 6: `AtomicU64` returned from fn + reassigned inside fn must not double-drop or leak on VM.
    let conc_move_reassign = r#"
fn make_atomic(v: u64) -> AtomicU64 {
    let mut a = AtomicU64.new(0u64)
    a = AtomicU64.new(v)
    return a
}
pub fn check_conc_lifecycle() -> u64 {
    let a = make_atomic(77u64)
    a.load()
}
"#;
    let cm = compile_mir_opts("conc_life", conc_move_reassign, PointerWidth::W64, Edition::V05, None, false);
    let mut vm_c = Vm::new(&cm);
    assert_eq!(as_u64(vm_c.call_by_name("check_conc_lifecycle", vec![]).expect("vm")), 77);
    assert_eq!(vm_c.alloc_count, vm_c.free_count, "item 6 leak/double-free check");

    // Item 7: nested `spawn` inside `if` or inside another `spawn` is rejected with E0424.
    let nested_spawn_if = "pub fn f(cond: bool) { tasks { if cond { spawn { let _x = 1i32 } } } }";
    let codes7 = diag_codes(&check_diags(nested_spawn_if, Edition::V05, None, false));
    assert!(codes7.iter().any(|c| c == "E0424"), "item 7 if-spawn expected E0424, got {codes7:?}");
    let nested_spawn_in_spawn = "pub fn f() { tasks { spawn { spawn { let _x = 1i32 } } } }";
    let codes7b = diag_codes(&check_diags(nested_spawn_in_spawn, Edition::V05, None, false));
    assert!(codes7b.iter().any(|c| c == "E0424"), "item 7 spawn-in-spawn expected E0424, got {codes7b:?}");

    // Item 8: capability call inside FormatString is inferred on private helper and required on pub boundary.
    let fmt_cap = r#"
fn helper() -> String { "{Clock.delta_secs()}" }
pub fn exposed() -> String { helper() }
"#;
    let codes8 = diag_codes(&check_diags(fmt_cap, Edition::V05, None, false));
    assert!(codes8.iter().any(|c| c == "E0315"), "item 8 expected E0315, got {codes8:?}");

    // Item 9: unreadable asset at lowering time emits E0333 (never silently embeds empty `[]`).
    let root9 = std::env::temp_dir().join(format!("slime_t21_i9_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root9);
    fs::create_dir_all(&root9).expect("mkdir");
    fs::write(root9.join("a.bin"), b"ok").expect("write");
    let src9 = r#"pub fn f() -> [u8] { embed("a.bin") }"#;
    let p9 = parse_with_edition(FileId(0), src9, Edition::V05);
    let h9 = lower_module(ModuleId(0), &p9.module);
    let c9 = check_module_with_options(&h9, PointerWidth::W64, Edition::V05, Some(root9.clone()), false);
    assert!(!c9.diagnostics.has_errors(), "item 9 check should pass before removal");
    fs::remove_file(root9.join("a.bin")).expect("remove asset");
    let e9 = lower_to_mir_with_embed_root("i9", &h9, &c9, BuildProfile::Dev, Some(root9.clone()))
        .expect_err("item 9 unreadable asset must fail lowering with E0333");
    let _ = fs::remove_dir_all(&root9);
    assert!(e9.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0333")), "got {e9:?}");

    // Item 11: quoted string literal in SQL WHERE must NOT flag words inside quotes as unknown columns.
    let sql_quoted = r#"
struct User { id: i64, name: string }
pub fn q() -> str {
    sql_check.<User>("SELECT id FROM users WHERE name = 'hello bar world' AND id = :id")
}
"#;
    assert!(diag_codes(&check_diags(sql_quoted, Edition::V05, None, false)).is_empty(), "item 11 quoted WHERE failed");
}

#[test]
fn t12_multicapture_views_slice_parfor_and_self_assign() {
    // 1. Multi-capture `tasks { spawn }` borrowing outer `str` + `[i32]` + `Shared<Config>` + `AtomicU64` + `Chan<u64>`
    //    across all 4 backends (VM alloc==free, Cranelift --jit-verify, native -O0 ASan/UBSan + -O3, wasm32).
    let multi_src = r#"
@copy
struct Config { bias: u64, scale: u64 }

pub fn run_multicapture_tasks() -> i32 {
    let label: str = "hello"
    let nums_arr = [3i32, 4i32, 5i32]
    let nums: [i32] = nums_arr[..]
    let cfg = Shared.new(Config { bias: 10u64, scale: 2u64 })
    let total = AtomicU64.new(0u64)
    let ch: Chan<u64> = Chan.bounded(4usize)
    tasks {
        spawn {
            let c = cfg.get()
            let v = label.len().to_u64() * c.scale + c.bias
            let _p = total.fetch_add(v)
            let _s = ch.send(v)
        }
        spawn {
            let c = cfg.get()
            let arr_sum = (nums[0usize] + nums[1usize] + nums[2usize]).to_u64()
            let v = arr_sum + c.bias
            let _p = total.fetch_add(v)
            let _s = ch.send(v)
        }
    }
    let m1 = match ch.recv() { Some(x) => x, None => 0u64 }
    let m2 = match ch.recv() { Some(x) => x, None => 0u64 }
    ch.close()
    let got_total = total.load()
    if m1 + m2 != got_total { return -1i32 }
    got_total.to_i32()
}

pub fn run_self_assign() -> i32 {
    let mut a = AtomicU64.new(41u64)
    a = a
    let mut s = Shared.new(10i32)
    s = s
    a.load().to_i32() + s.get()
}

pub fn run_par_for_vec_i64() -> i32 {
    let mut xs: Vec<i64> = Vec.new()
    let mut i = 1i64
    while i <= 100i64 {
        xs.push(i)
        i += 1i64
    }
    let bias = 3i64
    let sum = par for x in xs {
        x + bias
    }
    sum.to_i32()
}

pub fn run_par_for_slice_f64() -> i32 {
    let arr = [1.0f64, 2.0f64, 4.0f64, 8.0f64, 16.0f64, 32.0f64, 64.0f64, 128.0f64]
    let sl: [f64] = arr[..]
    let scale = 2.0f64
    let sum = par for x in sl {
        x * scale
    }
    sum.to_i64().to_i32()
}
"#;
    let mir = compile_mir_opts("t12_multi", multi_src, PointerWidth::W64, Edition::V05, None, false);
    // Confirm slice & Vec `par for` emit `MirIntrinsic::ParForReduce` directly.
    let par_count = mir
        .functions
        .iter()
        .filter(|f| matches!(f.intrinsic, Some(slime_mir::MirIntrinsic::ParForReduce { .. })))
        .count();
    assert_eq!(par_count, 2, "expected both Vec and slice `par for` to lower to ParForReduce");

    // Expected:
    // task1: 5*2 + 10 = 20; task2: (3+4+5) + 10 = 22 -> total = 42
    // self_assign: 41 + 10 = 51
    // par_for_vec_i64: sum_{1..100}(x+3) = 5050 + 300 = 5350
    // par_for_slice_f64: 2 * 255 = 510
    // First run the non-Vec functions with strict `alloc_count == free_count` leak check,
    // then run all 4 including `Vec::push` growth across all 4 backends (ASan/UBSan + `-O3` + JIT + wasm32).
    run_4_backends_i32(
        "t12_multi_strict",
        multi_src,
        &[
            ("run_multicapture_tasks", 42),
            ("run_self_assign", 51),
            ("run_par_for_slice_f64", 510),
        ],
        true,
    );
    run_4_backends_i32_opts(
        "t12_multi_vec",
        multi_src,
        &[("run_par_for_vec_i64", 5350)],
        true,
        false,
    );

    // 2. Verify bit-identical `f64` slice `par for` across threads = 1, 2, 4, 8, 16 on VM + native!
    let slice_f64_src = r#"
pub fn par_slice_f64_bits() -> u64 {
    let mut xs: Vec<f64> = Vec.new()
    let mut i = 1i32
    while i <= 256i32 {
        xs.push(1.0f64 / i.to_f64())
        i += 1i32
    }
    let scale = 1.5f64
    let sum = par for x in xs {
        x * scale
    }
    sum.to_bits()
}
"#;
    let smir = compile_mir_opts("t12_slice_t", slice_f64_src, PointerWidth::W64, Edition::V05, None, false);
    let mut vm = Vm::new(&smir);
    let vm_bits = as_u64(vm.call_by_name("par_slice_f64_bits", vec![]).expect("vm slice f64"));
    let par_fn = smir
        .functions
        .iter()
        .find(|f| matches!(f.intrinsic, Some(slime_mir::MirIntrinsic::ParForReduce { .. })))
        .expect("par fn");
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    for threads in [1u64, 2, 4, 8, 16] {
        let mut tm = smir.clone();
        for f in &mut tm.functions {
            if f.name == "par_slice_f64_bits" {
                for bb in &mut f.blocks {
                    if let slime_mir::Terminator::Call { callee: slime_mir::Operand::FuncRef(fid), args, .. } = &mut bb.terminator {
                        if *fid == par_fn.id {
                            args[0] = slime_mir::Operand::Const(slime_mir::ConstValue::U64(threads));
                        }
                    }
                }
            }
        }
        let ir = emit_module(&tm, &opts).expect("emit");
        let c_src = format!(
            "#include <stdint.h>\nextern uint64_t par_slice_f64_bits(void);\nint main(void) {{ return par_slice_f64_bits() == {vm_bits}ULL ? 0 : 1; }}\n"
        );
        let out_bin = std::env::temp_dir().join(format!("slime_pf_sl_t{threads}_{}", std::process::id()));
        let bin = compile_native(&ir.llvm_ir, &out_bin, &opts, Some(&c_src)).expect("compile");
        let r = Command::new(&bin.path).output().expect("run");
        let _ = fs::remove_file(&bin.path);
        assert!(r.status.success(), "par_slice_f64_bits mismatch on threads={threads} vs VM {vm_bits}");
    }
}

#[test]
fn t12_parallel_unit_bodies_execute_on_all_backends() {
    let src = r#"
pub fn count() -> i32 {
    let a = AtomicU64.new(0u64)
    par for i in 0usize..8usize { let _ = a.fetch_add(1u64) }
    a.load().to_i32()
}

pub fn many_leaves() -> i32 {
    let a = AtomicU64.new(0u64)
    let start = 5u64
    let factor = 2u64
    par for i in start..=133u64 { let _ = a.fetch_add(i * factor) }
    a.load().to_i32()
}

pub fn empty_bounds() -> i32 {
    let a = AtomicU64.new(3u64)
    par for i in 4usize..4usize { let _ = a.fetch_add(100u64) }
    par for i in 7i32..=2i32 { let _ = a.fetch_add(100u64) }
    par for i in a.fetch_add(1u64)..a.fetch_add(2u64) { let _ = a.fetch_add(i) }
    par for i in 10u64..a.load() { let _ = a.fetch_add(100u64) }
    a.load().to_i32()
}

pub fn signed_range() -> i32 {
    let a = AtomicU64.new(0u64)
    par for i in -2i32..=2i32 { let _ = a.fetch_add((i + 3i32).to_u64()) }
    a.load().to_i32()
}

fn upper(mut low: u64) -> u64 {
    low = 8u64
    5u64
}

pub fn capture_lower_first() -> i32 {
    let a = AtomicU64.new(0u64)
    let mut low = 2u64
    par for i in low..upper(mut low) { let _ = a.fetch_add(i) }
    a.load().to_i32() + low.to_i32()
}

pub fn unit_tail() -> i32 {
    let a = AtomicU64.new(0u64)
    par for i in 1u64..=1u64 { a.store(i) }
    a.load().to_i32()
}

pub fn sequences() -> i32 {
    let a = AtomicU64.new(0u64)
    let xs = [1u64, 3u64, 7u64]
    par for x in xs { let _ = a.fetch_add(x) }
    let sl: [u64] = xs[1usize..]
    par for x in sl { let _ = a.fetch_add(x * 2u64) }
    let mut ys: Vec<u64> = Vec.new()
    par for y in ys { let _ = a.fetch_add(100u64) }
    ys.push(5u64)
    par for y in ys { let _ = a.fetch_add(y * 3u64) }
    a.load().to_i32()
}
"#;
    let mir = compile_mir_opts("unit_par", src, PointerWidth::W64, Edition::V05, None, false);
    let dispatches = mir.functions.iter().filter(|f| {
        matches!(f.intrinsic, Some(slime_mir::MirIntrinsic::ParForReduce { .. }))
    }).count();
    assert_eq!(dispatches, 13);
    run_4_backends_i32("unit_par", src, &[
        ("count", 8),
        ("many_leaves", 129 * (5 + 133)),
        ("empty_bounds", 9),
        ("signed_range", 15),
        ("capture_lower_first", 17),
        ("unit_tail", 1),
        ("sequences", 46),
    ], true);
}

#[test]
fn t12_indexed_parallel_ranges_distinguish_offset_from_value() {
    let src = r#"
pub fn indexed() -> i32 {
    let a = AtomicU64.new(0u64)
    par for n, i in 3u64..6u64 { let _ = a.fetch_add(n.to_u64() * 10u64 + i) }
    a.load().to_i32()
}
pub fn reduced() -> i32 {
    let start = -1i32
    par for n, i in start..=1i32 { n.to_i32() * 10i32 + i }
}
"#;
    run_4_backends_i32("indexed_par", src, &[("indexed", 42), ("reduced", 30)], true);
}

#[test]
fn t12_parallel_column_views_preserve_projection_and_declaration_order() {
    let src = r#"
@copy
struct Sample { id: i32, tag: i32, weight: i32 }

fn selected(xs: columns<Sample, weight, id>, gain: i32) -> i32 {
    let total = AtomicU64.new(0u64)
    par for i, row in xs {
        let value = row.id * gain + row.weight + i.to_i32()
        let _ = total.fetch_add(value.to_u64())
    }
    total.load().to_i32()
}

fn score(x: Sample) -> i32 { x.weight * 100i32 + x.id * 10i32 + x.tag }

pub fn rows() -> i32 {
    let mut c = columns.<Sample>.with_capacity(4u32)
    let empty = selected(c.project(weight, id), 100i32)
    c.push(Sample { id: 1i32, tag: 2i32, weight: 3i32 })
    c.push(Sample { id: 4i32, tag: 5i32, weight: 6i32 })
    let partial = selected(c.project(weight, id), 100i32)
    let full = par for row in c.project(weight, id, tag) { score(row) }
    empty + partial + full
}
"#;
    run_4_backends_i32("par_columns", src, &[("rows", 510 + 312 + 645)], true);
    for (edit, reason) in [
        ("row.tag", "absent from the column projection"),
        ("score(row)", "partial column row"),
    ] {
        let wrong = src.replace("row.id * gain", edit);
        let parsed = parse_with_edition(FileId(0), &wrong, Edition::V05);
        let hir = lower_module(ModuleId(0), &parsed.module);
        let check = check_module_with_options(&hir, PointerWidth::W64, Edition::V05, None, false);
        assert!(!check.diagnostics.has_errors(), "{:?}", check.diagnostics);
        let errors = lower_to_mir_with_embed_root("bad_projection", &hir, &check, BuildProfile::Dev, None)
            .expect_err("a partial projection does not supply the missing fields");
        assert!(errors.iter().any(|e| e.message.contains(reason)), "{errors:?}");
    }
}

#[test]
fn t12_bound_spawns_join_before_buffer_reuse() {
    let src = r#"
pub fn finish_early() -> i32 {
    let trace = AtomicU64.new(0u64)
    let text = String.from("joined")
    let label = text.as_str()
    tasks {
        let _ = spawn {
            if label == "joined" { return }
            let _ = trace.fetch_add(99u64)
        }
        spawn { let _ = trace.fetch_add(7u64) }
    }
    trace.load().to_i32()
}
pub fn observe() -> i32 {
    let mut first = [9i32, 2i32]
    let mut second = [40i32, 50i32]
    let mut selected = first.as_slice()
    selected = second.as_slice()
    let total = AtomicU64.new(0u64)
    tasks {
        let result = spawn { let _ = total.fetch_add(selected[0].to_u64()) }
        first[0] = 7
        spawn { let _ = total.fetch_add(selected[1].to_u64()) }
        let _ = spawn { let _ = total.fetch_add(3u64) }
    }
    second[0] = 100
    total.load().to_i32() + first[0] + second[0]
}
pub fn borrow_text() -> i32 {
    let mut text = String.from("slime")
    let label = text.as_str()
    let total = AtomicU64.new(0u64)
    tasks {
        let _ = spawn { total.store(label.len().to_u64()) }
    }
    text.clear()
    total.load().to_i32()
}
"#;
    run_4_backends_i32(
        "t12_bound",
        src,
        &[("observe", 200), ("borrow_text", 5), ("finish_early", 7)],
        true,
    );
}

#[test]
fn t12_generic_channel_forwarding_keeps_the_concrete_payload() {
    let source = r#"
fn publish<T>(ch: Chan<T>, x: T) -> bool { ch.send(x) }
fn relay<U>(ch: Chan<U>, x: U) -> bool { publish(ch, x) }
pub fn round_trip() -> i32 {
    let ch: Chan<u64> = Chan.bounded(2usize)
    tasks {
        spawn { let _ = relay(ch, 1099511627776u64) }
        let _ = spawn { let _ = relay(ch, 42u64) }
    }
    let a = match ch.recv() { Some(v) => v, None => 0u64 }
    let b = match ch.recv() { Some(v) => v, None => 0u64 }
    if a + b == 1099511627818u64 { 42 } else { 0 }
}
"#;
    run_4_backends_i32("generic_transfer", source, &[("round_trip", 42)], true);
}

#[test]
fn generic_channel_sender_values_keep_the_concrete_task_payload() {
    let source = r#"
fn publish<T>(ch: Chan<T>, value: T) -> bool { ch.send(value) }
fn skip<T>(ch: Chan<T>, value: T) -> bool { false }
fn apply<T>(send: fn(Chan<T>, T) -> bool, ch: Chan<T>, value: T) -> bool { send(ch, value) }
fn relay<T>(ch: Chan<T>, value: T) {
    let send = publish
    let _ = apply(send, ch, value)
}
pub fn round_trip() -> i32 {
    let narrow: Chan<i32> = Chan.bounded(2usize)
    let wide: Chan<u64> = Chan.bounded(1usize)
    tasks {
        spawn {
            let mut send: fn(Chan<i32>, i32) -> bool = skip
            send = publish
            let _ = send(narrow, -7i32)
            let _ = apply(publish, wide, 1099511627776u64)
        }
        spawn { relay(narrow, 49i32) }
    }
    narrow.close()
    wide.close()
    let a = match narrow.recv() { Some(value) => value, None => 0i32 }
    let b = match narrow.recv() { Some(value) => value, None => 0i32 }
    let c = match wide.recv() { Some(value) => value, None => 0u64 }
    let narrow_ok = (a == -7i32 && b == 49i32) || (a == 49i32 && b == -7i32)
    if narrow_ok && c == 1099511627776u64 { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32("generic_sender_values", source, &[("round_trip", 42)], true);
}

#[test]
fn higher_order_function_aliases_specialize_at_the_call() {
    let source = r#"
fn identity<T>(value: T) -> T { value }
fn apply<T, U>(f: fn(T) -> U, value: T) -> U { f(value) }
fn relay<T>(value: T) -> T {
    let apply_value = apply
    let alias = apply_value
    alias(identity, value)
}
fn plus_five(value: i32) -> i32 { value + 5i32 }
fn run_callback(callback: fn(i32) -> i32, value: i32) -> i32 { callback(value) }
pub fn result() -> i32 {
    let apply_value: fn(fn(i32) -> i32, i32) -> i32 = apply
    let a = apply_value(identity, 10i32)
    let b = apply_value(plus_five, 10i32)
    let extra = 5i32
    let through_closure = |value: i32| apply_value(|x: i32| x + extra, value)
    let c = run_callback(through_closure, 12i32)
    if a == 10i32 && b == 15i32 && c == 17i32 &&
        relay(1099511627776u64) == 1099511627776u64 {
        a + b + c
    } else { 0i32 }
}
"#;
    run_4_backends_i32("higher_order_aliases", source, &[("result", 42)], false);
}

#[test]
fn runtime_selected_higher_order_helpers_preserve_selection_and_arguments() {
    let source = r#"
fn yes<T>(x: T) -> bool { true }
fn no<T>(x: T) -> bool { false }
fn invoke<T>(f: fn(T) -> bool, x: T) -> bool { f(x) }
fn invert<T>(f: fn(T) -> bool, x: T) -> bool { !f(x) }
fn choose(mut count: i32, flag: bool) -> bool {
    count += 1i32
    flag
}
fn run(flag: bool) -> bool {
    let mut count = 0i32
    let alias = invert
    let mut g = if choose(mut count, flag) { invoke } else { alias }
    let mut callback = yes
    let first = g(callback, {
        g = invert
        callback = no
        1099511627776u64
    })
    let next = g(callback, 7u64)
    let inline = (if flag { invert } else { invoke })(|x: i32| x == 3i32, 3i32)
    count == 1i32 && first == flag && next && inline != flag
}
pub fn result() -> i32 {
    if run(true) && run(false) { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32("runtime_helpers", source, &[("result", 42)], false);
}

#[test]
fn runtime_selected_callbacks_keep_their_value_and_argument_order() {
    let source = r#"
fn first<T>(a: T, b: T) -> T { a }
fn second<T>(a: T, b: T) -> T { b }
fn apply<T>(f: fn(T, T) -> T, a: T, b: T) -> T { f(a, b) }
fn relay<T>(f: fn(T, T) -> T, a: T, b: T) -> T {
    let alias = f
    apply(alias, a, b)
}
fn select(flag: bool) -> u64 {
    let f = if flag { first } else { second }
    relay(f, 1099511627776u64, 7u64)
}
fn snapshot(flag: bool) -> i32 {
    let mut f = |a: i32, b: i32| b
    if flag { f = first }
    let x = apply(f, { f = second
        11i32 }, 13i32)
    x + apply(f, 19i32, 17i32)
}
pub fn result() -> i32 {
    if select(true) == 1099511627776u64 && select(false) == 7u64 &&
        snapshot(true) == 28i32 && snapshot(false) == 30i32 {
        42i32
    } else { 0i32 }
}
"#;
    run_4_backends_i32("runtime_callbacks", source, &[("result", 42)], false);
}

#[test]
fn higher_order_aliases_preserve_mutation_and_transfer() {
    let source = r#"
struct Counter { value: i32 }
fn bump(mut counter: Counter, amount: i32) -> i32 {
    counter.value += amount
    counter.value
}
fn change<T>(f: fn(mut T, i32) -> i32, mut item: T, amount: i32) -> i32 {
    f(mut item, amount)
}
fn consume(take shared: Shared<i32>) -> i32 {
    let owned = shared
    owned.get()
}
fn transfer<T, U>(f: fn(take T) -> U, take value: T) -> U {
    let owned = value
    f(take owned)
}
pub fn result() -> i32 {
    let mutate = change
    let mut counter = Counter { value: 10i32 }
    let from_callback = mutate(bump, mut counter, 7i32)
    let send = transfer
    let shared = Shared.new(15i32)
    let consumed = send(consume, take shared)
    if counter.value == 17i32 && from_callback == 17i32 && consumed == 15i32 {
        42i32
    } else { 0i32 }
}
"#;
    run_4_backends_i32("higher_order_alias_modes", source, &[("result", 42)], false);
}

#[test]
fn mutable_array_callbacks_require_exclusive_writable_storage() {
    for (body, code) in [
        ("let xs = [1i32]; update(mut xs, mut ys)", "E0405"),
        ("update(mut ys, mut ys)", "E0404"),
        ("let xs = ys[..]; update(mut ys, mut zs); let after = xs[0usize]", "E0409"),
    ] {
        let source = format!(r#"
fn pair(mut a: [i32], mut b: [i32]) {{ a[0usize] += b[0usize] }}
fn bad(flag: bool) {{
    let update = if flag {{ pair }} else {{ pair }}
    let mut ys = [3i32]
    let mut zs = [4i32]
    {body}
}}
"#);
        let errors = check_diags(&source, Edition::V05, None, false);
        assert!(diag_codes(&errors).iter().any(|c| c == code), "{body}: {errors:?}");
    }
}

#[test]
fn mutable_array_callbacks_preserve_the_backing_storage() {
    let source = r#"
fn plus(mut data: [i32], n: i32) -> i32 uses { Clock } {
    if Clock.delta_secs() != 0.25f32 { return 0i32 }
    data[0usize] += n
    data[0usize]
}
fn minus(mut data: [i32], n: i32) -> i32 uses { Clock } {
    if Clock.delta_secs() != 0.25f32 { return 0i32 }
    data[0usize] -= n
    data[0usize]
}
fn run(flag: bool) -> i32 {
    let update = if flag { plus } else { minus }
    let mut data = [20i32, 3i32]
    let answer = with { Clock.Fixed(0.25f32) } { update(mut data, data[1usize]) }
    if answer == data[0usize] { answer } else { 0i32 }
}
pub fn result() -> i32 {
    let update: Fn(mut [i32], i32) -> i32 = |mut data, n| {
        data[2usize] += n
        data[2usize]
    }
    let mut values = [8i32, 9i32, 1i32]
    let answer = update(mut values, values[2usize])
    if answer == 2i32 && values[2usize] == 2i32 && run(true) == 23i32 && run(false) == 17i32 {
        42i32
    } else { 0i32 }
}
"#;
    run_4_backends_i32("mutable_array_callbacks", source, &[("result", 42)], false);
}

#[test]
fn private_clock_returns_preserve_selection_and_call_site_scope() {
    let source = r#"
fn full<T>(x: T) -> f32 { Clock.delta_secs() }
fn half<T>(x: T) -> f32 { Clock.delta_secs() * 0.5f32 }
fn select(mut count: i32, flag: bool) -> fn(u64) -> f32 uses { Clock } {
    count += 1i32
    if flag { return full }
    half
}
fn relay(mut count: i32, flag: bool, depth: i32) -> fn(u64) -> f32 uses { Clock } {
    if depth == 0i32 { select(mut count, flag) }
    else { relay(mut count, flag, depth - 1i32) }
}
fn check(flag: bool, expected: f32) -> bool {
    let mut count = 0i32
    let callback = relay(mut count, flag, 2i32)
    let x = 1099511627776u64
    let first = with { Clock.Fixed(0.5f32) } { callback(x) }
    let second = with { Clock.Fixed(0.25f32) } { callback(x) }
    count == 1i32 && first == expected && second * 2.0f32 == expected
}
pub fn result() -> i32 {
    if check(true, 0.5f32) && check(false, 0.25f32) { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32("private_clock_returns", source, &[("result", 42)], false);
}

#[test]
fn private_clock_returns_follow_used_fields_and_keep_host_signatures() {
    let source = r#"
struct Ops {
    read: fn(i32) -> f32 uses { Clock },
    scale: fn(i32) -> f32 uses { Clock },
    host: fn(i32) -> u64 uses { Clock }
}
fn full(x: i32) -> f32 uses { Clock } { Clock.delta_secs() }
fn half(x: i32) -> f32 uses { Clock } { Clock.delta_secs() * 0.5f32 }
fn host(x: i32) -> u64 uses { Clock } { Clock.now_ns() }
fn build(flag: bool) -> Ops {
    if flag { Ops { read: full, scale: half, host: host } }
    else { Ops { read: half, scale: full, host: host } }
}
fn check(flag: bool, expected: f32) -> bool {
    let ops = build(flag)
    with { Clock.Fixed(0.5f32) } {
        (ops.read)(7i32) + (ops.scale)(7i32) * 2.0f32 == expected
    }
}
fn ordinary(flag: bool) -> Ops {
    let factory = if flag { build } else { build }
    factory(flag)
}
pub fn result() -> i32 {
    let unused = ordinary(true)
    if check(true, 1.0f32) && check(false, 1.25f32) { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32("private_clock_records", source, &[("result", 42)], false);

    let invalid = source.replace("(ops.read)(7i32) +", "let unused = (ops.host)(7i32)\n        (ops.read)(7i32) +");
    let errors = slime_lower::compile_to_mir("returned_host_clock", &invalid)
        .expect_err("selecting the returned host-only callback must fail under Fixed");
    assert!(errors.iter().any(|error| error.message.contains("Clock.Fixed does not support Clock.now_ns")));
}

#[test]
fn runtime_clock_callbacks_cross_aggregate_arguments() {
    let source = r#"
struct Ops {
    first: fn(u64) -> f32 uses { Clock },
    second: fn(u64) -> f32 uses { Clock },
    stamp: fn(u64) -> u64 uses { Clock }
}
fn full<T>(x: T) -> f32 { Clock.delta_secs() }
fn half<T>(x: T) -> f32 { Clock.delta_secs() * 0.5f32 }
fn host<T>(x: T) -> u64 { Clock.now_ns() }
fn read(ops: Ops, x: u64) -> f32 uses { Clock } {
    (ops.first)(x) + (ops.second)(x) * 2.0f32
}
fn relay(ops: Ops, depth: i32) -> f32 {
    if depth > 0i32 { relay(ops, depth - 1i32) }
    else { with { Clock.Fixed(0.5f32) } { read(ops, 1u64) } }
}
fn from_pair(pair: (fn(u64) -> f32 uses { Clock }, fn(u64) -> f32 uses { Clock }), x: u64) -> f32 {
    with { Clock.Fixed(0.25f32) } { (pair.1)(x) }
}
fn choose(mut count: i32, index: usize) -> usize {
    count += 1i32
    index
}
fn check(index: usize, expected: f32, pair_expected: f32) -> bool {
    let mut count = 0i32
    let table = [
        Ops { first: full, second: half, stamp: host },
        Ops { first: half, second: full, stamp: host }
    ]
    let actual = relay(table[choose(mut count, index)], 2i32)
    let projected = from_pair((table[index].first, table[index].second), 1u64)
    count == 1i32 && actual == expected && projected == pair_expected
}
pub fn result() -> i32 {
    if check(0usize, 1.0f32, 0.125f32) && check(1usize, 1.25f32, 0.25f32) { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32("aggregate_arguments", source, &[("result", 42)], false);

    let invalid = source.replace("(ops.first)(x) +", "let unused = (ops.stamp)(x)\n    (ops.first)(x) +");
    let errors = slime_lower::compile_to_mir("aggregate_arguments_host", &invalid)
        .expect_err("an unsupported callback crossing a helper must still be checked");
    assert!(errors.iter().any(|error| error.message.contains("Clock.Fixed does not support Clock.now_ns")));
}

#[test]
fn runtime_clock_callbacks_follow_aggregate_projections() {
    let source = r#"
struct Ops {
    read: fn(u64) -> f32 uses { Clock },
    stamp: fn(u64) -> u64 uses { Clock }
}
fn full<T>(x: T) -> f32 { Clock.delta_secs() }
fn half<T>(x: T) -> f32 { Clock.delta_secs() * 0.5f32 }
fn host<T>(x: T) -> u64 { Clock.now_ns() }
fn invoke<T>(f: fn(T) -> f32 uses { Clock }, x: T) -> f32 { f(x) }
fn choose(mut count: i32, index: usize) -> usize {
    count += 1i32
    index
}
fn observe(index: usize, expected: f32) -> bool {
    let mut count = 0i32
    let mut table = [
        Ops { read: full, stamp: host },
        Ops { read: half, stamp: host }
    ]
    let old = table[choose(mut count, index)].read
    let pair = (table[0usize].read, table[1usize].read)
    let choices = [pair.0, pair.1]
    let x = 1099511627776u64
    with { Clock.Fixed(0.5f32) } {
        let before = (table[index].read)(x)
        table[index].read = half
        let updated = (table[index].read)(x)
        let inside = with { Clock.Fixed(0.25f32) } { invoke(choices[index], x) }
        let after = old(x)
        count == 1i32 && before == expected && updated == 0.25f32 &&
            inside * 2.0f32 == expected && after == expected
    }
}
pub fn result() -> i32 {
    if observe(0usize, 0.5f32) && observe(1usize, 0.25f32) { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32("aggregate_clock", source, &[("result", 42)], false);

    let invalid = source.replace("let after = old(x)", "let after = old(x)\n        let unused = (table[index].stamp)(x)");
    let errors = slime_lower::compile_to_mir("aggregate_host_clock", &invalid)
        .expect_err("selecting the sibling must require its actual clock operation");
    assert!(errors.iter().any(|error| error.message.contains("Clock.Fixed does not support Clock.now_ns")));
}

#[test]
fn runtime_clock_callbacks_use_the_delta_at_each_call() {
    let source = r#"
fn full<T>(x: T) -> f32 { Clock.delta_secs() }
fn half<T>(x: T) -> f32 { Clock.delta_secs() * 0.5f32 }
fn apply<T>(f: fn(T) -> f32 uses { Clock }, x: T) -> f32 {
    let alias = f
    alias(x)
}
fn nested<T>(f: fn(T) -> f32 uses { Clock }, x: T, depth: i32) -> f32 {
    if depth > 0i32 { nested(f, x, depth - 1i32) }
    else { with { Clock.Fixed(0.25f32) } { apply(f, x) } }
}
fn choose(mut count: i32, flag: bool) -> bool {
    count += 1i32
    flag
}
fn run(flag: bool, expected: f32) -> bool {
    let mut count = 0i32
    let mut f = if choose(mut count, flag) { full } else { half }
    let x = 1099511627776u64
    let inner = nested(f, x, 2i32)
    with { Clock.Fixed(0.5f32) } {
        let before = f(x)
        let scoped = with { Clock.Fixed(0.125f32) } { apply(f, x) }
        let after = apply(f, x)
        f = half
        count == 1i32 && before == expected && after == expected &&
            inner * 2.0f32 == expected && scoped * 4.0f32 == expected && f(x) == 0.25f32
    }
}
pub fn result() -> i32 {
    if run(true, 0.5f32) && run(false, 0.25f32) { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32("runtime_clock", source, &[("result", 42)], false);

    let errors = slime_lower::compile_to_mir("unsupported_dynamic_clock", r#"
fn first<T>(x: T) -> u64 { Clock.now_ns() }
fn second<T>(x: T) -> u64 { Clock.now_ns() + 1u64 }
pub fn result(flag: bool) -> u64 {
    let f = if flag { first } else { second }
    with { Clock.Fixed(0.5f32) } { f(7i32) }
}
"#).expect_err("dynamic calls must respect Fixed's supported operations");
    assert!(errors.iter().any(|error| error.message.contains("Clock.Fixed does not support Clock.now_ns")));
}

#[test]
fn higher_order_aliases_thread_lexical_fixed_clock_values() {
    let source = r#"
fn timed<T>(x: T) -> f32 { Clock.delta_secs() }
fn apply<T>(f: fn(T) -> f32 uses { Clock }, x: T) -> f32 {
    let callback = f
    callback(x)
}
fn relay<T>(x: T) -> f32 {
    let g = apply
    let alias = g
    alias(timed, x)
}
fn with_nested<T>(callback: fn(T) -> f32 uses { Clock }, x: T) -> f32 {
    with { Clock.Fixed(0.125f32) } { callback(x) }
}
fn invoke(f: fn(i32) -> f32) -> f32 { f(7i32) }
fn delta_input(mut evaluations: i32, delta: f32) -> f32 {
    evaluations += 1i32
    delta
}
pub fn result() -> i32 {
    let mut evaluations = 0i32
    let mut delta = 0.5f32
    let already_bound = timed
    let observed = with { Clock.Fixed(dt: delta_input(mut evaluations, delta)) } {
        delta = 0.75f32
        let before = already_bound(7i32)
        let nested = with { Clock: Clock.Fixed(dt: 0.25f32) } { relay(7i32) }
        let after = relay(7i32)
        let through_closure = invoke(|x: i32| Clock.delta_secs())
        before == 0.5f32 && nested == 0.25f32 && after == 0.5f32 && through_closure == 0.5f32
    }
    let nested_callback = with_nested(timed, 7i32)
    if observed && evaluations == 1i32 && delta == 0.75f32 && nested_callback == 0.125f32 {
        42i32
    } else { 0i32 }
}
pub fn workers() -> i32 {
    let mailbox: Chan<f32> = Chan.bounded(1usize)
    with { Clock.Fixed(0.5f32) } {
        tasks { spawn { let _ = mailbox.send(relay(7i32)) } }
    }
    mailbox.close()
    let from_task = match mailbox.recv() { Some(value) => value, None => 0.0f32 }
    if from_task == 0.5f32 { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32(
        "higher_order_fixed_clock",
        source,
        &[("result", 42), ("workers", 42)],
        true,
    );

    let errors = slime_lower::compile_to_mir(
        "unsupported_fixed_clock_operation",
        "pub fn monotonic() -> u64 { with { Clock.Fixed(0) } { Clock.now_ns() } }",
    )
    .expect_err("unsupported fixed-clock operation must not fall through to a host call");
    assert!(errors.iter().any(|error| error.message.contains("Clock.Fixed does not support Clock.now_ns")));
}

#[test]
fn late_inference_preserves_wide_numbers_across_backends() {
    use std::fmt::Write;

    const STEPS: u32 = 257;
    // Only the return types constrain these unsuffixed chains. The first
    // integer exceeds u32 and each half-step would round away in f32.
    let mut src = String::from("fn identity<T>(x: T) -> T { x }\n");
    for (ty, first, increment) in [("u64", "4294967296", "3"), ("f64", "16777216.0", "0.5")] {
        writeln!(src, "fn chain_{ty}() -> {ty} {{\nlet x0 = identity({first})").expect("start chain");
        for i in 0..STEPS {
            writeln!(src, "let x{} = identity(x{i} + {increment})", i + 1).expect("extend chain");
        }
        writeln!(src, "x{STEPS}\n}}").expect("finish chain");
    }
    let integer = (1u64 << 32) + u64::from(STEPS) * 3;
    let bits = (f64::from(1 << 24) + f64::from(STEPS) * 0.5).to_bits();
    writeln!(
        src,
        "pub fn check_integer() -> i32 {{ if chain_u64() == {integer}u64 {{ 1 }} else {{ 0 }} }}
         pub fn check_float() -> i32 {{ if chain_f64().to_bits() == {bits}u64 {{ 1 }} else {{ 0 }} }}"
    )
    .expect("append host expectations");
    run_4_backends_i32("late_inference", &src, &[("check_integer", 1), ("check_float", 1)], false);
}

#[test]
fn projected_reassignment_keeps_live_siblings_across_backends() {
    let source = r#"
view struct Pair { first: str, second: str }
view struct Packet { labels: Pair, count: i32 }
view struct Slices { first: [u8], second: [u8] }
view struct Batch { slices: Slices, count: i32 }

pub fn replace_first() -> i32 {
    let mut a = String.from("old")
    let mut b = String.from("peer")
    let c = String.from("tea")
    let mut p = Pair { first: a.as_str(), second: b.as_str() }
    let before = p.first == "old" && p.second == "peer"
    p.first = c.as_str()
    a.clear()
    a.push_str("new")
    let kept = p.second == "peer" && p.first == "tea"
    b.clear()
    b.push_str("edit")
    let after = p.first == "tea" && a.as_str() == "new" && b.as_str() == "edit"
    if before && kept && after { 42 } else { 0 }
}

fn choose(flag: bool) -> i32 {
    let mut a = String.from("zero")
    let b = String.from("one")
    let c = String.from("two")
    let mut p = Packet { labels: Pair { first: a.as_str(), second: b.as_str() }, count: 3 }
    if flag { p.labels.first = c.as_str() } else { p.labels.first = p.labels.second }
    a.clear()
    a.push_str("gone")
    p.count += 1
    if p.labels.second == "one" && p.count == 4 && a.as_str() == "gone" {
        if p.labels.first == "two" { 2 } else if p.labels.first == "one" { 1 } else { 0 }
    } else { 0 }
}
pub fn select_second() -> i32 { choose(false) }
pub fn select_third() -> i32 { choose(true) }

pub fn replace_slice() -> i32 {
    let mut original = [1u8, 2u8, 3u8, 4u8]
    let sibling = [5u8, 7u8, 11u8]
    let replacement = [13u8, 17u8, 19u8, 23u8, 29u8]
    let mut batch = Batch {
        slices: Slices { first: original.as_slice(), second: sibling.as_slice() },
        count: 3,
    }
    batch.slices.first = replacement[2..4]
    original[0] = 31u8
    let replaced = batch.slices.first.len() == 2 && batch.slices.first[0] == 19u8 && batch.slices.first[1] == 23u8
    let kept = batch.slices.second[2] == 11u8 && batch.count == 3
    batch.slices.second = original
    let coerced = batch.slices.second.len() == 4 && batch.slices.second[0] == 31u8
    if replaced && kept && coerced && batch.slices.first[1] == 23u8 {
        42
    } else { 0 }
}
"#;
    run_4_backends_i32(
        "projected_reassignment",
        source,
        &[
            ("replace_first", 42),
            ("select_second", 1),
            ("select_third", 2),
            ("replace_slice", 42),
        ],
        false,
    );
}

#[test]
fn fixed_clock_extended_factories_mut_views_swaps_loans_and_carriers() {
    let source = r#"
struct Ops {
    read: fn(i32) -> f32 uses { Clock },
    scale: fn(i32) -> f32 uses { Clock },
}
struct Carrier {
    tag: String,
    read: fn(i32) -> f32 uses { Clock },
}
fn full(x: i32) -> f32 uses { Clock } { Clock.delta_secs() }
fn half(x: i32) -> f32 uses { Clock } { Clock.delta_secs() * 0.5f32 }
pub fn pub_factory(flag: bool) -> Ops {
    if flag { Ops { read: full, scale: half } }
    else { Ops { read: half, scale: full } }
}
fn make_a(mut calls: i32) -> Ops {
    calls += 1i32
    Ops { read: full, scale: half }
}
fn make_b(mut calls: i32) -> Ops {
    calls += 1i32
    Ops { read: half, scale: full }
}
fn make_carrier(flag: bool) -> Carrier {
    Carrier {
        tag: String.from("ok"),
        read: if flag { full } else { half },
    }
}
fn mutate_ops(mut ops: Ops) {
    ops.read = half
}
fn swap_ops(mut a: Ops, mut b: Ops) {
    let tmp = a.read
    a.read = b.read
    b.read = tmp
}
pub fn result() -> i32 {
    let mut calls = 0i32
    let p_ops = pub_factory(true)
    let factory = make_a
    let mut i_ops = factory(mut calls)
    let carrier = make_carrier(true)
    let mut other = make_b(mut calls)
    swap_ops(mut i_ops, mut other)
    let a = with { Clock.Fixed(0.5f32) } {
        (p_ops.read)(1i32) + (i_ops.read)(1i32) + (carrier.read)(1i32)
    }
    let b = with { Clock.Fixed(0.25f32) } {
        (other.read)(1i32)
    }
    mutate_ops(mut other)
    let c = with { Clock.Fixed(1.0f32) } {
        (other.read)(1i32)
    }
    if calls != 2i32 { return 10i32 }
    if a != 1.25f32 { return 20i32 }
    if b != 0.25f32 { return 30i32 }
    if c != 0.5f32 { return 40i32 }
    if carrier.tag != "ok" { return 50i32 }
    42i32
}
"#;
    run_4_backends_i32("fixed_clock_extended", source, &[("result", 42)], false);
}

#[test]
fn r09_dual_bounds_admit_all_children_on_every_task_backend() {
    let source = r#"
pub fn total() -> i32 {
    let live = 2u8
    let running = 1i16
    let sum = AtomicU64.new(0u64)
    tasks(running: running, max: live) {
        spawn { let _ = sum.fetch_add(12u64) }
        spawn { let _ = sum.fetch_add(13u64) }
        spawn { let _ = sum.fetch_add(17u64) }
    }
    if sum.load() == 42u64 { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32("dual_bounds", source, &[("total", 42)], true);
}
