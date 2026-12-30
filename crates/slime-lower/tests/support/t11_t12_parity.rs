#![allow(missing_docs)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_check::{check_module_with_options, Edition, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{lower_to_mir_with_embed_root, verify_mir, BuildProfile};
use slime_syntax::parse_with_edition;
use slime_vm::{Value, Vm};

pub fn compile_mir_opts(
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

pub fn check_diags(src: &str, ed: Edition, embed_root: Option<PathBuf>, trusted: bool) -> Vec<slime_diagnostics::Diagnostic> {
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

pub fn diag_codes(diags: &[slime_diagnostics::Diagnostic]) -> Vec<String> {
    diags
        .iter()
        .filter(|d| d.severity == slime_diagnostics::Severity::Error)
        .filter_map(|d| d.code.as_ref().map(|c| c.as_str().to_owned()))
        .collect()
}

pub fn as_i32(v: Value) -> i32 {
    match v {
        Value::I32(x) => x,
        other => panic!("expected I32, got {other:?}"),
    }
}

pub fn as_u64(v: Value) -> u64 {
    match v {
        Value::U64(x) => x,
        other => panic!("expected U64, got {other:?}"),
    }
}

pub fn rt_tasks_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-tasks")
}

pub fn run_4_backends_i32(label: &str, src: &str, fns: &[(&str, i32)], link_rt_c: bool) {
    run_4_backends_i32_opts(label, src, fns, link_rt_c, true);
}

pub fn run_4_backends_i32_opts(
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
        "{}\n{harness}", include_str!("../sanitizer_trap.h")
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
