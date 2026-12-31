//! X07 end-to-end tests: reusable DSP graph package, stereo effect + synth
//! cartridges across CLAP 1.2, browser AudioWorklet, and standalone C11 hosts,
//! plus negative ABI checks for malformed effect signatures.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_x07_{tag}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

#[test]
fn audio_abi_rejects_malformed_effect_signatures() {
    let tmp = TempDir::new("bad_fx");
    let cases = [
        (
            "six_params",
            "5 parameters",
            r#"
@copy pub struct S { pub v: f32 }
@copy pub struct P { pub g: f32 }
@realtime @export("dsp_process")
pub fn dsp_process(mut s: S, p: P, sr: f32, il: [f32], mut ol: [f32], mut or_: [f32]) {
    let _ = sr; s.v = p.g;
    if il.len() > 0usize && ol.len() > 0usize && or_.len() > 0usize { ol[0usize] = il[0usize]; or_[0usize] = il[0usize]; }
}
"#,
        ),
        (
            "mut_input",
            "immutable `[f32]`",
            r#"
@copy pub struct S { pub v: f32 }
@copy pub struct P { pub g: f32 }
@realtime @export("dsp_process")
pub fn dsp_process(mut s: S, p: P, sr: f32, mut il: [f32], ir: [f32], mut ol: [f32], mut or_: [f32]) {
    let _ = sr; s.v = p.g;
    if il.len() > 0usize && ir.len() > 0usize && ol.len() > 0usize && or_.len() > 0usize { ol[0usize] = il[0usize]; or_[0usize] = ir[0usize]; }
}
"#,
        ),
        (
            "immut_output",
            "mutable `[f32]`",
            r#"
@copy pub struct S { pub v: f32 }
@copy pub struct P { pub g: f32 }
@realtime @export("dsp_process")
pub fn dsp_process(mut s: S, p: P, sr: f32, il: [f32], ir: [f32], ol: [f32], mut or_: [f32]) {
    let _ = sr; s.v = p.g;
    if il.len() > 0usize && ir.len() > 0usize && ol.len() > 0usize && or_.len() > 0usize { or_[0usize] = ol[0usize] + il[0usize] + ir[0usize]; }
}
"#,
        ),
    ];
    for (name, expected, src) in cases {
        let path = tmp.0.join(format!("{name}.slime"));
        fs::write(&path, src).expect("write");
        for target in ["clap", "web-worklet"] {
            let out = Command::new(slime_bin())
                .args(["build"])
                .arg(&path)
                .args(["--lib", "--target", target, "--out"])
                .arg(tmp.0.join(format!("out_{name}_{target}")))
                .output()
                .expect("run slime build");
            assert!(!out.status.success(), "{name} on {target} unexpectedly succeeded");
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains(expected),
                "{name} on {target}: expected `{expected}`, got:\n{stderr}"
            );
        }
    }
}

