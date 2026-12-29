//! Wave 5B / v0.2 end-to-end acceptance tests (Tickets 03, 04, 06, 09, 10):
//!
//! 1. Dual-target `apps/slime_asteroids/main.slime`:
//!    - `--target web --release --emit-shaders --bundle-html --budget-bytes 1000000`
//!    - `--target native --window --release --budget-bytes 1000000`
//!    - Proves < 1,000,000 B decimal raw size for BOTH targets, ZERO dev/tape/scrub/HUD
//!      code in `--release` web HTML, distinct compiled state + distinct playfield pixel
//!      hashes on two distinct inputs in native AppKit, X11 (under `xvfb-run`), or Win32 and
//!      compiled `wasm32` via `slime_app_release.mjs`, cross-target numeric parity,
//!      byte ledger + size diff + strict decimal budget failure, AND a zero-host-edit
//!      Slime rule change producing predictable delta on BOTH targets!
//!
//! 2. Multi-package `packages/order_policy` + `apps/slime_importer`:
//!    - `slime check`, `slime test`, `--locked --offline` (+ corrupt-hash rejection!)
//!    - `slime build --lib --target web --release --emit-iface` (Node `web_client.mjs`)
//!    - `slime build --lib --target c --release` (C11 `c_client.c` + C++17 `cpp_client.cpp`)
//!    - `slime build apps/slime_importer --target native --release` (Slime CLI binary)
//!    - Asserts 100% agreement across ALL 4 clients on IDs 70, 71 (-25 cents), 72, 73!

