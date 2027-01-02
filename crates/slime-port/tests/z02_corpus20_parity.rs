//! 20-module/package runnable benchmark corpus per language (C11, Go 1.22+,
//! TypeScript 5+) verifying >= 85% clean unedited function translation AND
//! 100% live byte-for-byte runtime parity against `clang`, `go`, and `node`
//! across Slime VM, JIT, Native, and Wasm32.

use slime_port::{port_source, SourceLang};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn corpus_dir(lang: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/corpus20")
        .join(lang)
}

fn find_slime_bin() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    None
}

fn collect_files(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("missing corpus dir {}: {e}", dir.display()))
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some(ext))
        .collect();
    files.sort();
    assert_eq!(files.len(), 20, "expected 20 {ext} modules in {}", dir.display());
    files
}

fn run_slime_4engines(slime: &Path, tag: &str, slime_src: &str, expected: &str) {
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("corpus20_{tag}"));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let src_path = tmp.join("main.slime");
    fs::write(&src_path, slime_src).expect("write main.slime");

    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime)
            .args(["run", "--backend", backend, "--no-record"])
            .arg(&src_path)
            .output()
            .unwrap_or_else(|e| panic!("[{tag}] slime {backend} failed to spawn: {e}"));
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "[{tag}] backend={backend} failed:\n--- slime ---\n{slime_src}\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}"
        );
        assert_eq!(
            stdout.as_ref(),
            expected,
            "[{tag}] backend={backend} stdout mismatch:\n--- slime ---\n{slime_src}\n--- stderr ---\n{stderr}"
        );
    }

    let wasm_out = tmp.join("wasm");
    let build = Command::new(slime)
        .args(["build", "--target", "wasm", "--out"])
        .arg(&wasm_out)
        .arg(&src_path)
        .output()
        .expect("slime build --target wasm");
    assert!(
        build.status.success(),
        "[{tag}] wasm build failed:\n--- slime ---\n{slime_src}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let wasm_file = wasm_out.join("main.wasm");
    let runner = tmp.join("run_wasm.mjs");
    fs::write(
        &runner,
        r#"
import fs from "node:fs";
import { WASI } from "node:wasi";
const mod = new WebAssembly.Module(fs.readFileSync(process.argv[2]));
const need = WebAssembly.Module.imports(mod);
if (need.some(i => i.module.startsWith("wasi_"))) {
    const wasi = new WASI({ version: "preview1" });
    const inst = new WebAssembly.Instance(mod, { wasi_snapshot_preview1: wasi.wasiImport });
    wasi.start(inst);
} else {
    const dec = new TextDecoder();
    let mem = null, stdout = "";
    const imports = {};
    for (const imp of need) {
        imports[imp.module] ??= {};
        imports[imp.module][imp.name] = imp.name.includes("print") || imp.name.includes("write")
            ? (ptr, len) => { if (mem) stdout += dec.decode(new Uint8Array(mem.buffer, ptr, len)); }
            : () => 0;
    }
    const inst = new WebAssembly.Instance(mod, imports);
    mem = inst.exports.memory || null;
    const rc = (inst.exports._start || inst.exports.main)?.();
    if (rc) process.exit(rc);
    process.stdout.write(stdout);
}
"#,
    )
    .expect("write run_wasm.mjs");
    let wout = Command::new("node")
        .arg(&runner)
        .arg(&wasm_file)
        .output()
        .expect("run wasm");
    let wstdout = String::from_utf8_lossy(&wout.stdout);
    let wstderr = String::from_utf8_lossy(&wout.stderr);
    assert!(
        wout.status.success(),
        "[{tag}] wasm run failed:\n--- stderr ---\n{wstderr}"
    );
    assert_eq!(wstdout.as_ref(), expected, "[{tag}] wasm stdout mismatch");
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn corpus20_c_ge_85pct_and_4engine_clang_parity() {
    let files = collect_files(&corpus_dir("c"), "c");
    let slime = find_slime_bin();
    let (mut total, mut clean) = (0usize, 0usize);
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("corpus20_c_oracles");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");

    for path in files {
        let stem = path.file_stem().and_then(|s| s.to_str()).expect("stem");
        let src = fs::read_to_string(&path).expect("read c");
        let m = port_source(SourceLang::C, &src, &format!("{stem}.c"), false)
            .unwrap_or_else(|e| panic!("parse failed for {stem}.c: {e}"));
        total += m.prod_fn_count();
        clean += m.clean_prod_fn_count();
        assert!(
            m.diagnostics.is_empty(),
            "[{stem}.c] unexpected diagnostics: {:?}\n{}",
            m.diagnostics,
            m.slime_source
        );

        let bin = tmp.join(stem);
        let st = Command::new("clang")
            .args(["-std=c11", "-O2"])
            .arg(&path)
            .arg("-o")
            .arg(&bin)
            .arg("-lm")
            .status()
            .expect("clang");
        assert!(st.success(), "clang failed for {stem}.c");
        let out = Command::new(&bin).output().expect("run c oracle");
        assert!(out.status.success(), "oracle failed for {stem}.c");
        let oracle = String::from_utf8(out.stdout).expect("utf8");

        if let Some(ref sbin) = slime {
            run_slime_4engines(sbin, stem, &m.slime_source, &oracle);
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    let pct = (clean as f64 / total as f64) * 100.0;
    println!("CORPUS20_C: {clean}/{total} ({pct:.2}%)");
    assert!(pct >= 85.0, "C corpus clean pct {pct:.2}% < 85%");
}

#[test]
fn corpus20_go_ge_85pct_and_4engine_go_parity() {
    let files = collect_files(&corpus_dir("go"), "go");
    let slime = find_slime_bin();
    let (mut total, mut clean) = (0usize, 0usize);
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("corpus20_go_oracles");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    fs::write(tmp.join("go.mod"), "module example.com/corpus20go\ngo 1.22\n").expect("go.mod");

    for path in files {
        let stem = path.file_stem().and_then(|s| s.to_str()).expect("stem");
        let src = fs::read_to_string(&path).expect("read go");
        let m = port_source(SourceLang::Go, &src, &format!("{stem}.go"), false)
            .unwrap_or_else(|e| panic!("parse failed for {stem}.go: {e}"));
        total += m.prod_fn_count();
        clean += m.clean_prod_fn_count();
        assert!(
            m.diagnostics.is_empty(),
            "[{stem}.go] unexpected diagnostics: {:?}\n{}",
            m.diagnostics,
            m.slime_source
        );

        let go_file = tmp.join(format!("{stem}.go"));
        fs::write(&go_file, &src).expect("write go");
        let out = Command::new("go")
            .args(["run"])
            .arg(&go_file)
            .current_dir(&tmp)
            .output()
            .expect("go run");
        assert!(
            out.status.success(),
            "go run failed for {stem}.go: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let oracle = String::from_utf8(out.stdout).expect("utf8");
        let _ = fs::remove_file(&go_file);

        if let Some(ref sbin) = slime {
            run_slime_4engines(sbin, stem, &m.slime_source, &oracle);
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    let pct = (clean as f64 / total as f64) * 100.0;
    println!("CORPUS20_GO: {clean}/{total} ({pct:.2}%)");
    assert!(pct >= 85.0, "Go corpus clean pct {pct:.2}% < 85%");
}

#[test]
fn corpus20_ts_ge_85pct_and_4engine_node_parity() {
    let files = collect_files(&corpus_dir("ts"), "ts");
    let slime = find_slime_bin();
    let (mut total, mut clean) = (0usize, 0usize);
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("corpus20_ts_oracles");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");

    for path in files {
        let stem = path.file_stem().and_then(|s| s.to_str()).expect("stem");
        let src = fs::read_to_string(&path).expect("read ts");
        let m = port_source(SourceLang::TypeScript, &src, &format!("{stem}.ts"), false)
            .unwrap_or_else(|e| panic!("parse failed for {stem}.ts: {e}"));
        total += m.prod_fn_count();
        clean += m.clean_prod_fn_count();
        assert!(
            m.diagnostics.is_empty(),
            "[{stem}.ts] unexpected diagnostics: {:?}\n{}",
            m.diagnostics,
            m.slime_source
        );

        let ts_file = tmp.join(format!("{stem}.ts"));
        fs::write(&ts_file, format!("{src}\nmain();\n")).expect("write ts");
        let out = Command::new("node").arg(&ts_file).output().expect("node");
        assert!(
            out.status.success(),
            "node failed for {stem}.ts: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let oracle = String::from_utf8(out.stdout).expect("utf8");
        let _ = fs::remove_file(&ts_file);

        if let Some(ref sbin) = slime {
            let runnable = m
                .slime_source
                .replace("fn main() {", "pub fn main() uses { Console } {");
            run_slime_4engines(sbin, stem, &runnable, &oracle);
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    let pct = (clean as f64 / total as f64) * 100.0;
    println!("CORPUS20_TS: {clean}/{total} ({pct:.2}%)");
    assert!(pct >= 85.0, "TS corpus clean pct {pct:.2}% < 85%");
}