#[test]
fn synth_and_effect_build_and_match_across_three_hosts() {
    let root = repo_root();
    let tmp = TempDir::new("three_hosts");

    for pkg in ["packages/audio_graph", "apps/slime_audio_synth", "apps/slime_audio_fx"] {
        let p = root.join(pkg);
        let chk = Command::new(slime_bin())
            .args(["check"])
            .arg(&p)
            .args(["--offline"])
            .output()
            .expect("slime check");
        assert!(chk.status.success(), "check failed for {pkg}:\n{}", String::from_utf8_lossy(&chk.stderr));
        let tst = Command::new(slime_bin())
            .args(["test"])
            .arg(&p)
            .output()
            .expect("slime test");
        assert!(tst.status.success(), "test failed for {pkg}:\n{}\n{}", String::from_utf8_lossy(&tst.stdout), String::from_utf8_lossy(&tst.stderr));
    }

    let cc_clap = Command::new("clang")
        .args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-pthread"])
        .arg(format!("-I{}", root.join("runtime/slime-rt-clap").display()))
        .arg(format!("-I{}", root.join("runtime/slime-rt-clap/include").display()))
        .arg(root.join("tools/audio/x07_clap_host.c"))
        .args(["-ldl", "-lm", "-o"])
        .arg(tmp.0.join("x07_clap_host"))
        .output()
        .expect("compile x07_clap_host");
    assert!(cc_clap.status.success(), "x07_clap_host compile failed:\n{}", String::from_utf8_lossy(&cc_clap.stderr));

    for (kind, stem, expect_in) in [
        ("synth", "slime_audio_synth", false),
        ("effect", "slime_audio_fx", true),
    ] {
        let src_pkg = root.join("apps").join(stem);
        let pkg = tmp.0.join(format!("{stem}_pkg"));
        fs::create_dir_all(pkg.join("src")).expect("mkdir staged src");
        let pkgs_raw = root.join("packages").display().to_string();
        let pkgs_toml = pkgs_raw.strip_prefix(r"\\?\").unwrap_or(&pkgs_raw).replace('\\', "/");
        let toml = fs::read_to_string(src_pkg.join("slime.toml"))
            .expect("read slime.toml")
            .replace("../../packages/", &format!("{pkgs_toml}/"));
        fs::write(pkg.join("slime.toml"), toml).expect("write staged slime.toml");
        fs::copy(src_pkg.join("src/main.slime"), pkg.join("src/main.slime"))
            .expect("copy staged main.slime");
        let clap_dir = tmp.0.join(format!("{stem}_clap"));
        let wkl_dir = tmp.0.join(format!("{stem}_wkl"));
        let c_dir = tmp.0.join(format!("{stem}_c"));

        for (target, dir, extra) in [
            ("clap", &clap_dir, &["--lib", "--release"][..]),
            ("web-worklet", &wkl_dir, &["--lib", "--release", "--simd128"][..]),
            ("c", &c_dir, &["--lib", "--release", "--emit-llvm"][..]),
        ] {
            let out = Command::new(slime_bin())
                .args(["build"])
                .arg(&pkg)
                .args(extra)
                .args(["--target", target, "--offline", "--out"])
                .arg(dir)
                .output()
                .expect("slime build");
            assert!(out.status.success(), "build {stem} {target} failed:\n{}", String::from_utf8_lossy(&out.stderr));
        }

        let clap_manifest = fs::read_to_string(clap_dir.join(format!("{stem}.clap.manifest.json"))).expect("read clap manifest");
        assert!(clap_manifest.contains("\"no_alloc_verified\":true"));
        assert_eq!(clap_manifest.contains("\"audio_inputs\":true"), expect_in, "clap manifest: {clap_manifest}");

        let wkl_manifest = fs::read_to_string(wkl_dir.join(format!("{stem}.worklet.manifest.json"))).expect("read worklet manifest");
        assert!(wkl_manifest.contains("\"no_alloc_verified\":true"));
        assert_eq!(wkl_manifest.contains("\"audio_inputs\":true"), expect_in, "worklet manifest: {wkl_manifest}");

        let clap_bin = if cfg!(target_os = "macos") {
            clap_dir.join(format!("{stem}.clap/Contents/MacOS/{stem}"))
        } else {
            clap_dir.join(format!("{stem}.clap"))
        };
        let clap_pcm = tmp.0.join(format!("{stem}_clap.pcm"));
        let wkl_pcm = tmp.0.join(format!("{stem}_wkl.pcm"));
        let sa_pcm = tmp.0.join(format!("{stem}_sa.pcm"));

        let run_clap = Command::new(tmp.0.join("x07_clap_host"))
            .args(["--kind", kind, "--frames", "64", "--blocks", "4000", "--unload-cycles", "10", "--report-only"])
            .arg("--out-pcm")
            .arg(&clap_pcm)
            .arg("--preset-file")
            .arg(tmp.0.join(format!("{stem}.preset")))
            .arg(&clap_bin)
            .output()
            .expect("run x07_clap_host");
        assert!(run_clap.status.success(), "x07_clap_host {kind} failed:\n{}\n{}", String::from_utf8_lossy(&run_clap.stdout), String::from_utf8_lossy(&run_clap.stderr));

        let run_wkl = Command::new("node")
            .arg(root.join("tools/audio/x07_worklet_verify.mjs"))
            .args(["--kind", kind, "--dir"])
            .arg(&wkl_dir)
            .args(["--stem", stem, "--frames", "64", "--blocks", "4000", "--report-only", "--out-pcm"])
            .arg(&wkl_pcm)
            .output()
            .expect("run x07_worklet_verify");
        assert!(run_wkl.status.success(), "x07_worklet_verify {kind} failed:\n{}\n{}", String::from_utf8_lossy(&run_wkl.stdout), String::from_utf8_lossy(&run_wkl.stderr));

        // Compile standalone C11 host directly against generated C header + LLVM IR + cr math.
        let mode_flag = if expect_in { "-DX07_HOST_EFFECT" } else { "-DX07_HOST_SYNTH" };
        let sa_bin = tmp.0.join(format!("x07_sa_{kind}"));
        let cr_dir = root.join("crates/slime-llvm/src/wasm_math/cr");
        let cc_sa = Command::new("clang")
            .args(["-std=c11", "-O2", "-Wno-override-module", "-pthread", mode_flag])
            .arg(format!("-I{}", c_dir.display()))
            .arg(format!("-I{}", cr_dir.display()))
            .arg(root.join("tools/audio/x07_standalone_host.c"))
            .arg(c_dir.join(format!("{stem}.ll")))
            .arg(cr_dir.join("slime_math_f32.c"))
            .arg(cr_dir.join("slime_math_f64.c"))
            .arg(cr_dir.join("slime_math_bf.c"))
            .arg(cr_dir.join("slime_math_fma.c"))
            .arg(cr_dir.join("slime_math_fmod.c"))
            .arg(cr_dir.join("slime_math_half.c"))
            .args(["-lm", "-o"])
            .arg(&sa_bin)
            .output()
            .expect("compile standalone host");
        assert!(cc_sa.status.success(), "standalone compile {kind} failed:\n{}", String::from_utf8_lossy(&cc_sa.stderr));

        let run_sa = Command::new(&sa_bin)
            .args(["--frames", "64", "--blocks", "4000", "--report-only", "--out-pcm"])
            .arg(&sa_pcm)
            .arg("--preset-file")
            .arg(tmp.0.join(format!("{stem}_sa.preset")))
            .output()
            .expect("run standalone host");
        assert!(run_sa.status.success(), "standalone {kind} failed:\n{}\n{}", String::from_utf8_lossy(&run_sa.stdout), String::from_utf8_lossy(&run_sa.stderr));

        // Verify cross-host PCM parity (CLAP == Worklet == Standalone).
        let read_f32 = |p: &PathBuf| -> Vec<f32> {
            let bytes = fs::read(p).expect("read pcm");
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b))
                .collect()
        };
        let p_clap = read_f32(&clap_pcm);
        let p_wkl = read_f32(&wkl_pcm);
        let p_sa = read_f32(&sa_pcm);
        assert_eq!(p_clap.len(), 4096);
        assert_eq!(p_wkl.len(), 4096);
        assert_eq!(p_sa.len(), 4096);
        for (label, a, b) in [
            ("clap vs standalone", &p_clap, &p_sa),
            ("clap vs worklet", &p_clap, &p_wkl),
        ] {
            let max_diff = a
                .iter()
                .zip(b.iter())
                .map(|(x, y)| (x - y).abs())
                .fold(0.0f32, f32::max);
            assert!(
                max_diff <= 1e-5,
                "{kind} cross-host PCM mismatch ({label}): max_diff={max_diff}"
            );
        }
    }
}
