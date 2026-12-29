//! Subprocess end-to-end tests driving the real compiled `slime` binary across
//! every subcommand: `new`, `check`, `fmt`, `run` (vm/jit/native), `test`,
//! `build` (native, web, web+--bundle-html, --lib web, --lib c), `size`,
//! `inspect draw`, `query`, `dev --once`, and `lsp`.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn executable(dir: &Path, stem: &str) -> PathBuf {
    dir.join(format!("{stem}{}", std::env::consts::EXE_SUFFIX))
}

fn unique_tmp(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime_cli_{label}_{}_{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn run_slime(args: &[&str], cwd: Option<&Path>) -> std::process::Output {
    let mut cmd = Command::new(slime_bin());
    cmd.args(args);
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    cmd.output().expect("spawn slime binary")
}

#[test]
fn c_header_name_error_is_located_before_artifacts() {
    let tmp = unique_tmp("c_reserved_name");
    let source = tmp.join("bad.slime");
    fs::write(&source, "pub fn double() -> u32 { 3u32 }\n").expect("write bad.slime");
    let out = tmp.join("out");
    let result = run_slime(&[
        "build", source.to_str().expect("utf8 source"), "--lib", "--target", "c",
        "--emit-iface", "--out", out.to_str().expect("utf8 out"),
    ], None);
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("bad.slime:1:1:"), "{stderr}");
    assert!(stderr.contains("reserved export symbol"), "{stderr}");
    assert_eq!(fs::read_dir(out).expect("read out dir").count(), 0);

    let package = tmp.join("package");
    fs::create_dir_all(&package).expect("create package dir");
    fs::write(package.join("slime.toml"), "[package]\nname = \"badpkg\"\nversion = \"0.1.0\"\n").expect("write slime.toml");
    fs::write(package.join("lib.slime"), "pub fn double() -> u32 { 3u32 }\n").expect("write lib.slime");
    let pkg_out = tmp.join("pkg_out");
    let result = run_slime(&[
        "build", package.to_str().expect("utf8 package"), "--lib", "--target", "c",
        "--emit-iface", "--out", pkg_out.to_str().expect("utf8 pkg_out"),
    ], None);
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("lib.slime:1:1:"), "{stderr}");
    assert_eq!(fs::read_dir(pkg_out).expect("read pkg_out dir").count(), 0);

    let collision = tmp.join("collision.slime");
    fs::write(&collision, "@copy pub enum State { Idle, Busy(u32) }\n@copy pub struct StateTag { pub value: u32 }\n@export pub fn read(e: State, t: StateTag) -> u32 { t.value }\n").expect("write collision.slime");
    let collision_out = tmp.join("collision_out");
    let result = run_slime(&[
        "build", collision.to_str().expect("utf8 collision"), "--lib", "--target", "c",
        "--out", collision_out.to_str().expect("utf8 collision_out"),
    ], None);
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.is_empty(), "{stderr}");
    assert!(collision_out.join("collision.h").exists());
}