use std::fs;
use std::io::Write;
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
    let dir = std::env::temp_dir().join(format!("slime_v02_{label}_{}_{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("mkdir dst");
    for entry in fs::read_dir(src).expect("readdir src") {
        let entry = entry.expect("entry");
        let ty = entry.file_type().expect("file_type");
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if entry.file_name() == "slime.lock" || entry.file_name() == "target" {
            continue;
        }
        if ty.is_dir() {
            copy_dir_recursive(&from, &to);
        } else {
            fs::copy(&from, &to).expect("copy file");
        }
    }
}

fn parse_json_py(raw: &str, expr: &str) -> String {
    let mut child = Command::new("python3")
        .args(["-c", &format!("import json,sys; d=json.loads(sys.stdin.read()); print({expr})")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn python3");
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(raw.as_bytes()).expect("write json");
    }
    let out = child.wait_with_output().expect("python3 output");
    assert!(
        out.status.success(),
        "python3 JSON parse failed: {}\nraw:\n{raw}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn run_web_asteroids_node(wasm: &Path, desc: &Path, input_bits: u32, frames: u32) -> String {
    let release_mjs = repo_root().join("runtime/slime-rt-web/slime_app_release.mjs");
    let script = format!(
        "import fs from 'node:fs';\n\
         import {{ pathToFileURL }} from 'node:url';\n\
         const {{ createSlimeReleaseApp }} = await import(pathToFileURL({:?}).href);\n\
         const wasm = fs.readFileSync({:?});\n\
         const desc = JSON.parse(fs.readFileSync({:?}, 'utf8'));\n\
         function makeCanvas(w, h) {{\n\
           const px = new Uint8Array(w * h * 3);\n\
           let col = [0,0,0], pts = [];\n\
           const pc = (s) => {{ if (s.startsWith('#')) return [parseInt(s.slice(1,3),16),parseInt(s.slice(3,5),16),parseInt(s.slice(5,7),16)]; const m = s.match(/rgba?\\((\\d+),\\s*(\\d+),\\s*(\\d+)/); return m ? [+m[1],+m[2],+m[3]] : [255,255,255]; }};\n\
           const plot = (x,y) => {{ const ix=Math.round(x),iy=Math.round(y); if(ix<0||iy<0||ix>=w||iy>=h) return; const i=(iy*w+ix)*3; px[i]=col[0]; px[i+1]=col[1]; px[i+2]=col[2]; }};\n\
           const ctx = {{\n\
             set fillStyle(v) {{ col = pc(v); }}, set strokeStyle(v) {{ col = pc(v); }}, lineWidth: 1,\n\
             fillRect(x,y,rw,rh) {{ for(let py=Math.max(0,y|0);py<Math.min(h,(y+rh)|0);py++) for(let px2=Math.max(0,x|0);px2<Math.min(w,(x+rw)|0);px2++) plot(px2,py); }},\n\
             beginPath() {{ pts = []; }}, moveTo(x,y) {{ pts.push([x,y]); }}, lineTo(x,y) {{ pts.push([x,y]); }}, closePath() {{}}, arc(x,y,r) {{ pts.push([x,y,r]); }},\n\
             fill() {{ for(const p of pts) for(let dy=-2;dy<=2;dy++) for(let dx=-2;dx<=2;dx++) plot(p[0]+dx,p[1]+dy); }},\n\
             stroke() {{ for(const p of pts) {{ const r=p[2]??4; for(let a=0;a<16;a++) plot(p[0]+Math.cos(a*Math.PI/8)*r,p[1]+Math.sin(a*Math.PI/8)*r); }} }},\n\
           }};\n\
           return {{ width:w, height:h, getContext: (k) => k==='2d' ? ctx : null, hash() {{ let h=2166136261; for(let i=0;i<px.length;i++){{ h^=px[i]; h=Math.imul(h,16777619)>>>0; }} return h; }} }};\n\
         }}\n\
         const canvas = makeCanvas(640, 360);\n\
         const app = await createSlimeReleaseApp({{ wasm, descriptor: desc, canvas }});\n\
         for (let i = 0; i < {frames}; i++) app.step({input_bits}, 1/60);\n\
         const rc = app.render();\n\
         const obs = app.observe();\n\
         const hash = canvas.hash();\n\
         app.dispose();\n\
         console.log(JSON.stringify({{ backend: app.activeBackend, render_count: rc, hash, ship_x: obs.slime_app_ship_x, ship_y: obs.slime_app_ship_y, ship_angle: obs.slime_app_ship_angle, score: obs.slime_app_score }}));\n",
        release_mjs.display().to_string(),
        wasm.display().to_string(),
        desc.display().to_string()
    );
    let out = Command::new("node")
        .args(["--input-type=module", "-e", &script])
        .output()
        .expect("node web asteroids");
    assert!(
        out.status.success(),
        "node web asteroids failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn run_native_window(bin: &Path, input_bits: u32, frames: u32) -> String {
    let mut host = if cfg!(target_os = "linux") {
        let mut xvfb = Command::new("xvfb-run");
        xvfb.arg("-a").arg(bin);
        xvfb
    } else {
        Command::new(bin)
    };
    let out = host.args([
            "--input-bits",
            &input_bits.to_string(),
            "--frames",
            &frames.to_string(),
            "--json-report",
        ])
        .output()
        .expect("run native window asteroids");
    assert!(
        out.status.success(),
        "native window failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let backend = parse_json_py(&report, "d['backend']");
    if cfg!(target_os = "macos") {
        assert_eq!(backend, "sdl-cocoa");
    } else if cfg!(target_os = "windows") {
        assert_eq!(backend, "sdl-win32");
    } else {
        assert!(backend == "sdl-x11" || backend == "sdl-wayland", "unexpected backend: {backend}");
    }
    assert_eq!(parse_json_py(&report, "d['presented']"), frames.to_string());
    assert_eq!(parse_json_py(&report, "d['frames']"), frames.to_string());
    report
}

#[cfg(target_os = "macos")]
#[test]
fn macos_menu_and_accesskit_roundtrip() {
    let tmp = unique_tmp("macos_stage_f");
    let app = tmp.join("menu_a11y_probe");
    let mut cmd = Command::new("clang");
    cmd.current_dir(repo_root()).args([
        "-Wall", "-Wextra", "-Werror", "-fobjc-arc",
        "-Iruntime/slime-rt-desktop",
        "runtime/slime-rt-desktop/slime_a11y_v1.c",
        "runtime/slime-rt-desktop/slime_menu_macos.m",
        "runtime/slime-rt-desktop/test_slime_menu_macos.m",
        "-framework", "AppKit", "-framework", "Foundation", "-framework", "CoreGraphics",
        "-lm", "-pthread",
    ]);
    if let Some(home) = std::env::var_os("HOME") {
        let ak = std::path::PathBuf::from(home).join(".cache/slime-desktop/accesskit-c-0.24.0");
        if ak.join("include/accesskit.h").is_file()
            && ak.join("lib/macos/arm64/static/libaccesskit.a").is_file()
        {
            cmd.arg("-DSLIME_HAS_ACCESSKIT")
                .arg(format!("-I{}", ak.join("include").display()))
                .arg(ak.join("lib/macos/arm64/static/libaccesskit.a"));
        }
    }
    let build = cmd.arg("-o").arg(&app).output().expect("build Stage F macOS probe");
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let run = Command::new(&app).output().expect("run Stage F macOS probe");
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let _ = fs::remove_dir_all(tmp);
}

#[test]
fn v02_asteroids_dual_target_release_and_rule_change() {
    let tmp = unique_tmp("asteroids_dual");
    let src_path = repo_root().join("apps/slime_asteroids/main.slime");
    let web_dir = tmp.join("web");
    let nat_dir = tmp.join("native");

    // 1. Build Web --release --emit-shaders --bundle-html (< 1,000,000 B decimal!).
    let bw = Command::new(slime_bin())
        .args([
            "build", src_path.to_str().expect("utf8"),
            "--target", "web", "--release", "--emit-shaders", "--bundle-html",
            "--budget-bytes", "1000000",
            "--out", web_dir.to_str().expect("utf8"),
        ])
        .output()
        .expect("build web asteroids");
    assert!(
        bw.status.success(),
        "web release build failed:\n{}\n{}",
        String::from_utf8_lossy(&bw.stdout),
        String::from_utf8_lossy(&bw.stderr)
    );
    let html_path = web_dir.join("main.html");
    let html_bytes = fs::metadata(&html_path).expect("html meta").len();
    assert!(html_bytes < 1_000_000, "release HTML exceeds 1 MB decimal: {html_bytes} B");
    let html = fs::read_to_string(&html_path).expect("read html");
    for forbidden in ["createTapeRecorder", "FrameTelemetry", "btn-play", "btn-step", "btn-reset", "id=\"scrub\"", "slime-hud", "slime-dock"] {
        assert!(!html.contains(forbidden), "--release HTML leaked dev artifact: {forbidden}");
    }

    // 2. Build native AppKit or X11 --window --release (< 1,000,000 B decimal!).
    let bn = Command::new(slime_bin())
        .args([
            "build", src_path.to_str().expect("utf8"),
            "--target", "native", "--window", "--release",
            "--budget-bytes", "1000000",
            "--out", nat_dir.to_str().expect("utf8"),
        ])
        .output()
        .expect("build native window asteroids");
    assert!(
        bn.status.success(),
        "native window build failed:\n{}\n{}",
        String::from_utf8_lossy(&bn.stdout),
        String::from_utf8_lossy(&bn.stderr)
    );
    let nat_bin = executable(&nat_dir, "main");
    let nat_bytes = fs::metadata(&nat_bin).expect("nat meta").len();
    assert!(nat_bytes < 1_000_000, "native window binary exceeds 1 MB decimal: {nat_bytes} B");

    // 3. Execute BOTH targets on two distinct input sequences (bits=13 vs bits=0, 20 frames).
    let wasm_path = web_dir.join("main.wasm");
    let desc_path = web_dir.join("main.descriptor.json");

    let nat_a = run_native_window(&nat_bin, 13, 20);
    let nat_b = run_native_window(&nat_bin, 0, 20);
    let web_a = run_web_asteroids_node(&wasm_path, &desc_path, 13, 20);
    let web_b = run_web_asteroids_node(&wasm_path, &desc_path, 0, 20);

    // Distinct compiled state + distinct playfield pixel hashes in BOTH targets!
    let nx_a: f64 = parse_json_py(&nat_a, "d['ship_x']").parse().expect("f64");
    let nx_b: f64 = parse_json_py(&nat_b, "d['ship_x']").parse().expect("f64");
    let wx_a: f64 = parse_json_py(&web_a, "d['ship_x']").parse().expect("f64");
    let wx_b: f64 = parse_json_py(&web_b, "d['ship_x']").parse().expect("f64");
    assert!((nx_a - nx_b).abs() > 1.0, "native inputs must move ship: {nx_a} vs {nx_b}");
    assert!((wx_a - wx_b).abs() > 1.0, "web inputs must move ship: {wx_a} vs {wx_b}");
    // AppKit and X11 must draw the same playfield for each input.
    // Compare the shared raster buffer before host display scaling.
    assert_eq!(parse_json_py(&nat_a, "d['fb_hash']"), "0xe2fa7f66abd8e9de");
    assert_eq!(parse_json_py(&nat_b, "d['fb_hash']"), "0xece8239ae52deaad");
    assert_ne!(parse_json_py(&web_a, "d['hash']"), parse_json_py(&web_b, "d['hash']"));
    assert_eq!(parse_json_py(&web_a, "d['backend']"), "canvas2d");

    // Cross-target numeric parity within declared tolerance!
    assert!(
        (nx_a - wx_a).abs() < 1e-3,
        "native vs web ship_x diverged: native={nx_a} web={wx_a}"
    );
    let na_a: f64 = parse_json_py(&nat_a, "d['ship_angle']").parse().expect("f64");
    let wa_a: f64 = parse_json_py(&web_a, "d['ship_angle']").parse().expect("f64");
    assert!(
        (na_a - wa_a).abs() < 1e-3,
        "native vs web ship_angle diverged: native={na_a} web={wa_a}"
    );

    // 4. ByteLedger, strict decimal budget rejection, and size diff.
    let ledger = Command::new(slime_bin())
        .args(["size", wasm_path.to_str().expect("utf8"), "--ledger", "--json"])
        .output()
        .expect("slime size --ledger");
    assert!(ledger.status.success());
    let ledger_s = String::from_utf8_lossy(&ledger.stdout);
    assert_eq!(parse_json_py(&ledger_s, "d['target']"), "wasm");

    let fail_budget = Command::new(slime_bin())
        .args(["size", wasm_path.to_str().expect("utf8"), "--budget-bytes", "100"])
        .output()
        .expect("slime size fail");
    assert!(!fail_budget.status.success());

    // 5. Rule-change proof (zero host edits!): double ship thrust in temp copy -> rebuild BOTH targets!
    let orig_src = fs::read_to_string(&src_path).expect("read asteroids");
    let mod_src = orig_src.replace(
        "thrust_accel: 240.0,",
        "thrust_accel: 480.0,",
    );
    assert_ne!(orig_src, mod_src, "expected thrust_accel in app_step");
    let mod_file = tmp.join("asteroids_fast.slime");
    fs::write(&mod_file, mod_src).expect("write modified asteroids");

    let web2 = tmp.join("web2");
    let nat2 = tmp.join("nat2");
    assert!(Command::new(slime_bin())
        .args(["build", mod_file.to_str().expect("utf8"), "--target", "web", "--release", "--out", web2.to_str().expect("utf8")])
        .output()
        .expect("web2")
        .status
        .success());
    assert!(Command::new(slime_bin())
        .args(["build", mod_file.to_str().expect("utf8"), "--target", "native", "--window", "--release", "--out", nat2.to_str().expect("utf8")])
        .output()
        .expect("nat2")
        .status
        .success());

    let nat_fast = run_native_window(&executable(&nat2, "asteroids_fast"), 13, 20);
    let web_fast = run_web_asteroids_node(&web2.join("asteroids_fast.wasm"), &web2.join("asteroids_fast.descriptor.json"), 13, 20);
    let nx_fast: f64 = parse_json_py(&nat_fast, "d['ship_x']").parse().expect("f64");
    let wx_fast: f64 = parse_json_py(&web_fast, "d['ship_x']").parse().expect("f64");
    assert!(nx_fast > nx_a + 1.0, "expected faster native ship: {nx_fast} vs {nx_a}");
    assert!(wx_fast > wx_a + 1.0, "expected faster web ship: {wx_fast} vs {wx_a}");
    assert!((nx_fast - wx_fast).abs() < 1e-3);

    let diff_out = Command::new(slime_bin())
        .args([
            "size", web2.join("asteroids_fast.wasm").to_str().expect("utf8"),
            "--diff", wasm_path.to_str().expect("utf8"), "--json",
        ])
        .output()
        .expect("slime size --diff");
    assert!(diff_out.status.success());
    let _ = parse_json_py(&String::from_utf8_lossy(&diff_out.stdout), "d['raw_delta_bytes']");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn v02_multipackage_order_policy_four_clients_and_locked_offline() {
    let tmp = unique_tmp("order_4clients");
    let pkg_dst = tmp.join("packages/order_policy");
    let app_dst = tmp.join("apps/slime_importer");
    copy_dir_recursive(&repo_root().join("packages/order_policy"), &pkg_dst);
    copy_dir_recursive(&repo_root().join("apps/slime_importer"), &app_dst);

    // 1. Package check, test, web lib (+ .slime.iface.json), and C lib.
    let web_out = tmp.join("out_web");
    let c_out = tmp.join("out_c");
    let imp_out = tmp.join("out_imp");

    assert!(Command::new(slime_bin()).args(["test", pkg_dst.to_str().expect("utf8")]).status().expect("test pkg").success());
    assert!(Command::new(slime_bin())
        .args(["build", pkg_dst.to_str().expect("utf8"), "--lib", "--target", "web", "--release", "--emit-iface", "--out", web_out.to_str().expect("utf8")])
        .status()
        .expect("build web lib")
        .success());
    assert!(web_out.join("order_policy.slime.iface.json").exists());
    assert!(web_out.join("order_policy.d.ts").exists());
    assert!(web_out.join("order_policy.mjs").exists());

    assert!(Command::new(slime_bin())
        .args(["build", pkg_dst.to_str().expect("utf8"), "--lib", "--target", "c", "--release", "--out", c_out.to_str().expect("utf8")])
        .status()
        .expect("build c lib")
        .success());

    // 2. Multi-package importer app: check + test + native release build + `--locked --offline`!
    assert!(Command::new(slime_bin()).args(["check", app_dst.to_str().expect("utf8")]).status().expect("check app").success());
    assert!(Command::new(slime_bin()).args(["test", app_dst.to_str().expect("utf8")]).status().expect("test app").success());
    assert!(Command::new(slime_bin())
        .args(["build", app_dst.to_str().expect("utf8"), "--target", "native", "--release", "--out", imp_out.to_str().expect("utf8")])
        .status()
        .expect("build app")
        .success());
    assert!(app_dst.join("slime.lock").exists());
    assert!(Command::new(slime_bin())
        .args(["check", app_dst.to_str().expect("utf8"), "--locked", "--offline"])
        .status()
        .expect("locked offline ok")
        .success());

    // 3. ALL 4 CLIENTS agree on IDs 70, 71 (-25 cents), 72, 73!
    // Client 1: Slime native importer CLI
    let c1 = Command::new(executable(&imp_out, "slime_importer")).output().expect("exec slime_importer");
    assert!(c1.status.success());

    // Client 2: C11 client linked against liborder_policy.a
    let c_bin = executable(&c_out, "c_client");
    let cc = Command::new("clang")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror"])
        .arg(repo_root().join("apps/slime_importer/clients/c_client.c"))
        .arg(c_out.join("liborder_policy.a"))
        .args(["-o"])
        .arg(&c_bin)
        .output()
        .expect("compile c_client");
    assert!(cc.status.success(), "c_client link failed: {}", String::from_utf8_lossy(&cc.stderr));
    let c2 = Command::new(&c_bin).output().expect("run c_client");
    assert!(c2.status.success() && String::from_utf8_lossy(&c2.stdout).contains("ok"));

    // Client 3: C++17 client linked against liborder_policy.a
    let cpp_bin = executable(&c_out, "cpp_client");
    let cxx = Command::new("clang++")
        .args(["-std=c++17", "-Wall", "-Wextra", "-Werror"])
        .arg(repo_root().join("apps/slime_importer/clients/cpp_client.cpp"))
        .arg(c_out.join("liborder_policy.a"))
        .args(["-o"])
        .arg(&cpp_bin)
        .output()
        .expect("compile cpp_client");
    assert!(cxx.status.success(), "cpp_client link failed: {}", String::from_utf8_lossy(&cxx.stderr));
    let c3 = Command::new(&cpp_bin).output().expect("run cpp_client");
    assert!(c3.status.success() && String::from_utf8_lossy(&c3.stdout).contains("ok"));

    // Client 4: Browser/Node web client consuming order_policy.wasm
    let c4 = Command::new("node")
        .arg(repo_root().join("apps/slime_importer/clients/web_client.mjs"))
        .arg(web_out.join("order_policy.wasm"))
        .output()
        .expect("run web_client.mjs");
    assert!(
        c4.status.success() && String::from_utf8_lossy(&c4.stdout).contains("ok"),
        "web_client failed: {}",
        String::from_utf8_lossy(&c4.stderr)
    );

    // 4. Corrupt source byte -> `--locked --offline` MUST fail loudly!
    let policy_src = pkg_dst.join("src/lib.slime");
    let orig = fs::read_to_string(&policy_src).expect("read lib.slime");
    fs::write(&policy_src, format!("{orig}\n// tampered\n")).expect("tamper lib.slime");
    let bad_lock = Command::new(slime_bin())
        .args(["check", app_dst.to_str().expect("utf8"), "--locked", "--offline"])
        .output()
        .expect("locked offline fail");
    assert!(!bad_lock.status.success(), "tampered source must fail --locked --offline");

    let _ = fs::remove_dir_all(&tmp);
}
