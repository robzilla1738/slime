//! End-to-end CLI tests closing missing Y10 and G10 functionality:
//! - `slime catalog` (`list`, `search`, `info`, `trust`, `audit`, `--json`, `--offline`)
//! - `slime publish --rehearse` (docs/license/compat gates, consumer checks, signed local staging)
//! - Surface `Gpu.readback` and `Gpu.map_read` capability checking and `slime explain perf` attribution.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_pkg::{encode_hex, publish_registry_package, yank_registry_package, Ed25519Keypair};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn temp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime_y10_g10_{label}_{}_{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn write_file(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, text).expect("write file");
}

#[test]
fn catalog_cli_lists_searches_inspects_trust_checks_audits_and_stays_offline() {
    let packages = repo_root().join("packages");
    let list1 = Command::new(slime_bin())
        .args(["catalog", "list", "--root"])
        .arg(&packages)
        .args(["--offline", "--json"])
        .output()
        .expect("run catalog list 1");
    assert!(
        list1.status.success(),
        "catalog list failed: {}",
        String::from_utf8_lossy(&list1.stderr)
    );
    let list2 = Command::new(slime_bin())
        .args(["catalog", "list", "--root"])
        .arg(&packages)
        .args(["--offline", "--json"])
        .output()
        .expect("run catalog list 2");
    assert!(list2.status.success());
    let json1 = String::from_utf8(list1.stdout).expect("utf8");
    let json2 = String::from_utf8(list2.stdout).expect("utf8");
    assert_eq!(json1, json2, "catalog list JSON must be deterministic");
    assert!(json1.contains(r#""schema_version":1"#));
    for pkg in ["base32_rfc4648", "bloom_filter", "db_sqlite", "dispatch_live"] {
        assert!(
            json1.contains(&format!(r#""name":"{pkg}""#)),
            "expected `{pkg}` in catalog list"
        );
    }
    assert!(
        !json1.contains(&repo_root().display().to_string()),
        "catalog JSON must not leak host absolute paths"
    );

    for needle in ["base32", "cidr", "bloom", "sqlite"] {
        let search = Command::new(slime_bin())
            .args(["catalog", "search", needle, "--root"])
            .arg(&packages)
            .args(["--offline", "--json"])
            .output()
            .expect("run catalog search");
        assert!(search.status.success());
        let search_json = String::from_utf8(search.stdout).expect("utf8");
        assert!(
            search_json.contains(r#""hits":[{"name":"#),
            "expected search hit for `{needle}`: {search_json}"
        );
    }

    let info = Command::new(slime_bin())
        .args(["catalog", "info", "tensor", "--root"])
        .arg(&packages)
        .args(["--offline", "--json"])
        .output()
        .expect("run catalog info");
    assert!(info.status.success());
    assert!(String::from_utf8(info.stdout).expect("utf8").contains(r#""name":"tensor""#));

    let missing_info = Command::new(slime_bin())
        .args(["catalog", "info", "does_not_exist_xyz", "--root"])
        .arg(&packages)
        .args(["--offline", "--json"])
        .output()
        .expect("run missing catalog info");
    assert!(!missing_info.status.success());

    for (flag, url) in [
        ("--root", "ftp://example.invalid/pkgs"),
        ("--registry", "HTTP://example.invalid/reg"),
        ("--advisories", "file:///etc/passwd"),
        ("--advisory-sig", "https://example.invalid/adv.sig"),
    ] {
        let remote = Command::new(slime_bin())
            .args(["catalog", "list", flag, url, "--offline"])
            .output()
            .expect("run remote rejection");
        assert!(!remote.status.success(), "{flag} remote URL `{url}` must be rejected");
        let stderr = String::from_utf8_lossy(&remote.stderr);
        assert!(
            stderr.contains("must be a local path"),
            "{flag} remote URL `{url}` must fail offline check, got: {stderr}"
        );
    }
    let stray_sig = Command::new(slime_bin())
        .args(["catalog", "list", "--offline", "--advisory-sig", "local.sig"])
        .output()
        .expect("stray advisory sig");
    assert!(!stray_sig.status.success(), "stray --advisory-sig without --advisories must fail");

    // Synthetic root testing capability grants, native link grants, yanked version blocking, and audit exit code.
    let tmp = temp_dir("catalog_trust");
    let net_pkg = tmp.join("root/net_mod");
    write_file(
        &net_pkg.join("slime.toml"),
        "[package]\nname = \"net_mod\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntargets = [\"native\"]\n",
    );
    write_file(
        &net_pkg.join("src/lib.slime"),
        "/// Fetch status.\npub fn fetch() -> i32 uses { Net } { 1 }\n",
    );
    let clean_pkg = tmp.join("root/pure_mod");
    write_file(
        &clean_pkg.join("slime.toml"),
        "[package]\nname = \"pure_mod\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntargets = [\"native\", \"web\"]\n",
    );
    write_file(
        &clean_pkg.join("src/lib.slime"),
        "/// Add one.\npub fn inc(x: i32) -> i32 { x + 1 }\n",
    );
    let link_pkg = tmp.join("root/link_mod");
    write_file(
        &link_pkg.join("slime.toml"),
        "[package]\nname = \"link_mod\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntargets = [\"native\"]\nlinks = [\"demo_sys\"]\n",
    );
    write_file(
        &link_pkg.join("src/lib.slime"),
        "/// Dummy.\npub fn id(x: i32) -> i32 { x }\n",
    );

    let trust_denied = Command::new(slime_bin())
        .args(["catalog", "trust", "net_mod", "--root"])
        .arg(tmp.join("root"))
        .args(["--offline", "--json"])
        .output()
        .expect("trust denied");
    assert_eq!(trust_denied.status.code(), Some(1));
    let denied_json = String::from_utf8(trust_denied.stdout).expect("utf8");
    assert!(denied_json.contains(r#""allowed":false"#));
    assert!(denied_json.contains(r#""Net":["net_mod"]"#));

    let trust_ok = Command::new(slime_bin())
        .args(["catalog", "trust", "net_mod", "--root"])
        .arg(tmp.join("root"))
        .args(["--grant", "Net", "--offline", "--json"])
        .output()
        .expect("trust ok");
    assert!(
        trust_ok.status.success(),
        "expected allowed: {}",
        String::from_utf8_lossy(&trust_ok.stdout)
    );
    assert!(String::from_utf8(trust_ok.stdout).expect("utf8").contains(r#""allowed":true"#));

    let link_denied = Command::new(slime_bin())
        .args(["catalog", "trust", "link_mod", "--root"])
        .arg(tmp.join("root"))
        .args(["--allow-trusted", "--offline", "--json"])
        .output()
        .expect("link denied");
    assert_eq!(link_denied.status.code(), Some(1));
    assert!(String::from_utf8(link_denied.stdout).expect("utf8").contains(r#""demo_sys""#));

    let link_ok = Command::new(slime_bin())
        .args(["catalog", "trust", "link_mod", "--root"])
        .arg(tmp.join("root"))
        .args(["--allow-trusted", "--allow-links", "demo_sys", "--offline", "--json"])
        .output()
        .expect("link ok");
    assert!(link_ok.status.success());

    let audit = Command::new(slime_bin())
        .args(["catalog", "audit", "--root"])
        .arg(tmp.join("root"))
        .args(["--offline", "--json"])
        .output()
        .expect("audit");
    assert_eq!(audit.status.code(), Some(1));
    let audit_json = String::from_utf8(audit.stdout).expect("utf8");
    assert!(audit_json.contains(r#""total":3"#));
    assert!(audit_json.contains(r#""blocked":2"#));

    // Signed registry yank blocking.
    let reg = tmp.join("reg");
    let owner = Ed25519Keypair::from_seed([0x11; 32]);
    let log_key = Ed25519Keypair::from_seed([0x22; 32]);
    publish_registry_package(&reg, &clean_pkg, &owner, &log_key).expect("publish");
    let v010 = semver::Version::parse("0.1.0").expect("version");
    yank_registry_package(&reg, "pure_mod", &v010, &owner, &log_key).expect("yank");

    let yank_blocked = Command::new(slime_bin())
        .args(["catalog", "trust", "pure_mod", "--registry"])
        .arg(&reg)
        .args(["--offline", "--json"])
        .output()
        .expect("yank trust");
    assert_eq!(yank_blocked.status.code(), Some(1));
    let yank_json = String::from_utf8(yank_blocked.stdout).expect("utf8");
    assert!(yank_json.contains(r#""yanked":true"#));
    assert!(yank_json.contains(r#""allowed":false"#));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn publish_rehearse_cli_gates_docs_stages_signed_release_and_verifies_in_catalog() {
    let tmp = temp_dir("publish_rehearse");
    let pkg = tmp.join("greeter");
    let undoc_pkg = tmp.join("undoc");
    let consumer = tmp.join("consumer");
    let stage = tmp.join("stage_reg");
    let owner_key_file = tmp.join("owner.key");
    let log_key_file = tmp.join("log.key");
    let bad_key_file = tmp.join("bad.key");

    write_file(&owner_key_file, &encode_hex(&[0x31u8; 32]));
    write_file(&log_key_file, &encode_hex(&[0x42u8; 32]));
    write_file(&bad_key_file, "not-valid-hex");

    write_file(
        &undoc_pkg.join("slime.toml"),
        "[package]\nname = \"undoc\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntargets = [\"native\"]\n",
    );
    write_file(&undoc_pkg.join("src/lib.slime"), "pub fn ping() -> i32 { 1 }\n");

    let blocked = Command::new(slime_bin())
        .args(["publish"])
        .arg(&undoc_pkg)
        .args(["--rehearse", "--require-docs", "--stage-registry"])
        .arg(&stage)
        .args(["--owner-key-file"])
        .arg(&owner_key_file)
        .args(["--log-key-file"])
        .arg(&log_key_file)
        .args(["--offline", "--json"])
        .output()
        .expect("rehearse blocked");
    assert_eq!(blocked.status.code(), Some(1));
    assert!(String::from_utf8(blocked.stdout).expect("utf8").contains(r#""passed":false"#));
    assert!(!stage.exists(), "blocked rehearsal must not write staging registry");

    let bad_key = Command::new(slime_bin())
        .args(["publish"])
        .arg(&undoc_pkg)
        .args(["--rehearse", "--owner-key-file"])
        .arg(&bad_key_file)
        .output()
        .expect("bad key");
    assert!(!bad_key.status.success());

    for (flag, url) in [
        ("--owner-key-file", "https://example.invalid/owner.key"),
        ("--log-key-file", "HTTP://example.invalid/log.key"),
        ("--stage-registry", "file:///tmp/remote_reg"),
    ] {
        let remote = Command::new(slime_bin())
            .args(["publish"])
            .arg(&undoc_pkg)
            .args(["--rehearse", "--offline", flag, url])
            .output()
            .expect("publish remote rejection");
        assert!(!remote.status.success(), "publish {flag} remote URL must be rejected");
        let stderr = String::from_utf8_lossy(&remote.stderr);
        assert!(
            stderr.contains("must be a local path"),
            "publish {flag} remote URL must fail offline check, got: {stderr}"
        );
    }

    let baseline_pkg = tmp.join("greeter_v0");
    write_file(
        &baseline_pkg.join("slime.toml"),
        "[package]\nname = \"greeter\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntargets = [\"native\", \"web\"]\nlicense = \"MIT\"\nslime = \">=0.0.10\"\n",
    );
    write_file(&baseline_pkg.join("README.md"), "# greeter\n\nSimple greeting helper.\n");
    write_file(
        &baseline_pkg.join("src/lib.slime"),
        "/// Returns the default greeting code.\npub fn greet(x: i32) -> i32 { x + 1 }\n",
    );

    write_file(
        &pkg.join("slime.toml"),
        "[package]\nname = \"greeter\"\nversion = \"0.1.1\"\nedition = \"0.5\"\ntargets = [\"native\", \"web\"]\nlicense = \"MIT\"\nslime = \">=0.0.10\"\n",
    );
    write_file(&pkg.join("README.md"), "# greeter\n\nSimple greeting helper.\n");
    write_file(
        &pkg.join("src/lib.slime"),
        "/// Returns the default greeting code.\npub fn greet(x: i32) -> i32 { x + 1 }\n/// Extra compatible helper.\npub fn wave() -> i32 { 2 }\n",
    );
    write_file(
        &consumer.join("slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[dependencies]\ngreeter = { path = \"../greeter_v0\" }\n",
    );
    write_file(
        &consumer.join("src/lib.slime"),
        "use greeter.greet\npub fn run() -> i32 { greet(1) }\n",
    );

    let ok = Command::new(slime_bin())
        .args(["publish"])
        .arg(&pkg)
        .args([
            "--rehearse",
            "--require-docs",
            "--require-license",
            "--require-slime-compat",
            "--target",
            "native",
            "--baseline",
        ])
        .arg(&baseline_pkg)
        .args(["--consumer"])
        .arg(&consumer)
        .args(["--stage-registry"])
        .arg(&stage)
        .args(["--owner-key-file"])
        .arg(&owner_key_file)
        .args(["--log-key-file"])
        .arg(&log_key_file)
        .args(["--offline", "--json"])
        .output()
        .expect("rehearse ok");
    assert!(
        ok.status.success(),
        "rehearse failed: stdout={} stderr={}",
        String::from_utf8_lossy(&ok.stdout),
        String::from_utf8_lossy(&ok.stderr)
    );
    let ok_json = String::from_utf8(ok.stdout).expect("utf8");
    assert!(ok_json.contains(r#""passed":true"#));
    assert!(ok_json.contains(r#""staged_release":{"log_seq":"#));

    let staged_cat = Command::new(slime_bin())
        .args(["catalog", "list", "--registry"])
        .arg(&stage)
        .args(["--offline", "--json"])
        .output()
        .expect("catalog staged");
    assert!(staged_cat.status.success());
    let cat_json = String::from_utf8(staged_cat.stdout).expect("utf8");
    assert!(cat_json.contains(r#""verified":true"#));
    assert!(cat_json.contains(r#""name":"greeter""#));

    // Existing `--dry-run` contract still passes.
    let dry = Command::new(slime_bin())
        .args(["publish"])
        .arg(&pkg)
        .args(["--dry-run", "--json"])
        .output()
        .expect("publish dry-run");
    assert!(dry.status.success());
    assert!(String::from_utf8(dry.stdout).expect("utf8").contains(r#""dry_run":true"#));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn surface_gpu_readback_and_map_read_check_and_explain_perf() {
    let tmp = temp_dir("gpu_readback");
    for (method, file_name) in [("readback", "readback.slime"), ("map_read", "map_read.slime")] {
        let ok_file = tmp.join(file_name);
        write_file(
            &ok_file,
            &format!(
                "pub fn render(buf: i32) uses {{ Gpu }} {{\n    Gpu.dispatch(1, 1, 1)\n    Gpu.{method}(buf)\n}}\npub fn main() uses {{ Gpu }} {{\n    render(0)\n}}\n"
            ),
        );
        let check_ok = Command::new(slime_bin())
            .args(["check"])
            .arg(&ok_file)
            .args(["--json"])
            .output()
            .expect("slime check ok");
        assert!(
            check_ok.status.success(),
            "Gpu.{method} should pass check with uses {{ Gpu }}: stdout={} stderr={}",
            String::from_utf8_lossy(&check_ok.stdout),
            String::from_utf8_lossy(&check_ok.stderr)
        );

        let perf = Command::new(slime_bin())
            .args(["explain", "perf"])
            .arg(&ok_file)
            .args(["--json"])
            .output()
            .expect("slime explain perf");
        assert!(
            perf.status.success(),
            "explain perf failed: stdout={} stderr={}",
            String::from_utf8_lossy(&perf.stdout),
            String::from_utf8_lossy(&perf.stderr)
        );
        let perf_json = String::from_utf8(perf.stdout).expect("utf8");
        assert!(
            perf_json.contains(r#""full_readback":true"#),
            "expected full_readback for Gpu.{method}: {perf_json}"
        );
        assert!(
            perf_json.contains(r#""line":3"#),
            "expected initiating line 3 for Gpu.{method}: {perf_json}"
        );
        assert!(
            perf_json.contains("implicit_full_readback"),
            "expected implicit_full_readback cause for Gpu.{method}: {perf_json}"
        );

        let bad_file = tmp.join(format!("no_cap_{file_name}"));
        write_file(
            &bad_file,
            &format!("pub fn render(buf: i32) {{\n    Gpu.{method}(buf)\n}}\n"),
        );
        let check_bad = Command::new(slime_bin())
            .args(["check"])
            .arg(&bad_file)
            .args(["--json"])
            .output()
            .expect("slime check missing cap");
        assert!(
            !check_bad.status.success(),
            "Gpu.{method} without uses {{ Gpu }} must fail check"
        );
        let bad_out = format!(
            "{}{}",
            String::from_utf8_lossy(&check_bad.stdout),
            String::from_utf8_lossy(&check_bad.stderr)
        );
        assert!(bad_out.contains("Gpu"), "diagnostic should mention Gpu: {bad_out}");
    }

    let _ = fs::remove_dir_all(&tmp);
}