fn valid_json(raw: &str) -> bool {
    let Ok(mut child) = Command::new("python3")
        .args(["-c", "import json,sys; json.loads(sys.stdin.read())"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(raw.as_bytes());
    }
    child.wait().map(|s| s.success()).unwrap_or(false)
}

#[test]
fn cli_new_check_fmt_run_and_test() {
    let tmp = unique_tmp("core");

    // 1. `slime new` for app, game, and lib templates.
    for (name, tmpl, entry) in [
        ("demo_app", "app", "main.slime"),
        ("demo_game", "game", "main.slime"),
        ("demo_lib", "lib", "lib.slime"),
    ] {
        let out = run_slime(&["new", name, "--template", tmpl], Some(&tmp));
        assert!(
            out.status.success(),
            "new {name} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let entry_path = tmp.join(name).join(entry);
        assert!(entry_path.exists());
        let ep = entry_path.to_str().expect("utf8 path");

        // `slime check` (human + --json)
        let chk = run_slime(&["check", ep], None);
        assert!(chk.status.success(), "check {name}: {}", String::from_utf8_lossy(&chk.stderr));
        let chk_j = run_slime(&["check", ep, "--json"], None);
        assert!(chk_j.status.success());
        assert!(valid_json(&String::from_utf8_lossy(&chk_j.stdout)));

        // `slime test` (--json)
        let tst = run_slime(&["test", ep, "--json"], None);
        assert!(
            tst.status.success(),
            "test {name} failed: {} {}",
            String::from_utf8_lossy(&tst.stdout),
            String::from_utf8_lossy(&tst.stderr)
        );
        let tst_out = String::from_utf8_lossy(&tst.stdout);
        assert!(valid_json(&tst_out), "invalid test json: {tst_out}");
        assert!(tst_out.contains("\"failed\":0"));
    }

    // 2. `slime fmt --check` and `slime fmt` rewrite.
    let app_file = tmp.join("demo_app/main.slime");
    let app_str = app_file.to_str().expect("utf8");
    let messy = "pub fn main( ) -> i32 { 1+2 }\n";
    let messy_path = tmp.join("messy.slime");
    fs::write(&messy_path, messy).expect("write messy");
    let ms = messy_path.to_str().expect("utf8");
    assert!(!run_slime(&["fmt", ms, "--check"], None).status.success());
    assert!(run_slime(&["fmt", ms], None).status.success());
    assert!(run_slime(&["fmt", ms, "--check"], None).status.success());

    // 3. `slime run` across ALL THREE backends: vm, jit, native -> exact parity (42).
    for backend in ["vm", "jit", "native"] {
        let out = run_slime(&["run", app_str, "--backend", backend, "--json"], None);
        assert!(
            out.status.success(),
            "run --backend {backend} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(valid_json(&stdout), "invalid run json: {stdout}");
        assert!(stdout.contains("\"result\":42"), "backend {backend} got {stdout}");
    }

    // Typed --arg invocation on add_scaled(10, 11, 2) == 42.
    let out_args = run_slime(
        &[
            "run", app_str, "--fn", "add_scaled",
            "--arg", "i32:10", "--arg", "i32:11", "--arg", "i32:2",
            "--backend", "jit",
        ],
        None,
    );
    assert!(out_args.status.success());
    assert_eq!(String::from_utf8_lossy(&out_args.stdout).trim(), "42");

    // 4. `slime check` fails cleanly on invalid file.
    let bad = tmp.join("bad.slime");
    fs::write(&bad, "pub fn broken() -> i32 { true }\n").expect("write bad");
    let bad_out = run_slime(&["check", bad.to_str().expect("utf8")], None);
    assert!(!bad_out.status.success());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn cli_build_native_web_bundle_libs_and_size() {
    let tmp = unique_tmp("build");
    assert!(run_slime(&["new", "wapp", "--template", "app"], Some(&tmp)).status.success());
    assert!(run_slime(&["new", "wlib", "--template", "lib"], Some(&tmp)).status.success());
    assert!(run_slime(&["new", "wgame", "--template", "game"], Some(&tmp)).status.success());

    let app_src = tmp.join("wapp/main.slime");
    let lib_src = tmp.join("wlib/lib.slime");
    let game_src = tmp.join("wgame/main.slime");

    // 1. Native executable build + --emit-llvm + execute + `slime size` on ELF.
    let native_dir = tmp.join("out_native");
    let bn = run_slime(
        &[
            "build", app_src.to_str().expect("utf8"),
            "--target", "native", "--emit-llvm",
            "--out", native_dir.to_str().expect("utf8"),
            "--json",
        ],
        None,
    );
    assert!(bn.status.success(), "native build failed: {}", String::from_utf8_lossy(&bn.stderr));
    let bn_s = String::from_utf8_lossy(&bn.stdout);
    assert!(valid_json(&bn_s), "invalid build json: {bn_s}");
    assert!(native_dir.join("main.ll").exists());
    let bin = executable(&native_dir, "main");
    let run_bin = Command::new(&bin).output().expect("exec native bin");
    assert!(run_bin.status.success());
    assert_eq!(String::from_utf8_lossy(&run_bin.stdout).trim(), "42");
    let sz_elf = run_slime(&["size", bin.to_str().expect("utf8"), "--json"], None);
    assert!(sz_elf.status.success());
    assert!(valid_json(&String::from_utf8_lossy(&sz_elf.stdout)));

    // 2. Web build --lib with custom @export("slime_energy_x2") -> .wasm + .d.ts + .mjs + Node exec!
    let web_lib_dir = tmp.join("out_weblib");
    let bw = run_slime(
        &[
            "build", lib_src.to_str().expect("utf8"),
            "--lib", "--target", "web",
            "--out", web_lib_dir.to_str().expect("utf8"),
            "--budget-kb", "15",
            "--json",
        ],
        None,
    );
    assert!(bw.status.success(), "web lib build failed: {} {}", String::from_utf8_lossy(&bw.stdout), String::from_utf8_lossy(&bw.stderr));
    assert!(web_lib_dir.join("lib.wasm").exists());
    assert!(web_lib_dir.join("lib.d.ts").exists());
    assert!(web_lib_dir.join("lib.d.mts").exists());
    assert!(web_lib_dir.join("lib.mjs").exists());
    // Confirm the custom @export symbol `slime_energy_x2` actually runs in Node.js!
    let node_out = Command::new("node")
        .args([
            "-e",
            &format!(
                "const fs=require('node:fs');\
                 WebAssembly.instantiate(fs.readFileSync({:?})).then(({{instance}})=>{{\
                   const v=instance.exports.slime_energy_x2(3,4);\
                   if(v!==48) process.exit(2);\
                   console.log(v);\
                 }}).catch(e=>{{console.error(e);process.exit(3);}});",
                web_lib_dir.join("lib.wasm").display().to_string()
            ),
        ])
        .output()
        .expect("node exec");
    assert!(node_out.status.success(), "node wasm alias failed: {}", String::from_utf8_lossy(&node_out.stderr));
    assert_eq!(String::from_utf8_lossy(&node_out.stdout).trim(), "48");

    // `slime size` fails loudly when budget is exceeded.
    let sz_fail = run_slime(
        &["size", web_lib_dir.join("lib.wasm").to_str().expect("utf8"), "--budget-kb", "0.01"],
        None,
    );
    assert!(!sz_fail.status.success());

    // 3. C-ABI library build (`--lib --target c`) -> lib*.o + lib*.a + .h + real C11 link & exec!
    let c_lib_dir = tmp.join("out_clib");
    let bc = run_slime(
        &[
            "build", lib_src.to_str().expect("utf8"),
            "--lib", "--target", "c",
            "--out", c_lib_dir.to_str().expect("utf8"),
            "--json",
        ],
        None,
    );
    assert!(
        bc.status.success(),
        "c lib build failed: {} {}",
        String::from_utf8_lossy(&bc.stdout),
        String::from_utf8_lossy(&bc.stderr)
    );
    assert!(c_lib_dir.join("liblib.o").exists());
    assert!(c_lib_dir.join("lib.h").exists());
    let c_driver = c_lib_dir.join("driver.c");
    fs::write(
        &c_driver,
        "#include \"lib.h\"\n#include <stdio.h>\nint main(void) { printf(\"%d\\n\", slime_energy_x2(3, 4)); return 0; }\n",
    )
    .expect("write c driver");
    let c_bin = executable(&c_lib_dir, "driver");
    let cc_out = Command::new("clang")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(&c_lib_dir)
        .arg(&c_driver)
        .arg(c_lib_dir.join("liblib.o"))
        .arg("-o")
        .arg(&c_bin)
        .output()
        .expect("clang link c driver");
    assert!(cc_out.status.success(), "clang c link failed: {}", String::from_utf8_lossy(&cc_out.stderr));
    let c_run = Command::new(&c_bin).output().expect("run c driver");
    assert!(c_run.status.success());
    assert_eq!(String::from_utf8_lossy(&c_run.stdout).trim(), "48");

    // 4. Web game build with --emit-shaders + --bundle-html (single playable .html!).
    let game_dir = tmp.join("out_game");
    let bg = run_slime(
        &[
            "build", game_src.to_str().expect("utf8"),
            "--target", "web", "--emit-shaders", "--bundle-html",
            "--out", game_dir.to_str().expect("utf8"),
            "--json",
        ],
        None,
    );
    assert!(bg.status.success(), "game web build failed: {} {}", String::from_utf8_lossy(&bg.stdout), String::from_utf8_lossy(&bg.stderr));
    for f in ["main.wasm", "main.wgsl", "main.manifest.json", "main.spv", "main.msl", "main.hlsl", "main.html"] {
        assert!(game_dir.join(f).exists(), "missing game build output {f}");
    }
    let html = fs::read_to_string(game_dir.join("main.html")).expect("read main.html");
    assert!(html.contains("id=\"btn-play\"") && html.contains("id=\"scrub\""));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn cli_inspect_draw_query_dev_and_lsp() {
    let root = repo_root();
    let arena = root.join("examples/02_particle_arena.slime");
    let arena_s = arena.to_str().expect("utf8");

    // 1. `slime inspect draw` on real examples/02_particle_arena.slime + apps/slime_asteroids/main.slime.
    for path in [
        arena_s.to_owned(),
        root.join("apps/slime_asteroids/main.slime").to_str().expect("utf8").to_owned(),
    ] {
        let insp = run_slime(&["inspect", "draw", &path, "--json"], None);
        assert!(insp.status.success(), "inspect draw failed on {path}: {}", String::from_utf8_lossy(&insp.stderr));
        let s = String::from_utf8_lossy(&insp.stdout);
        assert!(valid_json(&s), "invalid inspect json: {s}");
        assert!(s.contains("\"wgsl_bytes\""));
    }

    // 2. `slime query` (symbols + diagnostics + stats).
    for q in ["diagnostics", "symbols", "stats"] {
        let out = run_slime(&["query", arena_s, q, "--json"], None);
        assert!(out.status.success(), "query {q} failed: {}", String::from_utf8_lossy(&out.stderr));
        assert!(valid_json(&String::from_utf8_lossy(&out.stdout)));
    }

    // 3. `slime dev --once --json` on generated app (Cranelift JIT).
    let tmp = unique_tmp("dev");
    assert!(run_slime(&["new", "dapp", "--template", "app"], Some(&tmp)).status.success());
    let dapp = tmp.join("dapp/main.slime");
    let dev = run_slime(&["dev", dapp.to_str().expect("utf8"), "--fn", "main", "--once", "--json"], None);
    assert!(dev.status.success(), "dev --once failed: {}", String::from_utf8_lossy(&dev.stderr));
    let dev_s = String::from_utf8_lossy(&dev.stdout);
    assert!(valid_json(&dev_s), "invalid dev json: {dev_s}");
    assert!(dev_s.contains("\"result\":42"));
    let _ = fs::remove_dir_all(&tmp);

    // 4. `slime lsp` framed stdio handshake (`initialize` -> `shutdown` -> `exit`).
    let mut child = Command::new(slime_bin())
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn slime lsp");
    let init_msg = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#;
    let shut_msg = r#"{"jsonrpc":"2.0","id":2,"method":"shutdown","params":null}"#;
    let exit_msg = r#"{"jsonrpc":"2.0","method":"exit","params":null}"#;
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        for m in [init_msg, shut_msg, exit_msg] {
            write!(stdin, "Content-Length: {}\r\n\r\n{m}", m.len()).expect("write lsp msg");
        }
        stdin.flush().expect("flush lsp stdin");
    }
    let mut resp = Vec::new();
    child.stdout.as_mut().expect("stdout").read_to_end(&mut resp).expect("read lsp stdout");
    let status = child.wait().expect("wait lsp");
    assert!(status.success(), "slime lsp exited non-zero: {status:?}");
    let resp_s = String::from_utf8_lossy(&resp);
    assert!(resp_s.contains("\"capabilities\""), "missing initialize capabilities: {resp_s}");
}

#[test]
fn cli_real_examples_apps_test_and_native_float_regressions() {
    let root = repo_root();

    // 1. Real `slime test` on examples/01_hello_math.slime, examples/03_audio_synth.slime,
    //    apps/slime_synth/main.slime, and apps/slime_physics_widget/lib.slime (with `?` & Result!).
    for rel in [
        "examples/01_hello_math.slime",
        "examples/03_audio_synth.slime",
        "apps/slime_synth/main.slime",
        "apps/slime_physics_widget/lib.slime",
    ] {
        let p = root.join(rel);
        let out = run_slime(&["test", p.to_str().expect("utf8"), "--json"], None);
        assert!(
            out.status.success(),
            "slime test failed on {rel}: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let s = String::from_utf8_lossy(&out.stdout);
        assert!(valid_json(&s), "invalid test json on {rel}: {s}");
        assert!(s.contains("\"failed\":0"), "unexpected failure in {rel}: {s}");
    }

    // 2. Native float arg formatting (`f32:1.0` must not emit `1f`) and `NaN` JSON escaping.
    let tmp = unique_tmp("float_reg");
    let ffile = tmp.join("floats.slime");
    fs::write(
        &ffile,
        "pub fn double_f32(x: f32) -> f32 { x * 2.0 }\n\
         pub fn nanf() -> f64 { 0.0f64 / 0.0f64 }\n",
    )
    .expect("write floats.slime");
    let fs_path = ffile.to_str().expect("utf8");

    let out_f = run_slime(
        &["run", fs_path, "--fn", "double_f32", "--arg", "f32:1.0", "--backend", "native", "--json"],
        None,
    );
    assert!(out_f.status.success(), "f32:1.0 native failed: {}", String::from_utf8_lossy(&out_f.stderr));
    let sf = String::from_utf8_lossy(&out_f.stdout);
    assert!(valid_json(&sf), "invalid f32 json: {sf}");
    assert!(sf.contains("\"result\":2"), "got {sf}");

    let out_nan = run_slime(
        &["run", fs_path, "--fn", "nanf", "--backend", "native", "--json"],
        None,
    );
    assert!(out_nan.status.success(), "nanf native failed: {}", String::from_utf8_lossy(&out_nan.stderr));
    let sn = String::from_utf8_lossy(&out_nan.stdout);
    assert!(valid_json(&sn), "nanf JSON must be valid RFC 8259: {sn}");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn cli_replay_branch_compare_keep_and_asteroids_3_of_3() {
    let root = repo_root();

    // 1. `slime test apps/slime_asteroids/main.slime` now passes ALL 3/3 tests (incl. Gpu.Null)!
    let ast = root.join("apps/slime_asteroids/main.slime");
    let ast_out = run_slime(&["test", ast.to_str().expect("utf8"), "--json"], None);
    assert!(
        ast_out.status.success(),
        "asteroids slime test failed: {} {}",
        String::from_utf8_lossy(&ast_out.stdout),
        String::from_utf8_lossy(&ast_out.stderr)
    );
    let ast_s = String::from_utf8_lossy(&ast_out.stdout);
    assert!(ast_s.contains("\"passed\":3") && ast_s.contains("\"failed\":0"), "got {ast_s}");

    // 2. Full `replay -> branch --after 12 -> compare -> keep -> slime test` loop on `04_landing_flight.slime`.
    let tmp = unique_tmp("replay_loop");
    let orig = root.join("examples/04_landing_flight.slime");
    let orig_src = fs::read_to_string(&orig).expect("read 04_landing_flight.slime");
    // Candidate switches default params to floor_params (brake_mult=3, speed_floor=Some(4)).
    let edited = tmp.join("flight_floor.slime");
    let edited_src = orig_src.replace(
        "pub fn original_params() -> FlightParams {\n    FlightParams { gravity: 1, brake_mult: 1, speed_floor: None }\n}",
        "pub fn original_params() -> FlightParams {\n    FlightParams { gravity: 1, brake_mult: 3, speed_floor: Some(4) }\n}",
    );
    assert_ne!(orig_src, edited_src);
    fs::write(&edited, edited_src).expect("write edited flight");

    // Create 40-tick JSON tape where braking turns on at input[12].
    let mut events = String::from("[");
    for t in 0..40 {
        if t > 0 {
            events.push(',');
        }
        events.push_str(if t >= 12 { "{\"braking\":true}" } else { "{\"braking\":false}" });
    }
    events.push(']');
    let tape = tmp.join("flight.tape.json");
    fs::write(&tape, events).expect("write tape");

    let orig_s = orig.to_str().expect("utf8");
    let edited_s = edited.to_str().expect("utf8");
    let tape_s = tape.to_str().expect("utf8");

    // `slime replay --tick 12` -> state[12] = (h=114, v=16), `--tick 20` -> (h=0, v=16).
    let r12 = run_slime(&["replay", orig_s, "--tape", tape_s, "--tick", "12", "--json"], None);
    assert!(r12.status.success(), "replay failed: {}", String::from_utf8_lossy(&r12.stderr));
    let r12_s = String::from_utf8_lossy(&r12.stdout);
    assert!(valid_json(&r12_s) && r12_s.contains("\"height\":114") && r12_s.contains("\"speed\":16"), "got {r12_s}");

    // `slime branch --after 12 --observe speed` -> exact tick 13 divergence: 16 vs 14!
    let br = run_slime(
        &[
            "branch", orig_s,
            "--tape", tape_s,
            "--after", "12",
            "--candidate", edited_s,
            "--observe", "speed",
            "--json",
        ],
        None,
    );
    assert!(br.status.success(), "branch failed: {}", String::from_utf8_lossy(&br.stderr));
    let br_s = String::from_utf8_lossy(&br.stdout);
    assert!(valid_json(&br_s), "invalid branch json: {br_s}");
    assert!(
        br_s.contains("\"tick\":13")
            && br_s.contains("\"transition_tick\":12")
            && br_s.contains("\"left\":16")
            && br_s.contains("\"right\":14")
            && br_s.contains("\"right_writes\":["),
        "unexpected branch output: {br_s}"
    );

    // `slime compare` side-by-side outcome diff.
    let cmp = run_slime(
        &["compare", orig_s, edited_s, "--tape", tape_s, "--after", "12", "--observe", "speed", "--json"],
        None,
    );
    assert!(cmp.status.success(), "compare failed: {}", String::from_utf8_lossy(&cmp.stderr));
    let cmp_s = String::from_utf8_lossy(&cmp.stdout);
    assert!(valid_json(&cmp_s) && cmp_s.contains("\"command\":\"compare\"") && cmp_s.contains("\"tick\":13"), "got {cmp_s}");

    // `slime keep` -> emits standalone .slime regression test that passes `slime check` and `slime test`!
    let kept = tmp.join("kept_regression.slime");
    let kept_s = kept.to_str().expect("utf8");
    let kp = run_slime(
        &[
            "keep", orig_s,
            "--tape", tape_s,
            "--candidate", edited_s,
            "--after", "12",
            "--observe", "speed",
            "--out", kept_s,
        ],
        None,
    );
    assert!(kp.status.success(), "keep failed: {}", String::from_utf8_lossy(&kp.stderr));
    assert!(kept.exists());

    let chk = run_slime(&["check", kept_s], None);
    assert!(chk.status.success(), "kept check failed: {}", String::from_utf8_lossy(&chk.stderr));
    let tst = run_slime(&["test", kept_s, "--json"], None);
    assert!(
        tst.status.success(),
        "kept test failed: {} {}",
        String::from_utf8_lossy(&tst.stdout),
        String::from_utf8_lossy(&tst.stderr)
    );
    assert!(String::from_utf8_lossy(&tst.stdout).contains("\"failed\":0"));

    // Empty tape must return a clean error (never panic).
    let empty_tape = tmp.join("empty.tape.json");
    fs::write(&empty_tape, "[]").expect("write empty tape");
    let kp_empty = run_slime(
        &[
            "keep", orig_s,
            "--tape", empty_tape.to_str().expect("utf8"),
            "--candidate", edited_s,
            "--after", "0",
            "--out", kept_s,
        ],
        None,
    );
    assert!(!kp_empty.status.success());
    assert!(!String::from_utf8_lossy(&kp_empty.stderr).contains("panicked"));

    let _ = fs::remove_dir_all(&tmp);
}



#[test]
fn vendor_installs_only_declared_source_and_rejects_changed_releases() {
    let ws = unique_tmp("vendor");
    let source = ws.join("library");
    let client = ws.join("consumer");
    fs::create_dir_all(&source).expect("source");
    fs::create_dir_all(&client).expect("client");
    fs::write(
        source.join("slime.toml"),
        "[package]\nname = \"math\"\nversion = \"1.0.0\"\n",
    ).expect("manifest");
    fs::write(source.join("lib.slime"), "pub fn answer() -> i32 { 42 }\n").expect("library");
    fs::write(source.join("install.sh"), "exit 1\n").expect("unrelated file");
    fs::write(
        client.join("slime.toml"),
        "[package]\nname = \"client\"\n[dependencies]\nmath = { vendor = \"1.0.0\" }\n",
    ).expect("consumer");
    fs::write(
        client.join("main.slime"),
        "use math.answer\npub fn main() -> i32 { answer() }\n",
    ).expect("main");
    let install = || run_slime(&["vendor", "library", "--into", "consumer"], Some(&ws));
    let check = || run_slime(&["check", "consumer", "--offline"], Some(&ws));
    assert!(!check().status.success());
    for _ in 0..2 {
        let out = install();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    let cached = client.join(".slime/vendor/math/1.0.0");
    assert!(!cached.join("install.sh").exists());
    let out = check();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    fs::write(source.join("lib.slime"), "pub fn answer() -> i32 { 11 }\n").expect("edit");
    assert!(!install().status.success());
    assert_eq!(fs::read_to_string(cached.join("lib.slime")).expect("cached"),
        "pub fn answer() -> i32 { 42 }\n");
}

#[test]
fn binary_budgets_apply_to_build_size_diff_and_ledger() {
    let tmp = unique_tmp("byte_limits");
    let source = repo_root().join("crates/slime-cli/tests/fixtures/records.slime");
    let build = run_slime(&[
        "build", source.to_str().expect("source"), "--lib", "--target", "c",
        "--release", "--out", tmp.to_str().expect("out"), "--budget-bytes", "1", "--json",
    ], None);
    let body = String::from_utf8_lossy(&build.stdout);
    assert_eq!(build.status.code(), Some(1), "{body}");
    assert!(valid_json(&body) && body.contains("\"ok\":false"), "{body}");
    assert!(body.contains("\"budget_passed\":false"), "{body}");
    assert!(body.contains("\"metric\":\"binary_bytes\""), "{body}");

    let object = tmp.join("librecords.o");
    let bytes = fs::metadata(&object).expect("C object").len();
    let path = object.to_str().expect("path");
    for mode in [vec![], vec!["--ledger"], vec!["--diff", path]] {
        for (limit, pass) in [(bytes - 1, false), (bytes, true)] {
            let limit = limit.to_string();
            let mut args = vec!["size", path, "--budget-bytes", &limit, "--budget-kib", "1024", "--json"];
            args.extend(&mode);
            let out = run_slime(&args, None);
            let json = String::from_utf8_lossy(&out.stdout);
            assert_eq!(out.status.code(), Some(i32::from(!pass)), "{json}");
            assert!(valid_json(&json), "{json}");
            assert!(json.contains(&format!("\"budget_passed\":{pass}")), "{json}");
            assert!(json.contains(&format!("\"actual_bytes\":{bytes},\"limit_bytes\":{limit},\"passed\":{pass}")), "{json}");
        }
    }
    fs::remove_dir_all(tmp).expect("cleanup");
}

#[test]
fn c_slice_headers_and_narrow_storage_match_the_linked_library() {
    let tmp = unique_tmp("c_views");
    let source = repo_root().join("crates/slime-cli/tests/fixtures/views.slime");
    let build = run_slime(&[
        "build", source.to_str().expect("source"), "--lib", "--target", "c",
        "--release", "--out", tmp.to_str().expect("out"),
    ], None);
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    fs::write(tmp.join("host.c"), r##"#include "views.h"
#include <assert.h>
#if defined(_WIN32)
/* Windows native exports use LLVM's raw register-pair ABI for 16-byte
 * slice/string values and two-register returns, not the MSVC by-reference
 * aggregate ABI. Exercise the linked symbols with that raw ABI while the
 * included header still verifies every C layout and static assertion above. */
typedef void (*raw_fn)(void);
extern void raw_total(void) __asm__("total");
extern void raw_fill(void) __asm__("fill");
extern void raw_sum(void) __asm__("sum");
extern void raw_swap(void) __asm__("swap");
extern void raw_classify(void) __asm__("classify");
extern void raw_is_greeting(void) __asm__("is_greeting");
extern void raw_byte_at(void) __asm__("byte_at");
extern void raw_greeting(void) __asm__("greeting");
extern void raw_empty(void) __asm__("empty");
static uint64_t raw_call3(raw_fn fn, uint64_t a, uint64_t b, uint64_t c) {
    uint64_t ret;
    __asm__ volatile(
        "movq %[fn], %%rax\n\t"
        "movq %[a], %%rcx\n\t"
        "movq %[b], %%rdx\n\t"
        "movq %[c], %%r8\n\t"
        "pushq %%rbx\n\t"
        "movq %%rsp, %%rbx\n\t"
        "andq $-16, %%rsp\n\t"
        "subq $32, %%rsp\n\t"
        "call *%%rax\n\t"
        "movq %%rbx, %%rsp\n\t"
        "popq %%rbx\n\t"
        : "=&a"(ret)
        : [fn]"r"(fn), [a]"r"(a), [b]"r"(b), [c]"r"(c)
        : "rcx", "rdx", "r8", "r9", "r10", "r11",
          "xmm0", "xmm1", "xmm2", "xmm3", "xmm4", "xmm5", "memory", "cc"
    );
    return ret;
}
static uint64_t raw_call2(raw_fn fn, uint64_t a, uint64_t b) {
    return raw_call3(fn, a, b, 0);
}
static SlimeStr raw_ret2(raw_fn fn) {
    uint64_t lo, hi;
    __asm__ volatile(
        "movq %[fn], %%rax\n\t"
        "pushq %%rbx\n\t"
        "movq %%rsp, %%rbx\n\t"
        "andq $-16, %%rsp\n\t"
        "subq $32, %%rsp\n\t"
        "call *%%rax\n\t"
        "movq %%rbx, %%rsp\n\t"
        "popq %%rbx\n\t"
        : "=&a"(lo), "=&d"(hi)
        : [fn]"r"(fn)
        : "rcx", "r8", "r9", "r10", "r11",
          "xmm0", "xmm1", "xmm2", "xmm3", "xmm4", "xmm5", "memory", "cc"
    );
    SlimeStr out;
    out.ptr = (const char *)(uintptr_t)lo;
    out.len = (size_t)hi;
    return out;
}
static uint64_t raw_slice2(raw_fn fn, const void *ptr, size_t len) {
    return raw_call2(fn, (uint64_t)(uintptr_t)ptr, (uint64_t)len);
}
int main(void) {
    Px pixels[2] = {{1,2,3},{1,2,3}};
    uint32_t counter = 5;
    edit(&pixels[0], &counter);
    assert(counter == 8 && pixels[0].n == 8);
    pixels[0].n = 3;
    assert(local_view() == 10);
    assert(split_bytes() == 23);
    SlimeStr hello = raw_ret2(raw_greeting);
    assert(hello.len == 6 && (unsigned char)hello.ptr[2] == 0xa9);
    assert(raw_slice2(raw_is_greeting, hello.ptr, hello.len) == 1);
    assert(raw_slice2(raw_classify, hello.ptr, hello.len) == 1);
    SlimeStr empty = raw_ret2(raw_empty);
    assert(empty.len == 0 && raw_slice2(raw_classify, empty.ptr, empty.len) == 2);
    SlimeStr foreign = {"h\xc3\xa9llo",6};
    assert(raw_slice2(raw_classify, foreign.ptr, foreign.len) == 1);
    assert(raw_call3(raw_byte_at, (uint64_t)(uintptr_t)foreign.ptr, foreign.len, 1) == 0xc3);
    const char *other = "hallo!";
    assert(raw_slice2(raw_classify, other, 6) == 3);
    assert(raw_call2(raw_total, (uint64_t)(uintptr_t)pixels, 2) == 642);
    uint32_t words[4] = {0};
    raw_call3(raw_fill, (uint64_t)(uintptr_t)words, 4, 7);
    for (int i = 0; i < 4; ++i) assert(words[i] == 7);
    uint8_t bytes[] = {99,1,2,3,255};
    assert(raw_call2(raw_sum, (uint64_t)(uintptr_t)(bytes+1), 4) == 261);
    int16_t values[] = {55,-512,256,33};
    raw_call2(raw_swap, (uint64_t)(uintptr_t)(values+1), 2);
    assert(values[0]==55 && values[1]==256 && values[2]==-512 && values[3]==33);
    return 0;
}
#else
int main(void) {
    Px pixels[2] = {{1,2,3},{1,2,3}};
    uint32_t counter = 5;
    edit(&pixels[0], &counter);
    assert(counter == 8 && pixels[0].n == 8);
    pixels[0].n = 3;
    assert(local_view() == 10);
    assert(split_bytes() == 23);
    SlimeStr hello = greeting();
    assert(hello.len == 6 && (unsigned char)hello.ptr[2] == 0xa9);
    assert(is_greeting(hello) && classify(hello) == 1);
    assert(empty().len == 0 && classify(empty()) == 2);
    SlimeStr foreign = {"h\xc3\xa9llo",6};
    assert(classify(foreign) == 1 && byte_at(foreign,1) == 0xc3);
    assert(classify((SlimeStr){"hallo!",6}) == 3);
    assert(total((SlimeSlice_Px){pixels,2}) == 642);
    uint32_t words[4] = {0};
    fill((SlimeMutSlice_U32){words,4},7);
    for (int i = 0; i < 4; ++i) assert(words[i] == 7);
    _Alignas(4) uint8_t bytes[] = {99,1,2,3,255};
    assert(sum((SlimeSlice_U8){bytes+1,4}) == 261);
    int16_t values[] = {55,-512,256,33};
    swap((SlimeMutSlice_I16){values+1,2});
    assert(values[0]==55 && values[1]==256 && values[2]==-512 && values[3]==33);
    return 0;
}
#endif
"##).expect("write host");
    let probe = executable(&tmp, "probe");
    let link = Command::new("clang").current_dir(&tmp)
        .args(["-std=c11","-Wall","-Werror","host.c","libviews.a","-o"])
        .arg(&probe)
        .output().expect("compile C consumer");
    assert!(link.status.success(), "{}", String::from_utf8_lossy(&link.stderr));
    assert!(Command::new(&probe).status().expect("run C consumer").success());
    fs::remove_dir_all(tmp).expect("cleanup");
}

#[test]
fn build_help_and_test_failures_are_actionable() {
    let usage = run_slime(&["build", "--help"], None);
    assert!(usage.status.success());
    let text = String::from_utf8_lossy(&usage.stdout);
    assert!(text.starts_with("slime build") && text.contains("--target"));
    let dir = unique_tmp("assert_message");
    fs::write(dir.join("fail.slime"), "test \"failure\" {\n    assert false, \"wrong position\"\n}\n").expect("fixture");
    for flags in [vec!["test", "fail.slime"], vec!["test", "fail.slime", "--json"]] {
        let run = run_slime(&flags, Some(&dir));
        assert!(!run.status.success());
        let text = String::from_utf8_lossy(&run.stdout);
        assert!(text.contains("fail.slime:2:5") && text.contains("wrong position"), "{text}");
    }
}

#[test]
fn test_json_compile_errors_use_stdout_and_preserve_locations() {
    use slime_lsp::json::{parse_json, JsonValue};

    let dir = unique_tmp("test_compile_json");
    let source = "// café\npub fn invalid() -> i32 { false }\n";
    fs::write(dir.join("bad.slime"), source).expect("standalone source");
    let pkg = dir.join("pkg");
    fs::create_dir(&pkg).expect("package directory");
    fs::write(
        pkg.join("slime.toml"),
        "[package]\nname = \"pkg\"\n[lib]\npath = \"lib.slime\"\n",
    ).expect("package manifest");
    fs::write(pkg.join("lib.slime"), source).expect("package source");
    let offset = source.find("false").expect("bad expression") as f64;
    for (input, file) in [("bad.slime", "bad.slime"), ("pkg", "lib.slime")] {
        let result = run_slime(&["test", input, "--json"], Some(&dir));
        assert_eq!(result.status.code(), Some(1), "{input}: {result:?}");
        assert!(result.stderr.is_empty(), "{input}: {result:?}");
        let output = std::str::from_utf8(&result.stdout).expect("UTF-8 diagnostics");
        let diagnostics = parse_json(output).expect("JSON diagnostics on stdout");
        let [diagnostic] = diagnostics.as_array().expect("diagnostic array") else {
            panic!("{input}: {output}");
        };
        assert_eq!(
            diagnostic.get("code").and_then(JsonValue::as_str),
            Some("E0301")
        );
        let span = diagnostic.get("primary_span").expect("primary span");
        let path = span.get("file").and_then(JsonValue::as_str).expect("source filename");
        assert_eq!(
            Path::new(path).file_name().and_then(|name| name.to_str()),
            Some(file)
        );
        assert_eq!(span.get("start_line"), Some(&JsonValue::Number(2.0)));
        assert_eq!(span.get("start_byte"), Some(&JsonValue::Number(offset)));
        assert_eq!(span.get("end_byte"), Some(&JsonValue::Number(offset + 5.0)));
    }

    let human = run_slime(&["test", "bad.slime"], Some(&dir));
    assert_eq!(human.status.code(), Some(1));
    assert!(human.stdout.is_empty());
    assert!(String::from_utf8_lossy(&human.stderr).contains("bad.slime:2:"));

    let missing = run_slime(&["test", "missing.slime", "--json"], Some(&dir));
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("failed to read"));
}

#[test]
fn cost_queries_agree_with_the_open_editor_buffer() {
    use slime_lsp::{json::parse_json, JsonValue, LspServer};
    let tmp = unique_tmp("cost");
    let src = tmp.join("sample.slime");
    let path = src.to_str().expect("path");
    let mut uri = String::from("file://");
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~') {
            uri.push(char::from(byte));
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    let uri_json = JsonValue::String(uri).to_json_string();
    let program = r#"struct Row { flag: u8, value: u32 }
fn create() -> u32 {
    let mut a: Vec<u32> = Vec.new()
    a.push(42u32)
    a[0usize]
}
fn indirect() -> u32 { create() }
@export pub fn root() -> u32 { indirect() + create() }
"#;
    fs::write(&src,program).expect("source");
    let cli = |args:&[&str]| {
        let r = run_slime(args,None);
        assert!(r.status.success(),"{}",String::from_utf8_lossy(&r.stderr));
        parse_json(&String::from_utf8_lossy(&r.stdout)).expect("CLI JSON")
    };
    let layout=cli(&["inspect","layout",path,"--type","Row","--target","web","--json"]);
    assert_eq!(layout.get("cpu_size_bytes").and_then(JsonValue::as_u64),Some(8));
    assert_eq!(layout.get("total_padding_bytes").and_then(JsonValue::as_u64),Some(3));
    let effects=cli(&["query",path,"--explain-allocation","--fn","root","--json"]);
    let chains=effects.get("chains").and_then(JsonValue::as_array).expect("chains");
    assert!(!chains.is_empty());
    for chain in chains {
        let hops=chain.get("call_chain").and_then(JsonValue::as_array).expect("hops");
        assert_eq!(hops.len(),2);
        assert_eq!(hops[1].get("func_name").and_then(JsonValue::as_str),Some("create"));
    }
    let binary=tmp.join("empty.wasm");
    fs::write(&binary,b"\0asm\x01\0\0\0").expect("minimal module");
    let artifact=binary.to_str().expect("binary");
    let artifact_json=JsonValue::String(artifact.to_owned()).to_json_string();
    let size=cli(&["size",artifact,"--why","--source",path,"--json"]);
    fs::write(&src,"fn changed() {}").expect("disk differs");
    let mut server=LspServer::new();
    server.handle_raw(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
    let text=JsonValue::String(program.to_string()).to_json_string();
    server.handle_raw(&format!(r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":{uri_json},"version":1,"languageId":"slime","text":{text}}}}}}}"#));
    for (method,params,expected) in [
        ("inspectLayout",format!(r#"{{"uri":{uri_json},"typeName":"Row","target":"web"}}"#),layout),
        ("explainAllocation",format!(r#"{{"uri":{uri_json},"position":{{"line":7,"character":18}}}}"#),effects),
        ("explainSize",format!(r#"{{"binaryPath":{artifact_json},"sourceUri":{uri_json}}}"#),size),
    ]{
        let (out,_) = server.handle_raw(&format!(r#"{{"jsonrpc":"2.0","id":2,"method":"slime/{method}","params":{params}}}"#));
        assert_eq!(out[0].get("result"),Some(&expected),"{method}: {out:?}");
    }
}

#[test]
fn release_profiles_preserve_entrypoints_and_checks() {
    let tmp = unique_tmp("profile");
    fs::write(
        tmp.join("entry.slime"),
        r#"
        @export("twice")
        pub fn scale(x: i32) -> i32 { x * 2 }
        pub fn main() -> i32 { scale(21) }
    "#,
    )
    .expect("write exported application");
    for mode in ["size", "speed"] {
        let result = run_slime(
            &[
                "build",
                "entry.slime",
                "--release",
                "--opt",
                mode,
                "--out",
                mode,
            ],
            Some(&tmp),
        );
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let output = Command::new(executable(&tmp.join(mode), "entry")).output().expect("run native entry point");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "42");
        let web = run_slime(
            &[
                "build",
                "entry.slime",
                "--release",
                "--opt",
                mode,
                "--target",
                "web",
                "--simd128",
                "--lib",
                "--json",
                "--out",
                mode,
            ],
            Some(&tmp),
        );
        assert!(
            web.status.success(),
            "{}",
            String::from_utf8_lossy(&web.stderr)
        );
        let json = String::from_utf8_lossy(&web.stdout);
        assert!(json.contains(r#""simd128":true"#));
        assert!(json.contains(if mode == "speed" { "-O3" } else { "-Oz" }));
        let status = Command::new("node")
            .current_dir(tmp.join(mode))
            .args([
                "-e",
                r#"
            const bytes = require('fs').readFileSync('entry.wasm');
            const x = new WebAssembly.Instance(new WebAssembly.Module(bytes)).exports;
            require('assert').strictEqual(x.twice(21),42);
            require('assert').throws(()=>x.twice(2147483647),WebAssembly.RuntimeError);
        "#,
            ])
            .status()
            .expect("run checked SIMD export in Node");
        assert!(status.success());
    }
    for flags in [
        vec!["build", "entry.slime", "--simd128"],
        vec!["build", "entry.slime", "--opt", "speed"],
    ] {
        assert!(!run_slime(&flags, Some(&tmp)).status.success());
    }
}

#[test]
fn target_cpu_simd128_defaults_and_wasm_path_determinism() {
    let tmp = unique_tmp("target_cpu_repro");
    let dir_a = tmp.join("alpha/pkg");
    let dir_b = tmp.join("beta/nested/other_pkg");
    let tmp_a = tmp.join("tmp_a");
    let tmp_b = tmp.join("tmp_b");
    fs::create_dir_all(&dir_a).expect("mkdir a");
    fs::create_dir_all(&dir_b).expect("mkdir b");
    fs::create_dir_all(&tmp_a).expect("mkdir tmp_a");
    fs::create_dir_all(&tmp_b).expect("mkdir tmp_b");
    let src = r#"
@export
pub fn tri_mix(x: f32) -> f32 {
    x.sin() + x.cos()
}
"#;
    fs::write(dir_a.join("mix.slime"), src).expect("write a");
    fs::write(dir_b.join("mix.slime"), src).expect("write b");

    let cpu = if cfg!(target_arch = "aarch64") && cfg!(target_os = "macos") {
        "apple-m1"
    } else if cfg!(target_arch = "x86_64") {
        "x86-64-v3"
    } else {
        "generic"
    };
    let native = run_slime(
        &["build", "mix.slime", "--lib", "--target", "c", "--target-cpu", cpu, "--release", "--json", "--out", "nat"],
        Some(&dir_a),
    );
    assert!(native.status.success(), "{}", String::from_utf8_lossy(&native.stderr));
    let njson = String::from_utf8_lossy(&native.stdout);
    assert!(njson.contains(&format!(r#""target_cpu":"{cpu}""#)), "{njson}");
    assert!(njson.contains(r#""resolved_cpu":"#), "{njson}");
    assert!(njson.contains(r#""target_features":["#), "{njson}");

    // Rejection paths: --target-cpu on web and --no-simd128 on native.
    assert!(!run_slime(&["build", "mix.slime", "--target", "web", "--target-cpu", cpu, "--lib"], Some(&dir_a)).status.success());
    assert!(!run_slime(&["build", "mix.slime", "--target", "c", "--no-simd128", "--lib"], Some(&dir_a)).status.success());

    // Web SIMD defaults: -Oz => false, --opt speed => true, --opt speed --no-simd128 => false.
    let w_oz = run_slime(&["build", "mix.slime", "--lib", "--target", "web", "--release", "--json", "--out", "oz"], Some(&dir_a));
    assert!(w_oz.status.success(), "{}", String::from_utf8_lossy(&w_oz.stderr));
    assert!(String::from_utf8_lossy(&w_oz.stdout).contains(r#""simd128":false"#));

    let w_sp_a = Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&dir_a)
        .env("TMPDIR", &tmp_a)
        .args(["build", "mix.slime", "--lib", "--target", "web", "--release", "--opt", "speed", "--json", "--out", "sp"])
        .output()
        .expect("build web speed a");
    assert!(w_sp_a.status.success(), "{}", String::from_utf8_lossy(&w_sp_a.stderr));
    assert!(String::from_utf8_lossy(&w_sp_a.stdout).contains(r#""simd128":true"#));

    let w_sp_b = Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&dir_b)
        .env("TMPDIR", &tmp_b)
        .args(["build", "mix.slime", "--lib", "--target", "web", "--release", "--opt", "speed", "--json", "--out", "sp"])
        .output()
        .expect("build web speed b");
    assert!(w_sp_b.status.success(), "{}", String::from_utf8_lossy(&w_sp_b.stderr));

    let w_ns = run_slime(&["build", "mix.slime", "--lib", "--target", "web", "--release", "--opt", "speed", "--no-simd128", "--json", "--out", "ns"], Some(&dir_a));
    assert!(w_ns.status.success(), "{}", String::from_utf8_lossy(&w_ns.stderr));
    assert!(String::from_utf8_lossy(&w_ns.stdout).contains(r#""simd128":false"#));

    let bytes_a = fs::read(dir_a.join("sp/mix.wasm")).expect("read wasm a");
    let bytes_b = fs::read(dir_b.join("sp/mix.wasm")).expect("read wasm b");
    assert_eq!(bytes_a, bytes_b, "WASM differed across distinct source/TMPDIR paths");
    let text = String::from_utf8_lossy(&bytes_a);
    assert!(!text.contains("target_cpu_repro") && !text.contains("tmp_a") && !text.contains("alpha/pkg"));
}

#[test]
fn vec_retain_mut_owned_fields_matches_across_all_5_backends() {
    let tmp = unique_tmp("retain_mut_5backend");
    let src = r#"
@copy
struct Item {
    val: i32,
}

struct Node {
    label: String,
    items: table<Item>,
    samples: columns<Item>,
    children: Vec<Node>,
}

fn make_node(name: str, item_val: i32, sample_val: i32, take kids: Vec<Node>) -> Node {
    let mut items = table.<Item>.new()
    let _ = items.insert(Item { val: item_val })
    let mut samples = columns.<Item>.new()
    samples.push(Item { val: sample_val })
    Node {
        label: String.from(name),
        items,
        samples,
        children: kids,
    }
}

fn summarize_mut(mut node: Node) -> i32 {
    let mut total = node.label.len().to_i32()
        .wrapping_add(node.items.len().to_i32())
        .wrapping_add(node.samples.len().to_i32())
    node.items.retain_mut(|mut it| {
        total = total.wrapping_add(it.val)
        true
    })
    node.samples.retain_mut(|mut it| {
        total = total.wrapping_add(it.val)
        true
    })
    node.children.retain_mut(|mut ch| {
        let mut s = ch.label.len().to_i32()
            .wrapping_add(ch.items.len().to_i32())
            .wrapping_add(ch.samples.len().to_i32())
        ch.items.retain_mut(|mut it| {
            s = s.wrapping_add(it.val)
            true
        })
        ch.samples.retain_mut(|mut it| {
            s = s.wrapping_add(it.val)
            true
        })
        let mut sub = 0
        ch.children.retain_mut(|mut grand| {
            sub = sub.wrapping_add(summarize_mut(mut grand))
            true
        })
        total = total.wrapping_add(s).wrapping_add(sub)
        true
    })
    total
}

@export("run_tree")
pub fn run_tree() -> i32 {
    let leaf_a = make_node("alpha", 2, 3, Vec.new())
    let leaf_b = make_node("beta", 4, 5, Vec.new())
    let mut mid_kids: Vec<Node> = Vec.new()
    mid_kids.push(leaf_a)
    let mid = make_node("mid", 10, 20, mid_kids)
    let mut root_kids: Vec<Node> = Vec.new()
    root_kids.push(mid)
    root_kids.push(leaf_b)
    let mut root = make_node("root", 0, 0, root_kids)
    summarize_mut(mut root)
}

test "vec retain_mut reads owned String/Vec/table/columns fields" {
    assert run_tree() == 68
}
"#;
    let file = tmp.join("tree_retain.slime");
    fs::write(&file, src).expect("write tree_retain.slime");

    // 1. VM, 2. Cranelift JIT, 3. Cranelift JIT with shadow/epoch verifier.
    for args in [
        vec!["test", "tree_retain.slime", "--backend", "vm"],
        vec!["test", "tree_retain.slime", "--backend", "jit"],
        vec!["test", "tree_retain.slime", "--backend", "jit", "--jit-verify"],
    ] {
        let out = run_slime(&args, Some(&tmp));
        assert!(
            out.status.success(),
            "{args:?} failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // 4. LLVM native (both `slime run --backend native` exact value and `--release` executable).
    let run_nat_val = run_slime(
        &["run", "tree_retain.slime", "--fn", "run_tree", "--backend", "native", "--json"],
        Some(&tmp),
    );
    assert!(
        run_nat_val.status.success(),
        "native run --json failed:\n{}",
        String::from_utf8_lossy(&run_nat_val.stderr),
    );
    let nat_json = String::from_utf8_lossy(&run_nat_val.stdout);
    assert!(nat_json.contains("\"result\":68"), "unexpected native result: {nat_json}");

    let nat_file = tmp.join("tree_retain_main.slime");
    fs::write(
        &nat_file,
        format!("{src}\npub fn main() -> i32 {{ if run_tree() == 68 {{ 0 }} else {{ 1 }} }}\n"),
    )
    .expect("write tree_retain_main.slime");
    let nat_out = run_slime(
        &["build", "tree_retain_main.slime", "--target", "native", "--release", "--out", "nat"],
        Some(&tmp),
    );
    assert!(
        nat_out.status.success(),
        "native build failed:\n{}",
        String::from_utf8_lossy(&nat_out.stderr),
    );
    let nat_bin = executable(&tmp.join("nat"), "tree_retain_main");
    let nat_run = Command::new(&nat_bin).output().expect("run native binary");
    assert!(
        nat_run.status.success(),
        "native run failed: status={:?} stdout={} stderr={}",
        nat_run.status.code(),
        String::from_utf8_lossy(&nat_run.stdout),
        String::from_utf8_lossy(&nat_run.stderr),
    );

    // 5. WASM32 executed via Node.js.
    let web_out = run_slime(
        &["build", "tree_retain.slime", "--target", "web", "--release", "--out", "web"],
        Some(&tmp),
    );
    assert!(
        web_out.status.success(),
        "web build failed:\n{}",
        String::from_utf8_lossy(&web_out.stderr),
    );
    let node_out = Command::new("node")
        .current_dir(tmp.join("web"))
        .args([
            "--input-type=module",
            "-e",
            "import fs from 'node:fs'; import assert from 'node:assert/strict'; const {instance} = await WebAssembly.instantiate(fs.readFileSync('tree_retain.wasm')); assert.equal(instance.exports.run_tree(), 68);",
        ])
        .output()
        .expect("run node wasm");
    assert!(
        node_out.status.success(),
        "wasm run failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&node_out.stdout),
        String::from_utf8_lossy(&node_out.stderr),
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn wasm_debug_preserves_source_map_and_release_strips_deterministically() {
    let tmp = unique_tmp("wasm_dbg_vs_rel");
    let dir_a = tmp.join("alpha");
    let dir_b = tmp.join("beta/nested");
    let tmp_a = tmp.join("tmp_a");
    let tmp_b = tmp.join("tmp_b");
    for d in [&dir_a, &dir_b, &tmp_a, &tmp_b] {
        fs::create_dir_all(d).expect("mkdir");
    }
    let src = r#"
@export
pub fn add_twice(x: i32, y: i32) -> i32 {
    let sum = x.wrapping_add(y)
    sum.wrapping_add(y)
}
"#;
    fs::write(dir_a.join("calc.slime"), src).expect("write calc a");
    fs::write(dir_b.join("calc.slime"), src).expect("write calc b");

    let dbg = run_slime(
        &["build", "calc.slime", "--lib", "--target", "web", "--debug", "--out", "dbg"],
        Some(&dir_a),
    );
    assert!(dbg.status.success(), "debug web build failed:\n{}", String::from_utf8_lossy(&dbg.stderr));
    let dbg_map = fs::read_to_string(dir_a.join("dbg/calc.wasm.map")).expect("read dbg wasm.map");
    assert!(dbg_map.contains("calc.slime"), "source map missing calc.slime:\n{dbg_map}");
    assert!(dbg_map.contains(r#""sourcesContent":["#) && dbg_map.contains("add_twice"), "{dbg_map}");
    assert!(!dbg_map.contains(r#""mappings":"""#), "empty source mappings:\n{dbg_map}");

    // Parse debug WASM custom sections: sourceMappingURL must be present, .debug_* must be stripped.
    let node_chk = Command::new("node")
        .env("DBG_WASM", dir_a.join("dbg/calc.wasm"))
        .env("DBG_MAP", dir_a.join("dbg/calc.wasm.map"))
        .args([
            "--input-type=module",
            "-e",
            r#"
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
const wasm = readFileSync(process.env.DBG_WASM);
const mod = new WebAssembly.Module(wasm);
assert.equal(WebAssembly.Module.customSections(mod, 'sourceMappingURL').length, 1);
assert.equal(WebAssembly.Module.customSections(mod, '.debug_line').length, 0);
assert.equal(WebAssembly.Module.customSections(mod, 'name').length, 0);
const map = JSON.parse(readFileSync(process.env.DBG_MAP, 'utf8'));
assert.equal(map.version, 3);
assert.ok(map.sources.length >= 1 && map.mappings.length > 0);
assert.equal(map.x_slime_sha256, createHash('sha256').update(wasm).digest('hex'));
"#,
        ])
        .output()
        .expect("run node wasm debug check");
    assert!(node_chk.status.success(), "{}", String::from_utf8_lossy(&node_chk.stderr));

    // Release builds must strip all custom sections (including debug/name) deterministically.
    let rel_a = Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&dir_a)
        .env("TMPDIR", &tmp_a)
        .args(["build", "calc.slime", "--lib", "--target", "web", "--release", "--out", "rel"])
        .output()
        .expect("release build a");
    let rel_b = Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&dir_b)
        .env("TMPDIR", &tmp_b)
        .args(["build", "calc.slime", "--lib", "--target", "web", "--release", "--out", "rel"])
        .output()
        .expect("release build b");
    assert!(rel_a.status.success(), "{}", String::from_utf8_lossy(&rel_a.stderr));
    assert!(rel_b.status.success(), "{}", String::from_utf8_lossy(&rel_b.stderr));
    assert!(!dir_a.join("rel/calc.wasm.map").exists());
    let wa = fs::read(dir_a.join("rel/calc.wasm")).expect("read rel wasm a");
    let wb = fs::read(dir_b.join("rel/calc.wasm")).expect("read rel wasm b");
    assert_eq!(wa, wb, "release WASM differed across paths");
    let parsed = slime_interop::parse_wasm_size(&wa).expect("parse release wasm");
    assert!(
        parsed.sections.iter().all(|s| s.id != 0),
        "release WASM must not contain custom sections: {:?}",
        parsed.sections.iter().map(|s| s.id).collect::<Vec<_>>()
    );
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn native_run_keeps_the_selected_private_entry_alongside_tests() {
    let tmp = unique_tmp("native_entry");
    fs::write(
        tmp.join("program.slime"),
        r#"
fn main() -> i32 {
    println("hello")
    41i32
}
fn add(n: i32) -> i32 { main() + n }
test "independent" { assert true }
"#,
    )
    .expect("write program");
    for (selection, expected) in [
        (&[][..], "hello\n41\n"),
        (&["--fn", "add", "--arg", "i32:1"][..], "hello\n42\n"),
    ] {
        let mut args = vec!["run", "program.slime", "--backend", "native", "--no-record"];
        args.extend_from_slice(selection);
        let out = run_slime(&args, Some(&tmp));
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
    }
}

#[test]
fn run_json_separates_stdout_and_result_across_all_backends() {
    let tmp = unique_tmp("print_json_parity");
    let src = tmp.join("prog.slime");
    fs::write(
        &src,
        "pub fn main() -> i32 {\n    println(\"hi\")\n    print(\"ans=\")\n    42\n}\n",
    )
    .expect("write prog.slime");
    let sp = src.to_str().expect("utf8 path");
    for backend in ["vm", "jit", "native"] {
        let out = run_slime(&["run", sp, "--backend", backend, "--json"], None);
        assert!(
            out.status.success(),
            "{backend} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let raw = String::from_utf8_lossy(&out.stdout);
        assert!(valid_json(&raw), "{backend} invalid json: {raw}");
        assert!(
            raw.contains("\"result\":42"),
            "{backend} expected result 42, got: {raw}"
        );
        assert!(
            raw.contains("\"stdout\":\"hi\\nans=\""),
            "{backend} expected separated stdout, got: {raw}"
        );
    }
    let _ = fs::remove_dir_all(&tmp);
}
