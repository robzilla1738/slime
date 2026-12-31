//! Blind adversarial review tests for PR #549 (`slime catalog`, `slime publish --rehearse`,
//! surface `Gpu.readback`/`Gpu.map_read`, and `slime explain perf`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn tmp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_y10g10_spruce_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create tmp dir");
    dir
}

fn write_min_pkg(dir: &Path, name: &str, extra_toml: &str, src: &str) {
    fs::create_dir_all(dir.join("src")).expect("create src");
    fs::write(
        dir.join("slime.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n{extra_toml}\n[lib]\npath = \"src/lib.slime\"\n"),
    )
    .expect("write slime.toml");
    fs::write(dir.join("src/lib.slime"), src).expect("write lib.slime");
}

fn out_text(out: &std::process::Output) -> String {
    format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

#[test]
fn catalog_rejects_bad_subcommands_min_seq_missing_args_and_remote_urls() {
    let root = tmp_dir("cat_args");
    write_min_pkg(&root.join("alpha"), "alpha", "", "pub fn ok() -> i32 { 1 }\n");

    let run = |args: &[&str]| {
        Command::new(slime_bin())
            .arg("catalog")
            .args(args)
            .output()
            .expect("run slime catalog")
    };

    assert!(!run(&["bogus_subcmd"]).status.success(), "unknown subcommand must fail");
    assert!(!run(&["info"]).status.success(), "info without pkg name must fail");
    assert!(!run(&["trust"]).status.success(), "trust without pkg name must fail");
    assert!(!run(&["list", "--min-seq", "-1", "--root", root.to_str().expect("utf8")]).status.success());
    assert!(!run(&["list", "--min-seq", "abc", "--root", root.to_str().expect("utf8")]).status.success());
    assert!(!run(&["info", "missing_pkg", "--root", root.to_str().expect("utf8")]).status.success());

    // Offline remote URL rejections including case-variant and non-http schemes.
    for (flag, url) in [
        ("--registry", "http://example.com/reg"),
        ("--registry", "https://example.com/reg"),
        ("--registry", "HTTP://example.com/reg"),
        ("--registry", "HTTPS://example.com/reg"),
        ("--registry", "ftp://example.com/reg"),
        ("--registry", "file:///tmp/reg"),
        ("--root", "https://example.com/root"),
        ("--advisories", "http://example.com/adv.json"),
        ("--advisory-sig", "https://example.com/adv.sig"),
    ] {
        let out = run(&["list", "--offline", flag, url]);
        let txt = out_text(&out);
        assert!(
            !out.status.success(),
            "slime catalog --offline {flag} {url} must reject remote URL:\n{txt}"
        );
        assert!(
            txt.contains("must be a local path") || txt.contains("offline"),
            "expected explicit offline URL rejection for {flag} {url}, got:\n{txt}"
        );
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn catalog_trust_enforces_exact_allowlists_and_advisory_min_seq() {
    let root = tmp_dir("cat_trust");
    let pkg = root.join("need_link");
    write_min_pkg(
        &pkg,
        "need_link",
        "links = [\"sqlite3\"]\n",
        "pub fn ok() -> i32 { 1 }\n",
    );
    let root_s = root.to_str().expect("utf8");

    // Empty/whitespace or partial substring must NOT allow `sqlite3`.
    for bad_allow in ["", "  , , ", "sql", "sqlite", "sqlite3_extra"] {
        let out = Command::new(slime_bin())
            .args(["catalog", "trust", "need_link", "--root", root_s, "--allow-links", bad_allow, "--json"])
            .output()
            .expect("run catalog trust");
        let txt = out_text(&out);
        assert!(!out.status.success(), "allow-links `{bad_allow}` must not bypass `sqlite3`:\n{txt}");
        assert!(txt.contains("\"allowed\":false"), "expected allowed:false for `{bad_allow}`:\n{txt}");
    }

    // Exact allowlist entry with `--allow-trusted` must succeed (without `--allow-trusted` it stays blocked).
    let no_trusted = Command::new(slime_bin())
        .args(["catalog", "trust", "need_link", "--root", root_s, "--allow-links", "sqlite3", "--json"])
        .output()
        .expect("run catalog trust without allow-trusted");
    let no_trusted_txt = out_text(&no_trusted);
    assert!(!no_trusted.status.success(), "native links without --allow-trusted must fail:\n{no_trusted_txt}");
    assert!(no_trusted_txt.contains("\"missing_links\":{}") && no_trusted_txt.contains("\"requires_trusted\":[\"need_link\"]"));

    let ok = Command::new(slime_bin())
        .args(["catalog", "trust", "need_link", "--root", root_s, "--allow-trusted", "--allow-links", "sqlite3", "--json"])
        .output()
        .expect("run catalog trust ok");
    let ok_txt = out_text(&ok);
    assert!(ok.status.success(), "exact allow-links `sqlite3` should pass:\n{ok_txt}");
    assert!(ok_txt.contains("\"allowed\":true"), "expected allowed:true:\n{ok_txt}");

    // Downgraded advisory feed sequence number must fail closed.
    let adv_path = root.join("adv.json");
    fs::write(
        &adv_path,
        r#"{"schema_version":1,"seq":3,"advisories":[]}"#,
    )
    .expect("write adv.json");
    let down = Command::new(slime_bin())
        .args([
            "catalog", "list", "--root", root_s,
            "--advisories", adv_path.to_str().expect("utf8"),
            "--min-seq", "5",
        ])
        .output()
        .expect("run catalog min-seq");
    assert!(!down.status.success(), "advisory seq 3 < --min-seq 5 must fail");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn publish_rehearse_rejects_bad_keys_missing_metadata_and_remote_urls() {
    let root = tmp_dir("pub_reh");
    let pkg = root.join("bare_pkg");
    write_min_pkg(&pkg, "bare_pkg", "", "pub fn answer() -> i32 { 42 }\n");
    let pkg_s = pkg.to_str().expect("utf8");

    // Missing and malformed Ed25519 key files.
    let bad_key = root.join("bad.key");
    fs::write(&bad_key, "not-64-hex-chars").expect("write bad key");
    for key_flag in ["--owner-key-file", "--log-key-file"] {
        let missing = Command::new(slime_bin())
            .args(["publish", pkg_s, "--rehearse", key_flag, root.join("nope.key").to_str().expect("utf8")])
            .output()
            .expect("run publish missing key");
        assert!(!missing.status.success(), "missing {key_flag} must fail");

        let malformed = Command::new(slime_bin())
            .args(["publish", pkg_s, "--rehearse", key_flag, bad_key.to_str().expect("utf8")])
            .output()
            .expect("run publish bad key");
        assert!(!malformed.status.success(), "malformed {key_flag} must fail");
    }

    // Missing docs, license, and slime compatibility must fail when required.
    for req_flag in ["--require-docs", "--require-license", "--require-slime-compat"] {
        let out = Command::new(slime_bin())
            .args(["publish", pkg_s, "--rehearse", req_flag, "--offline"])
            .output()
            .expect("run publish require flag");
        assert!(
            !out.status.success(),
            "bare package must fail `slime publish --rehearse {req_flag}`:\n{}",
            out_text(&out)
        );
    }

    // Offline remote URLs (including uppercase/non-http and key files) must be rejected explicitly.
    for (flag, url) in [
        ("--stage-registry", "HTTPS://example.com/reg"),
        ("--stage-registry", "ftp://example.com/reg"),
        ("--owner-key-file", "https://example.com/owner.key"),
        ("--log-key-file", "https://example.com/log.key"),
    ] {
        let remote = Command::new(slime_bin())
            .args(["publish", pkg_s, "--rehearse", "--offline", flag, url])
            .output()
            .expect("run publish remote url");
        let txt = out_text(&remote);
        assert!(!remote.status.success(), "{flag} {url} must fail offline");
        assert!(
            txt.contains("must be a local path") || txt.contains("offline"),
            "expected explicit offline URL rejection for {flag} {url}, got:\n{txt}"
        );
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gpu_readback_and_map_read_enforce_capability_and_explain_perf_line() {
    let root = tmp_dir("gpu_rb");
    let no_cap = root.join("no_cap.slime");
    fs::write(
        &no_cap,
        "pub fn main() -> i32 {\n    Gpu.readback(0i64)\n    0\n}\n",
    )
    .expect("write no_cap");
    let chk_bad = Command::new(slime_bin())
        .args(["check", no_cap.to_str().expect("utf8")])
        .output()
        .expect("check no_cap");
    assert!(
        !chk_bad.status.success(),
        "Gpu.readback without `uses {{ Gpu }}` must fail check:\n{}",
        out_text(&chk_bad)
    );

    let with_cap = root.join("with_cap.slime");
    fs::write(
        &with_cap,
        "pub fn main() -> i32 uses { Gpu } {\n    Gpu.readback(1i64)\n    Gpu.map_read(2i64)\n    0\n}\n",
    )
    .expect("write with_cap");
    let chk_ok = Command::new(slime_bin())
        .args(["check", with_cap.to_str().expect("utf8")])
        .output()
        .expect("check with_cap");
    assert!(
        chk_ok.status.success(),
        "Gpu.readback/map_read with `uses {{ Gpu }}` must pass check:\n{}",
        out_text(&chk_ok)
    );

    let exp = Command::new(slime_bin())
        .args(["explain", "perf", with_cap.to_str().expect("utf8"), "--json"])
        .output()
        .expect("explain perf");
    let exp_txt = out_text(&exp);
    assert!(exp.status.success(), "explain perf must succeed:\n{exp_txt}");
    assert!(exp_txt.contains("readback"), "explain perf must report readback:\n{exp_txt}");
    assert!(exp_txt.contains(":2") || exp_txt.contains("\"line\":2"), "expected line 2 attribution:\n{exp_txt}");

    let _ = fs::remove_dir_all(&root);
}
