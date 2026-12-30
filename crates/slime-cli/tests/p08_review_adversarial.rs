//! Independent blind adversarial CLI tests for P08:
//! - Xtensa & alias rejection
//! - Twice-identical unsigned rebuild determinism across distinct dirs/envs/clocks
//! - macOS LC_UUID preservation and ambient host/path leak scanning
//! - Declared `slime.graph.json` validation & digest determinism
//! - Cross `--lib` target object architecture check

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(tag: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("p08_rev_{tag}_{}_{nonce}", std::process::id()));
        fs::create_dir_all(&path).expect("mkdir");
        Self(path)
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir parent");
        }
        fs::write(&path, content).expect("write");
        path
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slime_with_env(home: &Path, tmp: &Path, tz: &str, locale: &str, epoch: &str, user: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_slime"));
    cmd.env("HOME", home)
        .env("TMPDIR", tmp)
        .env("TZ", tz)
        .env("LC_ALL", locale)
        .env("SOURCE_DATE_EPOCH", epoch)
        .env("ZERO_AR_DATE", "0")
        .env("USER", user);
    cmd
}

fn assert_clean_bytes(bytes: &[u8], label: &str, extra_forbidden: &[&str]) {
    let defaults = [
        concat!("/", "Users", "/"),
        concat!("/", "home", "/"),
        "/var/folders/",
        "/private/tmp/",
    ];
    for tok in defaults.iter().chain(extra_forbidden.iter()) {
        if !tok.is_empty() {
            let found = bytes.windows(tok.len()).any(|w| w == tok.as_bytes());
            assert!(!found, "{label} leaked forbidden ambient token `{tok}`");
        }
    }
}

fn sha256_bytes(path: &Path) -> String {
    let out = if cfg!(target_os = "macos") {
        Command::new("shasum").args(["-a", "256"]).arg(path).output()
    } else {
        Command::new("sha256sum").arg(path).output()
    }
    .expect("sha256");
    assert!(out.status.success(), "sha256 failed on {}", path.display());
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .expect("hex")
        .to_owned()
}

#[test]
fn planned_xtensa_targets_and_aliases_fail_closed() {
    let dir = TempRoot::new("xtensa");
    let src = dir.write("main.slime", "pub fn main() -> i32 { 0 }\n");
    for spec in [
        "xtensa-esp32-none-elf",
        "esp32",
        "xtensa-esp32",
        "xtensa-esp32s3-none-elf",
        "esp32s3",
        "xtensa-esp32s3",
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_slime"))
            .args([
                "build",
                src.to_str().expect("src"),
                "--target",
                "native",
                "--target-triple",
                spec,
            ])
            .output()
            .expect("run slime");
        assert!(!out.status.success(), "{spec} must fail closed");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("P08_PLANNED_TARGET"), "{spec}: {stderr}");
        assert!(stderr.contains("xtensa-backend-plan.md"), "{spec}: {stderr}");
    }
    let unk = Command::new(env!("CARGO_BIN_EXE_slime"))
        .args([
            "build",
            src.to_str().expect("src"),
            "--target",
            "native",
            "--target-triple",
            "sparc64-unknown-solaris",
        ])
        .output()
        .expect("run unknown target");
    assert!(!unk.status.success(), "unknown target must fail closed");
    assert!(
        String::from_utf8_lossy(&unk.stderr).contains("P08_UNKNOWN_TARGET"),
        "expected P08_UNKNOWN_TARGET, got: {}",
        String::from_utf8_lossy(&unk.stderr)
    );
}

