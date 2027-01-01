//! End-to-end tests for `slime explain codegen` and `slime test|run --backend jit --jit-verify`.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_tmp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}_{seq}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn run_slime(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(args)
        .output()
        .expect("run slime binary")
}

fn assert_py(script: &str, args: &[&str]) {
    let out = Command::new("python3")
        .args(["-c", script])
        .args(args)
        .output()
        .expect("run python3");
    assert!(
        out.status.success(),
        "python assertion failed\nstdout: {}\nstderr: {}\nargs: {args:?}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn explain_codegen_native_matches_real_ir_traps_allocs_and_objdump() {
    let root = repo_root();
    let cart = root.join("examples/cartridge_demo");
    let cart_s = cart.to_str().expect("utf8 path");

    // 1. integrate_batch: @no_alloc verified, stack allocas eliminated, traps elided 11 -> 1.
    let integ = run_slime(&[
        "explain", "codegen", cart_s, "--fn", "integrate_batch", "--target", "native", "--opt", "speed", "--json",
    ]);
    assert!(integ.status.success(), "{}", String::from_utf8_lossy(&integ.stderr));
    let integ_json = String::from_utf8(integ.stdout).expect("utf8");
    assert_py(
        r#"
import json, sys
d = json.loads(sys.argv[1])
assert d["schema_version"] == 1
assert d["fn"] == "integrate_batch"
assert d["target"] == "native"
assert d["no_alloc_attr"] is True and d["no_alloc_verified"] is True
assert d["mir_heap_allocs"] == [] and d["alloc_chains"] == []
assert len(d["blocks"]) > 0
assert any(b["start_line"] == 75 for b in d["blocks"]), d["blocks"]
ll = d["llvm"]
assert ll["symbol_present"] is True and ll["emitted_bytes"] == d["emitted_bytes"] > 0
assert ll["size_source"] in ("macho_symtab", "elf_symtab", "coff_symtab")
assert len(d["mir_traps"]) > ll["post_opt_trap_count"]
assert ll["pre_opt_trap_count"] >= ll["post_opt_trap_count"]
assert ll["elided_trap_count"] == ll["pre_opt_trap_count"] - ll["post_opt_trap_count"]
assert ll["post_opt_trap_count"] == len(ll["surviving_ir_traps"])
assert ll["asm_trap_count"] == len(ll["surviving_asm_traps"]) >= 1
assert any("__slime_chk_slice_24_4" in s for s in ll["surviving_ir_traps"])
assert any("__slime_chk_slice_24_4" in s for s in ll["surviving_asm_traps"])
assert ll["heap_calls"] == []
assert ll["pre_opt_alloca_count"] > 0 and ll["stack_allocas"] == []
"#,
        &[&integ_json],
    );

    // 2. parse_u32_ascii: surviving overflow trap visible in both IR and objdump relocs.
    let parse_out = run_slime(&[
        "explain", "codegen", cart_s, "--fn", "parse_u32_ascii", "--target", "native", "--opt", "speed", "--json",
    ]);
    assert!(parse_out.status.success(), "{}", String::from_utf8_lossy(&parse_out.stderr));
    let parse_json = String::from_utf8(parse_out.stdout).expect("utf8");
    assert_py(
        r#"
import json, sys
d = json.loads(sys.argv[1])
ll = d["llvm"]
assert any("with.overflow" in s for s in ll["surviving_ir_traps"]), ll["surviving_ir_traps"]
assert any("__slime_trap" in s for s in ll["surviving_asm_traps"]), ll["surviving_asm_traps"]
assert any("__slime_chk_slice_1_1" in s for s in ll["surviving_asm_traps"]), ll["surviving_asm_traps"]
assert any(b["code"] == "IntegerOverflow" and b["survives_in_ir"] for b in d["trap_breakdown"])
"#,
        &[&parse_json],
    );

    // 3. w2_columns_filter.slime: columns<T> allocation & real NEON/vectorized instructions.
    let w2 = root.join("bench/v03/slime/w2_columns_filter.slime");
    let w2_s = w2.to_str().expect("utf8 path");
    let cpu = if cfg!(target_arch = "aarch64") { "apple-m1" } else { "x86-64-v3" };
    let w2_out = run_slime(&[
        "explain", "codegen", w2_s, "--fn", "w2_make_columns",
        "--target", "native", "--opt", "speed", "--target-cpu", cpu, "--json",
    ]);
    assert!(w2_out.status.success(), "{}", String::from_utf8_lossy(&w2_out.stderr));
    let w2_json = String::from_utf8(w2_out.stdout).expect("utf8");
    assert_py(
        r#"
import json, sys
d = json.loads(sys.argv[1])
assert d["no_alloc_attr"] is False and d["no_alloc_verified"] is False
assert len(d["mir_heap_allocs"]) >= 1
ll = d["llvm"]
assert ll["emitted_bytes"] > 0
assert len(ll["heap_calls"]) >= 1, ll["heap_calls"]
vec = ll["vectorization"]
assert vec["width_bits"] > 0 and vec["asm_vector_inst_count"] > 0 and vec["label"] != "none", vec
assert len(vec["sample_asm_insts"]) > 0
"#,
        &[&w2_json],
    );

    // 4. Native `--opt none` vs `--opt speed` proves real trap & alloca reduction,
    //    and matches `slime build --lib --target c --release` object bytes 1:1.
    let tmp = unique_tmp_dir("explain_native_parity");
    let src = tmp.join("pure.slime");
    fs::write(
        &src,
        "@no_alloc\n\
         @export(\"const_checked\")\n\
         pub fn const_checked() -> i32 {\n\
             let a = 10\n\
             let b = 32\n\
             a + b\n\
         }\n",
    )
    .expect("write pure.slime");
    let src_s = src.to_str().expect("utf8");

    let o0 = run_slime(&[
        "explain", "codegen", src_s, "--fn", "const_checked", "--target", "native", "--opt", "none", "--json",
    ]);
    let o3 = run_slime(&[
        "explain", "codegen", src_s, "--fn", "const_checked", "--target", "native", "--opt", "speed", "--json",
    ]);
    assert!(o0.status.success() && o3.status.success());
    assert_py(
        r#"
import json, sys
d0, d3 = json.loads(sys.argv[1]), json.loads(sys.argv[2])
assert d0["llvm"]["post_opt_trap_count"] > 0
assert d3["llvm"]["post_opt_trap_count"] == 0
assert len(d3["mir_traps"]) > d3["llvm"]["post_opt_trap_count"]
assert d3["llvm"]["pre_opt_trap_count"] >= d3["llvm"]["post_opt_trap_count"]
assert d3["llvm"]["asm_trap_count"] == 0
assert d3["llvm"]["symbol_name"] == "const_checked"
assert d3["export_symbol"] == "const_checked"
"#,
        &[
            &String::from_utf8(o0.stdout).expect("utf8"),
            &String::from_utf8(o3.stdout).expect("utf8"),
        ],
    );

    // Cross-check emitted_bytes directly against `slime build --lib --target c --release` object symbol.
    let build_out = tmp.join("c_out");
    let b = run_slime(&[
        "build", src_s, "--lib", "--target", "c", "--release", "--opt", "speed",
        "--out", build_out.to_str().expect("utf8"),
    ]);
    assert!(b.status.success(), "{}", String::from_utf8_lossy(&b.stderr));
    let obj = build_out.join("libpure.o");
    let explain_const = run_slime(&[
        "explain", "codegen", src_s, "--fn", "const_checked", "--target", "native", "--opt", "speed", "--json",
    ]);
    assert!(explain_const.status.success());
    let why_out = run_slime(&[
        "size", obj.to_str().expect("utf8"), "--why", "--source", src_s, "--json",
    ]);
    assert!(why_out.status.success(), "{}", String::from_utf8_lossy(&why_out.stderr));
    let syms = Command::new("llvm-objdump").args(["--syms"]).arg(&obj).output().expect("llvm-objdump --syms");
    let secs = Command::new("llvm-objdump").args(["-h"]).arg(&obj).output().expect("llvm-objdump -h");
    assert_py(
        r#"
import json, sys
exp = json.loads(sys.argv[1])
why = json.loads(sys.argv[2])
syms_text, secs_text = sys.argv[3], sys.argv[4]
assert exp["llvm"]["artifact_raw_bytes"] == why["total_raw_bytes"], (exp["llvm"]["artifact_raw_bytes"], why["total_raw_bytes"])
reasons = {r["subject"]: r["linked_bytes"] for r in why["inclusion_reasons"]}
if "const_checked" in reasons:
    assert exp["emitted_bytes"] == reasons["const_checked"], (exp["emitted_bytes"], reasons["const_checked"])
else:
    # Mach-O: verify exact symbol span from llvm-objdump --syms + -h
    entries = []
    for line in syms_text.splitlines():
        parts = line.split()
        if len(parts) >= 4 and "F" in parts and "__TEXT,__text" in parts and not parts[-1].startswith("ltmp"):
            entries.append((int(parts[0], 16), parts[-1]))
    entries.sort()
    sec_end = None
    for line in secs_text.splitlines():
        cols = line.split()
        if len(cols) >= 4 and cols[1] == "__text":
            sec_end = int(cols[2], 16) + int(cols[3], 16)
    start = next(a for a, n in entries if n == "_const_checked")
    end = next((a for a, _ in entries if a > start), sec_end)
    assert exp["emitted_bytes"] == end - start, (exp["emitted_bytes"], end - start)
"#,
        &[
            &String::from_utf8(explain_const.stdout).expect("utf8"),
            &String::from_utf8(why_out.stdout).expect("utf8"),
            &String::from_utf8_lossy(&syms.stdout),
            &String::from_utf8_lossy(&secs.stdout),
        ],
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn explain_codegen_web_matches_size_why_and_wasm_objdump_1_to_1() {
    let tmp = unique_tmp_dir("explain_web_parity");
    let src = tmp.join("vec_math.slime");
    fs::write(
        &src,
        "@no_alloc\n\
         @export(\"dot_scaled\")\n\
         pub fn dot_scaled(a: [f32], b: [f32]) -> f32 {\n\
             let n = if a.len() < b.len() { a.len() } else { b.len() }\n\
             let mut acc = 0.0\n\
             for i in 0..n {\n\
                 acc = acc + a[i] * b[i]\n\
             }\n\
             acc\n\
         }\n",
    )
    .expect("write vec_math.slime");
    let src_s = src.to_str().expect("utf8");
    let root = repo_root();

    for (target_input, fn_name, sym_name, simd_flag, out_name) in [
        (src_s, "dot_scaled", "dot_scaled", "--simd128", "vec_math.wasm"),
        (
            root.join("examples/dsp_cartridge").to_str().expect("utf8"),
            "dsp_process",
            "dsp_process",
            "--simd128",
            "dsp_cartridge.wasm",
        ),
        (
            root.join("examples/cartridge_demo").to_str().expect("utf8"),
            "fnv1a_32",
            "fnv1a_32",
            "--no-simd128",
            "cartridge_demo.wasm",
        ),
    ] {
        let out_dir = tmp.join(format!("out_{sym_name}"));
        let lock_path = PathBuf::from(target_input).join("slime.lock");
        let had_lock = lock_path.exists();
        let build = run_slime(&[
            "build", target_input, "--target", "web", "--release", "--opt", "speed",
            simd_flag, "--out", out_dir.to_str().expect("utf8"),
        ]);
        if PathBuf::from(target_input).is_dir() && !had_lock {
            let _ = fs::remove_file(&lock_path);
        }
        assert!(build.status.success(), "{target_input}: {}", String::from_utf8_lossy(&build.stderr));

        let wasm = out_dir.join(out_name);
        let why = run_slime(&[
            "size", wasm.to_str().expect("utf8"), "--why", "--source", target_input, "--json",
        ]);
        assert!(why.status.success(), "{}", String::from_utf8_lossy(&why.stderr));

        let explain = run_slime(&[
            "explain", "codegen", target_input, "--fn", fn_name,
            "--target", "web", "--opt", "speed", simd_flag, "--json",
        ]);
        assert!(explain.status.success(), "{}", String::from_utf8_lossy(&explain.stderr));

        let expected_simd = simd_flag == "--simd128";
        assert_py(
            r#"
import json, sys
exp = json.loads(sys.argv[1])
why = json.loads(sys.argv[2])
sym_name = sys.argv[3]
expected_simd = sys.argv[4] == "true"
reasons = {r["subject"]: r["linked_bytes"] for r in why["inclusion_reasons"]}
assert sym_name in reasons, reasons
assert exp["target"] == "web"
assert exp["size_source"] == "wasm_sym"
assert exp["emitted_bytes"] == reasons[sym_name], (sym_name, exp["emitted_bytes"], reasons[sym_name])
assert exp["llvm"]["artifact_raw_bytes"] == why["total_raw_bytes"], (sym_name, exp["llvm"]["artifact_raw_bytes"], why["total_raw_bytes"])
assert exp["llvm"]["simd128"] is expected_simd
assert exp["llvm"]["stack_frame_bytes"] is not None
assert exp["llvm"]["asm_trap_count"] == len(exp["llvm"]["surviving_asm_traps"])
"#,
            &[
                &String::from_utf8(explain.stdout).expect("utf8"),
                &String::from_utf8(why.stdout).expect("utf8"),
                sym_name,
                if expected_simd { "true" } else { "false" },
            ],
        );
    }

    // Confirm real `wasm simd128 (128-bit)` detection against `slime build --target web --opt speed --simd128`.
    let simd_src = tmp.join("simd_saxpy.slime");
    fs::write(
        &simd_src,
        "@no_alloc\n\
         @export(\"saxpy\")\n\
         pub fn saxpy(mut dst: [f32], src: [f32], k: f32) {\n\
             let n = if dst.len() < src.len() { dst.len() } else { src.len() }\n\
             for i in 0..n {\n\
                 dst[i] = dst[i] + src[i] * k\n\
             }\n\
         }\n",
    )
    .expect("write simd_saxpy.slime");
    let simd_s = simd_src.to_str().expect("utf8");
    let simd_on = run_slime(&[
        "explain", "codegen", simd_s, "--fn", "saxpy",
        "--target", "web", "--opt", "speed", "--simd128", "--json",
    ]);
    let simd_off = run_slime(&[
        "explain", "codegen", simd_s, "--fn", "saxpy",
        "--target", "web", "--opt", "speed", "--no-simd128", "--json",
    ]);
    assert!(simd_on.status.success() && simd_off.status.success());
    assert_py(
        r#"
import json, sys
on, off = json.loads(sys.argv[1]), json.loads(sys.argv[2])
assert on["llvm"]["vectorization"]["label"] == "wasm simd128 (128-bit)", on["llvm"]["vectorization"]
assert on["llvm"]["vectorization"]["width_bits"] == 128
assert on["llvm"]["vectorization"]["asm_vector_inst_count"] > 0
assert on["llvm"]["vectorization"]["ir_vector_op_count"] > 0
assert off["llvm"]["vectorization"]["label"] == "none", off["llvm"]["vectorization"]
assert off["llvm"]["vectorization"]["asm_vector_inst_count"] == 0
"#,
        &[
            &String::from_utf8(simd_on.stdout).expect("utf8"),
            &String::from_utf8(simd_off.stdout).expect("utf8"),
        ],
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn explain_codegen_gpu_reports_bindings_workgroup_and_pruned_columns() {
    let root = repo_root();

    // 1. Compute kernel in examples/cartridge_demo matches `slime inspect draw`.
    let cart = root.join("examples/cartridge_demo");
    let comp = run_slime(&[
        "explain", "codegen", cart.to_str().expect("utf8"),
        "--fn", "advect_positions", "--target", "gpu", "--json",
    ]);
    assert!(comp.status.success(), "{}", String::from_utf8_lossy(&comp.stderr));
    let draw_cart = run_slime(&[
        "inspect", "draw", cart.join("src/main.slime").to_str().expect("utf8"), "--json",
    ]);
    assert!(draw_cart.status.success());
    assert_py(
        r#"
import json, sys
d = json.loads(sys.argv[1])
insp = json.loads(sys.argv[2])
assert d["llvm"] is None and d["emitted_bytes"] is None
g = d["gpu"]
assert g["stage"] == "compute"
assert g["workgroup_size"] == [64, 1, 1]
assert g["workgroup_storage_bytes"] == insp["manifest"]["workgroup_storage_bytes"]
assert g["shader_sizes"] == insp["shaders"]
expected_names = [u["name"] for u in insp["manifest"]["uniforms"]] + [s["name"] for s in insp["manifest"]["storage_columns"]]
assert [b["name"] for b in g["bindings"]] == expected_names
"#,
        &[
            &String::from_utf8(comp.stdout).expect("utf8"),
            &String::from_utf8(draw_cart.stdout).expect("utf8"),
        ],
    );

    // 2. Auto-detected @gpu(vertex) in examples/02_particle_arena.slime reports pruned Particle.vel.
    let arena = root.join("examples/02_particle_arena.slime");
    let vert = run_slime(&[
        "explain", "codegen", arena.to_str().expect("utf8"), "--fn", "particle_vert", "--json",
    ]);
    assert!(vert.status.success(), "{}", String::from_utf8_lossy(&vert.stderr));
    let draw_arena = run_slime(&["inspect", "draw", arena.to_str().expect("utf8"), "--json"]);
    assert!(draw_arena.status.success());
    assert_py(
        r#"
import json, sys
d = json.loads(sys.argv[1])
insp = json.loads(sys.argv[2])
assert d["llvm"] is None and d["no_alloc_attr"] is True and d["no_alloc_verified"] is True
g = d["gpu"]
assert g["stage"] == "vertex"
assert g["active_vertex_row_bytes"] == insp["manifest"]["active_vertex_row_bytes"] == 28
assert [c["column_name"] for c in g["active_columns"]] == ["pos", "life", "color"]
assert [c["column_name"] for c in g["pruned_columns"]] == ["vel"]
assert g["pruned_columns"][0]["stride_bytes"] == 8
assert g["pruned_columns"][0]["active"] is False
"#,
        &[
            &String::from_utf8(vert.stdout).expect("utf8"),
            &String::from_utf8(draw_arena.stdout).expect("utf8"),
        ],
    );

    // 3. Also test renamed @export alias + fragment shader stage in examples/cartridge_demo.
    let frag = run_slime(&[
        "explain", "codegen", cart.to_str().expect("utf8"),
        "--fn", "quad_frag", "--target", "gpu", "--json",
    ]);
    assert!(frag.status.success(), "{}", String::from_utf8_lossy(&frag.stderr));
    assert_py(
        r#"
import json, sys
d = json.loads(sys.argv[1])
assert d["gpu"]["stage"] == "fragment"
assert d["gpu"]["workgroup_size"] is None
assert d["gpu"]["workgroup_storage_bytes"] == 0
assert d["gpu"]["workgroup_vars"] == []
"#,
        &[&String::from_utf8(frag.stdout).expect("utf8")],
    );
}

#[test]
fn explain_codegen_errors_and_dispatch_do_not_collide() {
    let root = repo_root();
    let cart = root.join("examples/cartridge_demo");
    let cart_s = cart.to_str().expect("utf8");

    // Missing --fn -> exit 2.
    assert_eq!(run_slime(&["explain", "codegen", cart_s]).status.code(), Some(2));
    // Incompatible target flags -> exit 2.
    assert_eq!(
        run_slime(&["explain", "codegen", cart_s, "--fn", "fnv1a_32", "--target", "web", "--target-cpu", "native"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        run_slime(&["explain", "codegen", cart_s, "--fn", "fnv1a_32", "--target", "native", "--simd128"])
            .status
            .code(),
        Some(2)
    );
    // Missing function lists available names (including @gpu entries).
    let missing = run_slime(&["explain", "codegen", cart_s, "--fn", "no_such_fn"]);
    assert_eq!(missing.status.code(), Some(1));
    let err = String::from_utf8_lossy(&missing.stderr);
    assert!(err.contains("integrate_batch") && err.contains("advect_positions"), "{err}");

    // Non-@gpu function with --target gpu fails cleanly listing @gpu entry points.
    let not_gpu = run_slime(&["explain", "codegen", cart_s, "--fn", "fnv1a_32", "--target", "gpu"]);
    assert_eq!(not_gpu.status.code(), Some(1));
    let err_gpu = String::from_utf8_lossy(&not_gpu.stderr);
    assert!(err_gpu.contains("not a `@gpu` entry point") && err_gpu.contains("advect_positions"), "{err_gpu}");

    // Existing `slime explain` subcommands remain intact.
    assert!(run_slime(&["explain", "E0404"]).status.success());
    assert!(run_slime(&["explain", "--list"]).status.success());
}

#[test]
fn slime_test_and_run_jit_verify_on_real_packages_and_faults() {
    let root = repo_root();

    for (rel, expected_passed) in [
        ("examples/cartridge_demo", 2),
        ("packages/dsp_ring", 2), // Q06 (157f2023) added 2 unit tests to packages/dsp_ring/src/lib.slime
        ("apps/slime_studio/core", 6),
    ] {
        let pkg = root.join(rel);
        let out = run_slime(&["test", pkg.to_str().expect("utf8"), "--backend", "jit", "--jit-verify", "--json"]);
        assert!(
            out.status.success(),
            "{rel}: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        assert_py(
            r#"
import json, sys
d = json.loads(sys.argv[1])
assert d["backend"] == "jit" and d["jit_verify"] is True
assert d["passed"] == int(sys.argv[2]) and d["failed"] == 0
"#,
            &[&String::from_utf8(out.stdout).expect("utf8"), &expected_passed.to_string()],
        );
    }

    // `slime run --backend jit --jit-verify` works cleanly and rejects `--jit-verify` without `--backend jit`.
    let tmp = unique_tmp_dir("jit_verify_cli");
    let ok_src = tmp.join("ok.slime");
    fs::write(&ok_src, "pub fn main() -> i32 { 42 }\n").expect("write ok.slime");
    let ok_s = ok_src.to_str().expect("utf8");
    let run_ok = run_slime(&["run", ok_s, "--backend", "jit", "--jit-verify", "--json"]);
    assert!(run_ok.status.success(), "{}", String::from_utf8_lossy(&run_ok.stderr));
    assert!(String::from_utf8_lossy(&run_ok.stdout).contains("\"result\":42"));

    assert_eq!(run_slime(&["run", ok_s, "--backend", "vm", "--jit-verify"]).status.code(), Some(2));
    assert_eq!(run_slime(&["test", ok_s, "--backend", "vm", "--jit-verify"]).status.code(), Some(2));
    assert_eq!(run_slime(&["test", ok_s, "--jit-verify"]).status.code(), Some(2));

    // Runtime out-of-bounds trap fails cleanly under `--backend jit --jit-verify`.
    let oob_src = tmp.join("oob.slime");
    fs::write(
        &oob_src,
        "fn read_oob(xs: [i32]) -> i32 { xs[5usize] }\n\
         test \"oob fails\" {\n\
             let _ = read_oob([1, 2])\n\
         }\n",
    )
    .expect("write oob.slime");
    let oob_out = run_slime(&[
        "test", oob_src.to_str().expect("utf8"), "--backend", "jit", "--jit-verify", "--json",
    ]);
    assert_eq!(oob_out.status.code(), Some(1), "{}", String::from_utf8_lossy(&oob_out.stderr));
    assert_py(
        r#"
import json, sys
d = json.loads(sys.argv[1])
assert d["backend"] == "jit" and d["jit_verify"] is True
assert d["passed"] == 0 and d["failed"] == 1
assert "OutOfBounds" in d["tests"][0]["error"], d["tests"][0]
"#,
        &[&String::from_utf8(oob_out.stdout).expect("utf8")],
    );

    let _ = fs::remove_dir_all(&tmp);
}
