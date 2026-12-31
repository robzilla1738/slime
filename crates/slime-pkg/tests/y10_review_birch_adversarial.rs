//! Blind adversarial review tests for Y10 (package catalog, preflight, rehearsal & registry hardening).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use slime_pkg::{
    build_local_catalog, check_install_eligibility, encode_hex, publish_registry_package,
    rehearse_publish, revoke_registry_key, search_catalog, sha256_hex, verify_registry_log,
    yank_registry_package, AdvisoryFeed, AdvisorySeverity, CatalogOptions, CatalogQuery, Edition,
    Ed25519Keypair, RehearseOptions, SecurityAdvisory, TargetKind, ADVISORY_SCHEMA_VERSION,
};

static CTR: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = CTR.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("slime-y10-birch-{label}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn write_file(path: &Path, body: &str) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).expect("mkdir parent");
    }
    fs::write(path, body).expect("write file");
}

fn deterministic_key(seed: u8) -> Ed25519Keypair {
    Ed25519Keypair::from_seed([seed; 32])
}

#[test]
fn registry_log_hardening_rejects_uppercase_revocation_bad_keys_and_lookalikes() {
    let dir = temp_dir("reg_hard");
    let pkg = dir.join("math");
    let reg = dir.join("reg");
    write_file(
        &pkg.join("slime.toml"),
        "[package]\nname = \"math\"\nversion = \"1.0.0\"\nedition = \"0.4\"\nlicense = \"MIT\"\nslime = \">=0.0.10\"\n",
    );
    write_file(&pkg.join("src/lib.slime"), "/// Adds one.\npub fn inc(x: i32) -> i32 { x + 1i32 }\n");
    write_file(&pkg.join("README.md"), "# math\n");

    let owner = deterministic_key(11);
    let log_key = deterministic_key(22);
    publish_registry_package(&reg, &pkg, &owner, &log_key).expect("publish math");

    // 1. Revoke owner key via API, then rewrite revoke_key entry pubkey to UPPERCASE and re-chain log hash/checkpoint.
    revoke_registry_key(&reg, "math", &owner.public_key_hex(), &log_key).expect("revoke");
    let entries_path = reg.join("log/entries.jsonl");
    let raw = fs::read_to_string(&entries_path).expect("read log");
    let mut lines: Vec<String> = raw.lines().map(str::to_owned).collect();
    let last_idx = lines.len() - 1;
    let upper_pk = owner.public_key_hex().to_ascii_uppercase();
    lines[last_idx] = lines[last_idx].replace(&owner.public_key_hex(), &upper_pk);

    // Recompute hash chain + checkpoint signature + registry marker using the real log_key.
    let mut prev_hash = "0".repeat(64);
    let mut rebuilt = String::new();
    for line in &lines {
        let h_start = line.find("\"prev\":\"").expect("prev") + 8;
        let h_end = line[h_start..].find('"').expect("end") + h_start;
        let patched = format!("{}{prev_hash}{}", &line[..h_start], &line[h_end..]);
        prev_hash = sha256_hex(patched.as_bytes());
        rebuilt.push_str(&patched);
        rebuilt.push('\n');
    }
    fs::write(&entries_path, &rebuilt).expect("write log");
    let seq = lines.len() as u64;
    let log_pk = log_key.public_key_hex();
    let ckpt_msg = format!("slime-registry-log-v1\n{seq}\n{prev_hash}\n{log_pk}");
    let ckpt_sig = encode_hex(&log_key.sign(ckpt_msg.as_bytes()));
    fs::write(
        reg.join("log/checkpoint.json"),
        format!("{{\"seq\":{seq},\"head_hash\":\"{prev_hash}\",\"log_pubkey\":\"{log_pk}\",\"ed25519_sig\":\"{ckpt_sig}\"}}"),
    )
    .expect("write ckpt");
    fs::write(
        reg.join("registry.json"),
        format!("{{\"format\":\"slime-registry-v1\",\"seq\":{seq},\"head_hash\":\"{prev_hash}\",\"log_pubkey\":\"{log_pk}\"}}"),
    )
    .expect("write marker");

    // Verify catalog treats the uppercase-revoked signer key as revoked (not bypassed!).
    let cat = build_local_catalog(&CatalogOptions {
        roots: vec![pkg.clone()],
        registry: Some(reg.clone()),
        advisory_feed: None,
        compile_interfaces: false,
        host_target: TargetKind::Native,
    })
    .expect("catalog");
    let entry = cat.entries.iter().find(|e| e.name == "math").expect("math entry");
    let pre = check_install_eligibility(entry, TargetKind::Native, None, &BTreeSet::new(), false, &BTreeSet::new(), None);
    assert!(pre.owner_revoked, "uppercase-hex revoke_key must revoke lowercase signer");
    assert!(!pre.allowed);

    // 2. Owner-only look-alike (`rnath` colliding with `math`) must be rejected during log verification.
    let reg_la = dir.join("reg_la");
    publish_registry_package(&reg_la, &pkg, &owner, &log_key).expect("publish base");
    let la_entries_path = reg_la.join("log/entries.jsonl");
    let la_raw = fs::read_to_string(&la_entries_path).expect("read la");
    let mut la_lines: Vec<String> = la_raw.lines().map(str::to_owned).collect();
    let prev = sha256_hex(la_lines.last().expect("last").as_bytes());
    let la_seq = la_lines.len() as u64 + 1;
    let fake_owner = deterministic_key(33).public_key_hex();
    let owner_line = format!(
        "{{\"seq\":{la_seq},\"prev\":\"{prev}\",\"kind\":\"owner\",\"name\":\"rnath\",\"ed25519_pubkey\":\"{fake_owner}\"}}"
    );
    let la_head = sha256_hex(owner_line.as_bytes());
    la_lines.push(owner_line);
    fs::write(&la_entries_path, la_lines.join("\n") + "\n").expect("write la");
    let la_log_pk = log_key.public_key_hex();
    let la_sig = encode_hex(&log_key.sign(format!("slime-registry-log-v1\n{la_seq}\n{la_head}\n{la_log_pk}").as_bytes()));
    fs::write(
        reg_la.join("log/checkpoint.json"),
        format!("{{\"seq\":{la_seq},\"head_hash\":\"{la_head}\",\"log_pubkey\":\"{la_log_pk}\",\"ed25519_sig\":\"{la_sig}\"}}"),
    )
    .expect("write la ckpt");
    fs::write(
        reg_la.join("registry.json"),
        format!("{{\"format\":\"slime-registry-v1\",\"seq\":{la_seq},\"head_hash\":\"{la_head}\",\"log_pubkey\":\"{la_log_pk}\"}}"),
    )
    .expect("write la marker");
    let err = verify_registry_log(&reg_la).expect_err("look-alike owner must be rejected");
    assert!(err.contains("look-alike"), "unexpected error: {err}");

    // 3. Invalid-length public key in `revoke_key` must be rejected cleanly.
    let reg_bad = dir.join("reg_bad");
    publish_registry_package(&reg_bad, &pkg, &owner, &log_key).expect("publish base");
    let bad_path = reg_bad.join("log/entries.jsonl");
    let bad_raw = fs::read_to_string(&bad_path).expect("read bad");
    let mut bad_lines: Vec<String> = bad_raw.lines().map(str::to_owned).collect();
    let bprev = sha256_hex(bad_lines.last().expect("last").as_bytes());
    let bseq = bad_lines.len() as u64 + 1;
    let bad_line = format!(
        "{{\"seq\":{bseq},\"prev\":\"{bprev}\",\"kind\":\"revoke_key\",\"name\":\"math\",\"ed25519_pubkey\":\"abcd\"}}"
    );
    let bhead = sha256_hex(bad_line.as_bytes());
    bad_lines.push(bad_line);
    fs::write(&bad_path, bad_lines.join("\n") + "\n").expect("write bad");
    let b_log_pk = log_key.public_key_hex();
    let bsig = encode_hex(&log_key.sign(format!("slime-registry-log-v1\n{bseq}\n{bhead}\n{b_log_pk}").as_bytes()));
    fs::write(
        reg_bad.join("log/checkpoint.json"),
        format!("{{\"seq\":{bseq},\"head_hash\":\"{bhead}\",\"log_pubkey\":\"{b_log_pk}\",\"ed25519_sig\":\"{bsig}\"}}"),
    )
    .expect("write bad ckpt");
    fs::write(
        reg_bad.join("registry.json"),
        format!("{{\"format\":\"slime-registry-v1\",\"seq\":{bseq},\"head_hash\":\"{bhead}\",\"log_pubkey\":\"{b_log_pk}\"}}"),
    )
    .expect("write bad marker");
    assert!(verify_registry_log(&reg_bad).is_err(), "short pubkey in revoke_key must fail");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn preflight_blocks_transitive_trust_deleted_yank_advisory_symlink_and_leaks_no_paths() {
    let dir = temp_dir("preflight");
    let ws = dir.join("pkgs");
    let leaf = ws.join("leaf");
    let mid = ws.join("mid");
    let app = ws.join("app");
    let broken = ws.join("broken");
    let reg = dir.join("reg");

    write_file(
        &leaf.join("slime.toml"),
        "[package]\nname = \"leaf\"\nversion = \"1.0.0\"\nedition = \"0.4\"\nlicense = \"MIT\"\nslime = \">=0.0.10\"\ntrusted = true\ntargets = [\"native\"]\n",
    );
    write_file(&leaf.join("src/lib.slime"), "/// Fetch.\npub fn fetch() -> i32 uses { Net } { 1i32 }\n");
    write_file(&leaf.join("README.md"), "# leaf\n");

    write_file(
        &mid.join("slime.toml"),
        "[package]\nname = \"mid\"\nversion = \"1.0.0\"\nedition = \"0.4\"\nlicense = \"Apache-2.0\"\nslime = \">=0.0.10\"\ntargets = [\"native\", \"web\"]\n[dependencies]\nleaf = { path = \"../leaf\" }\n",
    );
    write_file(&mid.join("src/lib.slime"), "/// Wrap.\npub fn wrap() -> i32 { 2i32 }\n");

    write_file(
        &app.join("slime.toml"),
        "[package]\nname = \"app\"\nversion = \"1.0.0\"\nedition = \"0.5\"\nlicense = \"MIT\"\nslime = \">=0.0.10\"\ntargets = [\"native\"]\n[dependencies]\nmid = { path = \"../mid\" }\n",
    );
    write_file(&app.join("src/lib.slime"), "/// Run.\npub fn run_op() -> i32 { 3i32 }\n");

    write_file(&broken.join("slime.toml"), "this is = [not valid toml\n");

    let owner = deterministic_key(44);
    let log_key = deterministic_key(55);
    publish_registry_package(&reg, &app, &owner, &log_key).expect("publish app");
    yank_registry_package(&reg, "app", &"1.0.0".parse().expect("semver"), &owner, &log_key).expect("yank app");
    // Delete `.yanked` marker on disk: signed log must still block install!
    for entry in fs::read_dir(reg.join("content")).into_iter().flatten().flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("yanked") {
            let _ = fs::remove_file(p);
        }
    }

    let feed = AdvisoryFeed {
        schema_version: ADVISORY_SCHEMA_VERSION,
        seq: 1,
        generated_at: "2026-12-31T00:00:00Z".into(),
        feed_sha256: "0".repeat(64),
        verified_pubkey: None,
        advisories: vec![SecurityAdvisory {
            id: "SLIME-SA-9999".into(),
            package: "app".into(),
            severity: AdvisorySeverity::High,
            title: "test high advisory".into(),
            affected: ">=1.0.0".into(),
            fixed: Some("1.0.1".into()),
            status: "open".into(),
            summary: "test high advisory".into(),
            regression_test: None,
        }],
    };

    let cat1 = build_local_catalog(&CatalogOptions {
        roots: vec![ws.clone()],
        registry: Some(reg),
        advisory_feed: Some(feed),
        compile_interfaces: false,
        host_target: TargetKind::Native,
    })
    .expect("cat1");
    let cat2 = build_local_catalog(&CatalogOptions {
        roots: vec![ws.clone()],
        registry: None,
        advisory_feed: None,
        compile_interfaces: false,
        host_target: TargetKind::Native,
    })
    .expect("cat2");
    assert_eq!(cat1.failures.len(), 1, "broken manifest must appear honestly in failures");
    let json = cat1.to_json();
    let abs_str = dir.to_string_lossy();
    assert!(!json.contains(abs_str.as_ref()), "catalog JSON leaked host path: {json}");
    assert_eq!(cat2.to_json(), build_local_catalog(&CatalogOptions {
        roots: vec![ws.clone()],
        registry: None,
        advisory_feed: None,
        compile_interfaces: false,
        host_target: TargetKind::Native,
    }).expect("cat2b").to_json(), "catalog JSON must be deterministic");

    let app_entry = cat1.entries.iter().find(|e| e.name == "app").expect("app");
    let pre = check_install_eligibility(
        app_entry,
        TargetKind::Web,
        None,
        &BTreeSet::new(),
        false,
        &BTreeSet::new(),
        None,
    );
    assert!(!pre.allowed);
    assert!(!pre.supported_target, "app does not support wasm");
    assert!(pre.yanked, "deleted .yanked file must not clear signed yank");
    assert_eq!(pre.blocking_advisories, vec!["SLIME-SA-9999"]);
    assert!(pre.requires_trusted.contains(&"leaf".to_owned()), "transitive trusted must propagate: {:?}", pre.requires_trusted);
    assert!(pre.missing_capabilities.contains_key("Net"), "transitive Net cap missing: {:?}", pre.missing_capabilities);
    assert_eq!(pre.missing_capabilities["Net"], vec!["app", "mid", "leaf"]);

    // Search filters: edition, license, exclude_yanked, exclude_blocking_advisories.
    let hits_ed = search_catalog(
        &cat1,
        &CatalogQuery {
            edition: Some(Edition::V05),
            ..Default::default()
        },
    );
    assert_eq!(hits_ed.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), vec!["app"]);
    let hits_clean = search_catalog(
        &cat1,
        &CatalogQuery {
            exclude_yanked: true,
            exclude_blocking_advisories: true,
            license: Some("Apache-2.0".into()),
            ..Default::default()
        },
    );
    assert_eq!(hits_clean.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), vec!["mid"]);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rehearse_publish_blocks_docs_symlink_and_never_stages_blocked_packages() {
    let dir = temp_dir("rehearse");
    let pkg = dir.join("good");
    let stage = dir.join("stage_reg");
    write_file(
        &pkg.join("slime.toml"),
        "[package]\nname = \"good\"\nversion = \"1.0.0\"\nedition = \"0.4\"\nlicense = \"MIT\"\nslime = \">=0.0.10\"\n",
    );
    write_file(&pkg.join("src/lib.slime"), "pub fn undoc(x: i32) -> i32 { x }\n");
    let owner = deterministic_key(66);
    let log_key = deterministic_key(77);

    // 1. Undocumented + missing README must block and leave staging registry untouched.
    let blocked = rehearse_publish(&RehearseOptions {
        package_dir: pkg.clone(),
        baseline_dir: None,
        consumers: Vec::new(),
        target: TargetKind::Native,
        stage_registry_dir: Some(stage.clone()),
        owner_key: Some(owner.clone()),
        log_key: Some(log_key.clone()),
        require_docs: true,
        require_license: true,
        require_slime_compat: true,
    })
    .expect("rehearse blocked");
    assert!(!blocked.passed);
    assert!(blocked.staged_release.is_none());
    assert!(!stage.exists(), "blocked rehearsal must not create/write staging registry");

    // 2. Adding symlink must block even with full docs.
    write_file(&pkg.join("README.md"), "# good\n");
    write_file(&pkg.join("src/lib.slime"), "/// Identity.\npub fn undoc(x: i32) -> i32 { x }\n");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(pkg.join("README.md"), pkg.join("evil_link")).expect("symlink");
        let sym_rep = rehearse_publish(&RehearseOptions {
            package_dir: pkg.clone(),
            baseline_dir: None,
            consumers: Vec::new(),
            target: TargetKind::Native,
            stage_registry_dir: Some(stage.clone()),
            owner_key: Some(owner.clone()),
            log_key: Some(log_key.clone()),
            require_docs: true,
            require_license: true,
            require_slime_compat: true,
        })
        .expect("rehearse symlink");
        assert!(!sym_rep.passed);
        assert!(sym_rep.staged_release.is_none());
        assert!(!stage.exists());
        fs::remove_file(pkg.join("evil_link")).expect("rm symlink");
    }

    // 3. Clean documented package passes and stages cleanly.
    let ok = rehearse_publish(&RehearseOptions {
        package_dir: pkg,
        baseline_dir: None,
        consumers: Vec::new(),
        target: TargetKind::Native,
        stage_registry_dir: Some(stage.clone()),
        owner_key: Some(owner),
        log_key: Some(log_key),
        require_docs: true,
        require_license: true,
        require_slime_compat: true,
    })
    .expect("rehearse clean");
    assert!(ok.passed, "expected pass, blockers: {:?}", ok.blockers);
    assert!(ok.staged_release.is_some());
    assert!(verify_registry_log(&stage).is_ok());

    let _ = fs::remove_dir_all(&dir);
}