#[test]
fn unsigned_rebuilds_match_across_dirs_envs_and_clocks_without_leaks() {
    let a = TempRoot::new("alpha_sentinel_dir");
    let b = TempRoot::new("beta_sentinel_dir");
    let home_a = a.0.join("home_alpha_user");
    let tmp_a = a.0.join("tmp_alpha_box");
    let home_b = b.0.join("home_beta_user");
    let tmp_b = b.0.join("tmp_beta_box");
    for d in [&home_a, &tmp_a, &home_b, &tmp_b] {
        fs::create_dir_all(d).expect("mkdir");
    }

    let native_src = "pub fn add_checked(x: i32) -> i32 { x + 2147483647 }\npub fn main() -> i32 { if add_checked(0) == 2147483647 { 0 } else { 1 } }\n";
    let web_src = "pub fn add(a: i32, b: i32) -> i32 { a + b }\n";
    let c_lib_src = "pub fn bump(x: i32) -> i32 { x + 1 }\n";
    let multi_cap_src = r#"
pub fn main() -> i32 uses { Fs, Clock } {
    let _t = Clock.now_ns()
    match Fs.exists("no_such_p08_file") {
        Ok(true) => 1,
        _ => 0,
    }
}
"#;

    let forbid_a = [
        a.0.to_str().expect("a"),
        "alpha_sentinel_dir",
        "home_alpha_user",
        "tmp_alpha_box",
        "p08_alice",
    ];
    let forbid_b = [
        b.0.to_str().expect("b"),
        "beta_sentinel_dir",
        "home_beta_user",
        "tmp_beta_box",
        "p08_bob",
    ];

    let build_pair = |name: &str, src: &str, extra_args: &[&str], out_rel: &str, prov_rel: &str| {
        let src_a = a.write(&format!("{name}.slime"), src);
        let src_b = b.write(&format!("{name}.slime"), src);
        let out_a = a.0.join(format!("out_{name}"));
        let out_b = b.0.join(format!("out_{name}"));

        let r_a = slime_with_env(&home_a, &tmp_a, "America/New_York", "en_US.UTF-8", "111111", "p08_alice")
            .args(["build", src_a.to_str().expect("src_a"), "--release", "--out", out_a.to_str().expect("out_a")])
            .args(extra_args)
            .output()
            .expect("build a");
        assert!(r_a.status.success(), "{name} A failed: {}", String::from_utf8_lossy(&r_a.stderr));

        sleep(Duration::from_millis(1100));

        let r_b = slime_with_env(&home_b, &tmp_b, "Asia/Tokyo", "C", "999999", "p08_bob")
            .args(["build", src_b.to_str().expect("src_b"), "--release", "--out", out_b.to_str().expect("out_b")])
            .args(extra_args)
            .output()
            .expect("build b");
        assert!(r_b.status.success(), "{name} B failed: {}", String::from_utf8_lossy(&r_b.stderr));

        let art_a = out_a.join(out_rel);
        let art_b = out_b.join(out_rel);
        let bytes_a = fs::read(&art_a).expect("read a");
        let bytes_b = fs::read(&art_b).expect("read b");
        assert_clean_bytes(&bytes_a, &format!("{name} A"), &forbid_a);
        assert_clean_bytes(&bytes_b, &format!("{name} B"), &forbid_b);
        assert_eq!(
            sha256_bytes(&art_a),
            sha256_bytes(&art_b),
            "{name} unsigned payload differed across dirs/envs/clocks ({} vs {} bytes)",
            bytes_a.len(),
            bytes_b.len()
        );

        let prov_a_path = out_a.join(prov_rel);
        let prov_b_path = out_b.join(prov_rel);
        if prov_a_path.is_file() {
            let pa = fs::read(&prov_a_path).expect("prov a");
            let pb = fs::read(&prov_b_path).expect("prov b");
            assert_clean_bytes(&pa, &format!("{name} prov A"), &forbid_a);
            assert_clean_bytes(&pb, &format!("{name} prov B"), &forbid_b);
            assert_eq!(pa, pb, "{name} provenance JSON differed across dirs/envs/clocks");
        }
        (out_a, out_b)
    };

    // 1. Standalone native release + macOS LC_UUID verification
    let (nat_a, _) = build_pair("nat", native_src, &["--target", "native"], "nat", ".slime-native/nat.provenance.json");
    let run_nat = Command::new(nat_a.join("nat")).output().expect("exec nat");
    assert!(run_nat.status.success(), "nat failed: {:?}", run_nat.status);
    if cfg!(target_os = "macos") {
        let otool = Command::new("otool").args(["-l"]).arg(nat_a.join("nat")).output().expect("otool");
        let txt = String::from_utf8_lossy(&otool.stdout);
        assert!(txt.contains("LC_UUID"), "macOS binary missing LC_UUID");
    }

    // 2. Web release .wasm
    build_pair("webmod", web_src, &["--lib", "--target", "web"], "webmod.wasm", ".slime-native/webmod.provenance.json");

    // 3. C static lib (.o and .a)
    let (clib_a, clib_b) = build_pair("clib", c_lib_src, &["--lib", "--target", "c"], "libclib.o", ".slime-native/clib.provenance.json");
    let ar_a = clib_a.join("libclib.a");
    let ar_b = clib_b.join("libclib.a");
    assert_clean_bytes(&fs::read(&ar_a).expect("ar a"), "libclib.a A", &forbid_a);
    assert_clean_bytes(&fs::read(&ar_b).expect("ar b"), "libclib.a B", &forbid_b);
    assert_eq!(sha256_bytes(&ar_a), sha256_bytes(&ar_b), "libclib.a differed across dirs/envs/clocks");

    // 4. Multi-capability native release (exercises runtime_objects::compile env forwarding)
    let (mc_a, _) = build_pair("multicap", multi_cap_src, &["--target", "native"], "multicap", ".slime-native/multicap.provenance.json");
    let run_mc = Command::new(mc_a.join("multicap")).output().expect("exec multicap");
    assert!(run_mc.status.success(), "multicap failed: {:?}", run_mc.status);
}

#[test]
fn graph_validation_and_cross_lib_architecture_check() {
    let dir = TempRoot::new("graph");
    dir.write(
        "pkg/slime.toml",
        "[package]\nname = \"p08g\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[lib]\npath = \"src/lib.slime\"\n",
    );
    dir.write("pkg/src/lib.slime", "pub fn val() -> i32 { 7 }\n");
    let d = "a".repeat(64);
    let make_graph = |feat: &str, rel_path: &str, target: &str, link_mode: &str| {
        format!(
            r#"{{
  "schema_version": 1,
  "workspace_name": "p08-adv",
  "features": {{"{feat}": {{"enables": []}}}},
  "nodes": [{{
    "id": "n1",
    "kind": "package",
    "rel_path": "{rel_path}",
    "input_sha256": "{d}",
    "deps": [],
    "enabled_features": ["{feat}"],
    "targets": ["{target}"],
    "link_mode": "{link_mode}",
    "profile": "release"
  }}]
}}"#
        )
    };

    // Valid graph succeeds and writes graph_digest matching tools/dist/build_graph.py byte-for-byte
    let graph_path = dir.write("pkg/slime.graph.json", &make_graph("core", "pkg", "web", "static"));
    let out_ok = dir.0.join("out_ok");
    let ok = Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(["build", dir.0.join("pkg").to_str().expect("pkg"), "--lib", "--release", "--target", "c", "--out", out_ok.to_str().expect("out")])
        .output()
        .expect("valid graph build");
    assert!(ok.status.success(), "valid graph failed: {}", String::from_utf8_lossy(&ok.stderr));
    let prov = fs::read_to_string(out_ok.join(".slime-native/p08g.provenance.json")).expect("prov");
    assert!(!prov.contains("\"graph_digest\": null"), "expected graph_digest in {prov}");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let py_digest = Command::new("python3")
        .args([
            "-B",
            root.join("tools/dist/build_graph.py").to_str().expect("script"),
            "digest",
            graph_path.to_str().expect("graph"),
            "--compiler-digest",
            env!("CARGO_PKG_VERSION"),
        ])
        .output()
        .expect("python digest");
    assert!(py_digest.status.success(), "py digest failed: {}", String::from_utf8_lossy(&py_digest.stderr));
    let expected_digest = String::from_utf8_lossy(&py_digest.stdout).trim().to_owned();
    assert!(
        prov.contains(&format!("\"graph_digest\": \"{expected_digest}\"")),
        "Rust provenance graph_digest did not match Python build_graph.py digest `{expected_digest}`:\n{prov}"
    );

    // Empty nodes[], bad feature (!tls), case-variant (Disable-tls), bad path, planned target
    for (label, json, needle) in [
        ("empty_nodes", r#"{"schema_version":1,"workspace_name":"p08-adv","features":{},"nodes":[]}"#.to_owned(), "cannot be empty"),
        ("neg_feat", make_graph("!tls", "pkg", "wasm32-unknown-unknown", "static"), "additive-only"),
        ("case_feat", make_graph("Disable-tls", "pkg", "wasm32-unknown-unknown", "static"), "additive-only"),
        ("escape_path", make_graph("core", "../pkg", "wasm32-unknown-unknown", "static"), "rel_path"),
        ("planned_target", make_graph("core", "pkg", "xtensa-esp32-none-elf", "static"), "P08_PLANNED_TARGET"),
    ] {
        dir.write("pkg/slime.graph.json", &json);
        let out_bad = dir.0.join(format!("out_{label}"));
        let res = Command::new(env!("CARGO_BIN_EXE_slime"))
            .args(["build", dir.0.join("pkg").to_str().expect("pkg"), "--lib", "--release", "--target", "c", "--out", out_bad.to_str().expect("out")])
            .output()
            .expect("bad graph build");
        assert!(!res.status.success(), "{label} must fail");
        let stderr = String::from_utf8_lossy(&res.stderr);
        assert!(stderr.contains(needle), "{label} expected `{needle}` in: {stderr}");
    }

    // Cross --lib emits a genuine x86-64 ELF object instead of host ARM64 Mach-O
    let xdir = TempRoot::new("xlib");
    let xsrc = xdir.write("xlib.slime", "pub fn sq(x: f64) -> f64 { x.sqrt() }\n");
    let xout = xdir.0.join("out");
    let xres = Command::new(env!("CARGO_BIN_EXE_slime"))
        .args([
            "build",
            xsrc.to_str().expect("xsrc"),
            "--lib",
            "--release",
            "--target",
            "native",
            "--target-triple",
            "x86_64-unknown-linux-gnu",
            "--out",
            xout.to_str().expect("xout"),
        ])
        .output()
        .expect("cross lib build");
    assert!(xres.status.success(), "cross --lib failed: {}", String::from_utf8_lossy(&xres.stderr));
    let obj = fs::read(xout.join("libxlib.o")).expect("read libxlib.o");
    assert!(obj.len() > 20 && &obj[0..4] == b"\x7fELF", "expected ELF object for x86_64-unknown-linux-gnu");
    let e_machine = u16::from_le_bytes([obj[18], obj[19]]);
    assert_eq!(e_machine, 62, "expected EM_X86_64 (62), got {e_machine}");
}

#[test]
fn graph_rejects_unsupported_link_mode_for_target() {
    let dir = TempRoot::new("graph_linkmode");
    dir.write(
        "pkg/slime.toml",
        "[package]\nname = \"p08lm\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[lib]\npath = \"src/lib.slime\"\n",
    );
    dir.write("pkg/src/lib.slime", "pub fn val() -> i32 { 7 }\n");
    let d = "a".repeat(64);
    let mac_static = format!(
        r#"{{
  "schema_version": 1,
  "workspace_name": "p08-lm",
  "features": {{}},
  "nodes": [{{
    "id": "n1",
    "kind": "package",
    "rel_path": "pkg",
    "input_sha256": "{d}",
    "deps": [],
    "enabled_features": [],
    "targets": ["arm64-apple-darwin"],
    "link_mode": "static",
    "profile": "release"
  }}]
}}"#
    );
    dir.write("pkg/slime.graph.json", &mac_static);
    let out = dir.0.join("out");
    let res = Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(["build", dir.0.join("pkg").to_str().expect("pkg"), "--lib", "--release", "--target", "c", "--out", out.to_str().expect("out")])
        .output()
        .expect("mac static graph");
    assert!(
        !res.status.success(),
        "slime.graph.json must reject link_mode=static for arm64-apple-darwin (P08_STATIC_LINK_UNSUPPORTED)"
    );
}
