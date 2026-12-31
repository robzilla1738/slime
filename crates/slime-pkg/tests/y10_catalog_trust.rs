//! Y10 acceptance and adversarial tests: searchable local package catalog,
//! install preflight (unsupported host, yanks, revocations, advisories, transitive grants),
//! author publication rehearsal (docs, consumer compatibility, local staging),
//! raised-bar registry attacks (including uppercase revocation & owner-only look-alikes),
//! and real repository ecosystem indexing.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use slime_pkg::{
    add_package, build_local_catalog, check_install_eligibility, encode_hex, hash_package_dir,
    mirror_registry, parse_advisory_feed, publish_registry_package, rehearse_publish,
    revoke_registry_key, search_catalog, sha256_hex, verify_registry_log, yank_registry_package,
    AddRequest, CatalogOptions, CatalogQuery, Ed25519Keypair, Edition, ExampleKind,
    RehearseOptions, TargetKind,
};

fn temp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime_y10_{label}_{}_{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, text).expect("write file");
}

fn write_pkg(dir: &Path, manifest: &str, lib_src: &str) {
    write(&dir.join("slime.toml"), manifest);
    write(&dir.join("src/lib.slime"), lib_src);
}

#[test]
fn catalog_indexes_symbols_docs_examples_deps_sizes_and_failures_honestly() {
    let root = temp_dir("index");

    write_pkg(
        &root.join("leaf_net"),
        "[package]\nname = \"leaf_net\"\nversion = \"1.2.0\"\nedition = \"0.5\"\ntargets = [\"native\"]\nlicense = \"MIT\"\nslime = \">=0.0.10\"\nhost_tools = [\"curl\"]\n",
        "//! Low-level HTTP fetcher.\n\n/// Fetch a remote payload over the network.\n@no_alloc\npub fn fetch_payload(url: str) -> i32 uses { Net } {\n    1\n}\n\nfn private_helper() -> i32 { 0 }\n",
    );
    write(
        &root.join("leaf_net/README.md"),
        "# leaf_net\n\nDownload HTTP payloads safely with explicit Net capability.\n",
    );
    write(
        &root.join("leaf_net/examples/demo.slime"),
        "pub fn main() -> i32 { 0 }\n",
    );

    write_pkg(
        &root.join("mid_client"),
        "[package]\nname = \"mid_client\"\nversion = \"0.3.0\"\nedition = \"0.5\"\n[dependencies]\nleaf_net = { path = \"../leaf_net\", capabilities = [\"Net\"], allow_host_tools = [\"curl\"] }\n",
        "pub fn call_leaf() -> i32 { 1 }\n",
    );

    write_pkg(
        &root.join("app_top"),
        "[package]\nname = \"app_top\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[dependencies]\nmid_client = { path = \"../mid_client\", capabilities = [\"Net\"], allow_host_tools = [\"curl\"] }\n",
        "pub fn run_app() -> i32 { 2 }\n",
    );

    write_pkg(
        &root.join("web_only"),
        "[package]\nname = \"web_only\"\nversion = \"0.2.0\"\nedition = \"0.4\"\ntargets = [\"web\"]\nlicense = \"Apache-2.0\"\n",
        "/// Render a crisp vector badge in the browser.\npub fn render_badge() -> i32 { 7 }\n\ntest \"badge returns seven\" {\n    assert render_badge() == 7\n}\n",
    );

    // Excluded fixture under /tests/
    write_pkg(
        &root.join("leaf_net/tests/fixture"),
        "[package]\nname = \"fixture\"\nversion = \"0.0.1\"\n",
        "pub fn ignored() -> i32 { 0 }\n",
    );

    // Broken package must appear in `failures`, never silently dropped.
    write(&root.join("broken_pkg/slime.toml"), "[package\nnot valid toml");

    let opts = CatalogOptions {
        roots: vec![root.clone()],
        ..Default::default()
    };
    let cat1 = build_local_catalog(&opts).expect("catalog 1");
    let cat2 = build_local_catalog(&opts).expect("catalog 2");

    assert_eq!(cat1.excluded_fixtures, vec!["leaf_net/tests/fixture/slime.toml"]);
    assert_eq!(cat1.failures.len(), 1, "broken package must be reported: {:?}", cat1.failures);
    assert_eq!(cat1.failures[0].rel_path, "broken_pkg");
    assert_eq!(cat1.entries.len(), 4);

    let json1 = cat1.to_json();
    let json2 = cat2.to_json();
    assert_eq!(json1, json2, "catalog JSON must be deterministic");
    assert!(
        !json1.contains(&root.display().to_string()),
        "catalog JSON must not leak host absolute paths"
    );

    let leaf = cat1.entries.iter().find(|e| e.name == "leaf_net").expect("leaf_net");
    assert_eq!(leaf.targets, vec![TargetKind::Native]);
    assert_eq!(leaf.license.as_deref(), Some("MIT"));
    assert_eq!(leaf.slime_requirement.as_deref(), Some(">=0.0.10"));
    assert!(leaf.maintenance.has_readme);
    assert_eq!(
        leaf.maintenance.readme_summary.as_deref(),
        Some("Download HTTP payloads safely with explicit Net capability.")
    );
    assert!(leaf.symbols.iter().any(|s| s.name == "fetch_payload" && s.no_alloc));
    assert!(!leaf.symbols.iter().any(|s| s.name == "private_helper"));
    assert!(leaf.examples.iter().any(|x| x.name == "demo" && x.kind == ExampleKind::ExampleFile));
    assert!(leaf.size.source_bytes > 0 && leaf.size.non_blank_loc > 0);

    // Missing metadata stays absent (never fabricated).
    let mid = cat1.entries.iter().find(|e| e.name == "mid_client").expect("mid_client");
    assert_eq!(mid.license, None);
    assert_eq!(mid.slime_requirement, None);
    assert!(!mid.maintenance.has_readme);

    // Transitive dependency & grant provenance path.
    let top = cat1.entries.iter().find(|e| e.name == "app_top").expect("app_top");
    assert_eq!(top.transitive_deps, vec!["leaf_net", "mid_client"]);
    assert_eq!(top.transitive_capabilities, vec!["Net"]);
    assert_eq!(top.transitive_host_tools, vec!["curl"]);
    assert_eq!(
        top.grant_paths.get("cap:Net").map(Vec::as_slice),
        Some(["app_top".to_owned(), "mid_client".to_owned(), "leaf_net".to_owned()].as_slice())
    );
    assert_eq!(
        top.grant_paths.get("host_tool:curl").map(Vec::as_slice),
        Some(["app_top".to_owned(), "mid_client".to_owned(), "leaf_net".to_owned()].as_slice())
    );

    let web = cat1.entries.iter().find(|e| e.name == "web_only").expect("web_only");
    assert_eq!(web.maintenance.test_count, 1);
    assert!(web.is_grant_free());
    assert!(!web.supports_target(TargetKind::Native));
    assert!(web.supports_target(TargetKind::Web));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn search_and_install_preflight_enforce_target_grants_yanks_revocations_and_advisories() {
    let base = temp_dir("preflight");
    let reg = base.join("registry");
    let root = base.join("pkgs");

    let owner = Ed25519Keypair::from_seed([11u8; 32]);
    let log_key = Ed25519Keypair::from_seed([12u8; 32]);

    write_pkg(
        &root.join("alpha"),
        "[package]\nname = \"alpha\"\nversion = \"1.0.0\"\nedition = \"0.5\"\ntargets = [\"native\"]\nlicense = \"MIT\"\nhost_tools = [\"protoc\"]\n",
        "/// Compute checksum digest.\npub fn checksum(x: i32) -> i32 uses { Net } { x }\n",
    );
    write_pkg(
        &root.join("beta"),
        "[package]\nname = \"beta\"\nversion = \"1.0.0\"\nedition = \"0.4\"\ntargets = [\"web\"]\nlicense = \"Apache-2.0\"\n",
        "/// Compute checksum in browser.\npub fn browser_checksum(x: i32) -> i32 { x }\n",
    );
    write_pkg(
        &root.join("trusted_ffi"),
        "[package]\nname = \"trusted_ffi\"\nversion = \"1.0.0\"\nedition = \"0.5\"\ntrusted = true\nlinks = [\"ssl\"]\n",
        "pub fn native_wrap() -> i32 { 0 }\n",
    );

    publish_registry_package(&reg, &root.join("alpha"), &owner, &log_key).expect("publish alpha");
    publish_registry_package(&reg, &root.join("beta"), &owner, &log_key).expect("publish beta");
    publish_registry_package(&reg, &root.join("trusted_ffi"), &owner, &log_key).expect("publish ffi");

    // Signed yank of alpha@1.0.0, then delete convenience .yanked marker to prove log stays authoritative.
    yank_registry_package(&reg, "alpha", &"1.0.0".parse().expect("ver"), &owner, &log_key)
        .expect("yank alpha");
    let _ = fs::remove_file(reg.join("index/alpha@1.0.0.yanked"));

    // Advisory flagging beta@1.0.0 as critical.
    let feed_json = br#"{
  "schema_version": 1,
  "seq": 1,
  "generated_at": "2026-12-31T00:00:00Z",
  "advisories": [
    {
      "id": "SLIME-SA-2026-9999",
      "package": "beta",
      "severity": "critical",
      "title": "Test critical issue",
      "affected": "=1.0.0",
      "fixed": "1.0.1",
      "status": "fixed",
      "summary": "Synthetic test advisory"
    }
  ]
}"#;
    let feed = parse_advisory_feed(feed_json).expect("parse advisory");

    let catalog = build_local_catalog(&CatalogOptions {
        roots: vec![root.clone()],
        registry: Some(reg.clone()),
        advisory_feed: Some(feed),
        ..Default::default()
    })
    .expect("build catalog");

    // Search by intended operation across docs.
    let all_hits = search_catalog(
        &catalog,
        &CatalogQuery {
            text: "checksum".to_owned(),
            ..Default::default()
        },
    );
    assert_eq!(all_hits.len(), 2);
    assert_eq!(all_hits[0].name, "alpha", "tie-break must be lexicographical");
    assert_eq!(all_hits[1].name, "beta");

    let v05_hits = search_catalog(
        &catalog,
        &CatalogQuery {
            text: "checksum".to_owned(),
            edition: Some(Edition::V05),
            ..Default::default()
        },
    );
    assert_eq!(v05_hits.len(), 1);
    assert_eq!(v05_hits[0].name, "alpha");

    let clean_hits = search_catalog(
        &catalog,
        &CatalogQuery {
            text: "checksum".to_owned(),
            target: Some(TargetKind::Web),
            exclude_yanked: true,
            exclude_blocking_advisories: true,
            ..Default::default()
        },
    );
    assert!(clean_hits.is_empty(), "yanked alpha (native-only) and advisory-blocked beta must both be excluded");

    let alpha = catalog.entries.iter().find(|e| e.name == "alpha").expect("alpha");
    let pre_alpha = check_install_eligibility(
        alpha,
        TargetKind::Web,
        None,
        &BTreeSet::new(),
        false,
        &BTreeSet::new(),
        None,
    );
    assert!(!pre_alpha.allowed);
    assert!(!pre_alpha.supported_target);
    assert!(pre_alpha.yanked, "signed yank must stay visible after .yanked deletion");
    assert!(pre_alpha.missing_capabilities.contains_key("Net"));
    assert!(pre_alpha.missing_host_tools.contains_key("protoc"));

    let beta = catalog.entries.iter().find(|e| e.name == "beta").expect("beta");
    let pre_beta = check_install_eligibility(
        beta,
        TargetKind::Web,
        None,
        &BTreeSet::new(),
        false,
        &BTreeSet::new(),
        None,
    );
    assert!(!pre_beta.allowed);
    assert_eq!(pre_beta.blocking_advisories, vec!["SLIME-SA-2026-9999"]);

    let ffi = catalog.entries.iter().find(|e| e.name == "trusted_ffi").expect("trusted_ffi");
    let pre_ffi_denied = check_install_eligibility(
        ffi,
        TargetKind::Native,
        None,
        &BTreeSet::new(),
        false,
        &BTreeSet::new(),
        Some(&BTreeSet::new()),
    );
    assert!(!pre_ffi_denied.allowed);
    assert!(pre_ffi_denied.requires_trusted.contains(&"trusted_ffi".to_owned()));
    assert!(pre_ffi_denied.missing_links.contains_key("ssl"));

    let allowed_links: BTreeSet<String> = ["ssl".to_owned()].into_iter().collect();
    let pre_ffi_ok = check_install_eligibility(
        ffi,
        TargetKind::Native,
        None,
        &BTreeSet::new(),
        true,
        &BTreeSet::new(),
        Some(&allowed_links),
    );
    assert!(pre_ffi_ok.allowed, "unexpected denials: {:?}", pre_ffi_ok.reasons);

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn registry_blocks_uppercase_revocation_bypass_owner_lookalike_and_serves_mirror_offline() {
    let base = temp_dir("reg_attacks");
    let reg = base.join("reg");
    let mirror = base.join("mirror");
    let math_v1 = base.join("math_v1");
    let math_v2 = base.join("math_v2");
    write_pkg(
        &math_v1,
        "[package]\nname = \"math\"\nversion = \"1.0.0\"\n",
        "pub fn val() -> i32 { 42 }\n",
    );
    write_pkg(
        &math_v2,
        "[package]\nname = \"math\"\nversion = \"2.0.0\"\n",
        "pub fn val() -> i32 { 43 }\n",
    );

    let owner = Ed25519Keypair::from_seed([21u8; 32]);
    let log_key = Ed25519Keypair::from_seed([22u8; 32]);
    publish_registry_package(&reg, &math_v1, &owner, &log_key).expect("publish math v1");

    // 1. Offline mirror keeps working after original registry is deleted.
    mirror_registry(&reg, &mirror).expect("mirror");
    let saved_reg = base.join("reg_copy");
    fs::rename(&reg, &saved_reg).expect("simulate registry down by moving it away");
    let app = base.join("app");
    write_pkg(
        &app,
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n",
        "",
    );
    write(&app.join("src/main.slime"), "use math.val\npub fn main() -> i32 { val() }\n");
    let installed = add_package(
        &app,
        &AddRequest::Registry {
            registry: mirror.clone(),
            name: "math".to_owned(),
            version: "1.0.0".parse().expect("ver"),
            trusted_pubkey_hex: Some(owner.public_key_hex()),
        },
        TargetKind::Native,
    )
    .expect("install from mirror while primary is down");
    assert_eq!(installed.sha256, hash_package_dir(&math_v1).expect("hash"));
    let mirror_cat = build_local_catalog(&CatalogOptions {
        registry: Some(mirror.clone()),
        ..Default::default()
    })
    .expect("catalog from mirror");
    assert_eq!(mirror_cat.entries.len(), 1);
    assert!(mirror_cat.registry_status.as_ref().is_some_and(|s| s.verified));

    // 2. Uppercase-hex revocation bypass attack on log verification.
    let reg_rev = base.join("reg_rev");
    mirror_registry(&saved_reg, &reg_rev).expect("copy for revocation attack");
    let log_path = reg_rev.join("log/entries.jsonl");
    let mut lines: Vec<String> = fs::read_to_string(&log_path)
        .expect("read log")
        .lines()
        .map(str::to_owned)
        .collect();
    let mut prev = sha256_hex(lines.last().expect("last").as_bytes());
    let mut seq = lines.len() as u64;
    let upper_pk = owner.public_key_hex().to_ascii_uppercase();
    seq += 1;
    let rev_line = format!(
        r#"{{"seq":{seq},"prev":"{prev}","kind":"revoke_key","name":"math","ed25519_pubkey":"{upper_pk}"}}"#
    );
    prev = sha256_hex(rev_line.as_bytes());
    lines.push(rev_line);
    seq += 1;
    let sha2 = hash_package_dir(&math_v2).expect("sha2");
    let sig2 = owner.sign_package("math", "2.0.0", &sha2);
    let lower_pk = owner.public_key_hex();
    let rel_line = format!(
        r#"{{"seq":{seq},"prev":"{prev}","kind":"release","name":"math","version":"2.0.0","sha256":"{sha2}","path":"content/sha256/{sha2}","ed25519_pubkey":"{lower_pk}","ed25519_sig":"{sig2}"}}"#
    );
    let head = sha256_hex(rel_line.as_bytes());
    lines.push(rel_line);
    fs::write(&log_path, format!("{}\n", lines.join("\n"))).expect("write crafted log");
    let cp_sig = encode_hex(&log_key.sign(format!("slime-registry-log-v1\n{seq}\n{head}\n{}", log_key.public_key_hex()).as_bytes()));
    write(
        &reg_rev.join("log/checkpoint.json"),
        &format!(r#"{{"seq":{seq},"head_hash":"{head}","log_pubkey":"{}","ed25519_sig":"{cp_sig}"}}"#, log_key.public_key_hex()),
    );
    write(
        &reg_rev.join("registry.json"),
        &format!(r#"{{"format":"slime-registry-v1","seq":{seq},"head_hash":"{head}","log_pubkey":"{}"}}"#, log_key.public_key_hex()),
    );
    let rev_err = verify_registry_log(&reg_rev)
        .expect_err("uppercase revoke_key must still block lowercase release");
    assert!(rev_err.contains("revoked"), "unexpected error: {rev_err}");

    // 3. Owner-only look-alike name collision (no index file yet).
    let reg_look = base.join("reg_look");
    mirror_registry(&saved_reg, &reg_look).expect("copy for owner lookalike attack");
    let look_log = reg_look.join("log/entries.jsonl");
    let mut llines: Vec<String> = fs::read_to_string(&look_log)
        .expect("read log")
        .lines()
        .map(str::to_owned)
        .collect();
    let lprev = sha256_hex(llines.last().expect("last").as_bytes());
    let lseq = llines.len() as u64 + 1;
    let look_line = format!(
        r#"{{"seq":{lseq},"prev":"{lprev}","kind":"owner","name":"rnath","ed25519_pubkey":"{lower_pk}"}}"#
    );
    let lhead = sha256_hex(look_line.as_bytes());
    llines.push(look_line);
    fs::write(&look_log, format!("{}\n", llines.join("\n"))).expect("write look log");
    let lsig = encode_hex(&log_key.sign(format!("slime-registry-log-v1\n{lseq}\n{lhead}\n{}", log_key.public_key_hex()).as_bytes()));
    write(
        &reg_look.join("log/checkpoint.json"),
        &format!(r#"{{"seq":{lseq},"head_hash":"{lhead}","log_pubkey":"{}","ed25519_sig":"{lsig}"}}"#, log_key.public_key_hex()),
    );
    write(
        &reg_look.join("registry.json"),
        &format!(r#"{{"format":"slime-registry-v1","seq":{lseq},"head_hash":"{lhead}","log_pubkey":"{}"}}"#, log_key.public_key_hex()),
    );
    let look_err = verify_registry_log(&reg_look)
        .expect_err("owner-only look-alike `rnath` vs `math` must fail log verification");
    assert!(look_err.contains("look-alike"), "unexpected error: {look_err}");

    // Normal revocation API still succeeds cleanly.
    revoke_registry_key(&saved_reg, "math", &owner.public_key_hex(), &log_key)
        .expect("revoke via API");
    verify_registry_log(&saved_reg).expect("historical release stays valid after revocation");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn rehearse_publish_checks_docs_consumers_and_stages_verified_release() {
    let base = temp_dir("rehearse");
    let v1 = base.join("calc_v1");
    let v2_ok = base.join("calc_v2_ok");
    let v2_break = base.join("calc_v2_break");
    let consumer = base.join("consumer");
    let stage = base.join("stage_reg");

    write_pkg(
        &v1,
        "[package]\nname = \"calc\"\nversion = \"1.0.0\"\nedition = \"0.5\"\nlicense = \"MIT\"\nslime = \">=0.0.10\"\n",
        "/// Add two integers.\npub fn add(a: i32, b: i32) -> i32 { a + b }\n",
    );
    write(&v1.join("README.md"), "# calc\n\nSimple arithmetic library.\n");

    write_pkg(
        &v2_ok,
        "[package]\nname = \"calc\"\nversion = \"1.1.0\"\nedition = \"0.5\"\nlicense = \"MIT\"\nslime = \">=0.0.10\"\n",
        "/// Add two integers.\npub fn add(a: i32, b: i32) -> i32 { a + b }\n\n/// Double an integer.\npub fn double(a: i32) -> i32 { a * 2 }\n",
    );
    write(&v2_ok.join("README.md"), "# calc\n\nSimple arithmetic library.\n");

    write_pkg(
        &v2_break,
        "[package]\nname = \"calc\"\nversion = \"2.0.0\"\nedition = \"0.5\"\nlicense = \"MIT\"\nslime = \">=0.0.10\"\n",
        "pub fn add(a: i32) -> i32 { a }\n",
    );

    write_pkg(
        &consumer,
        "[package]\nname = \"consumer\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[dependencies]\ncalc = { path = \"../calc_v1\" }\n",
        "use calc.add\npub fn compute() -> i32 { add(2, 3) }\n",
    );

    let owner = Ed25519Keypair::from_seed([31u8; 32]);
    let log_key = Ed25519Keypair::from_seed([32u8; 32]);

    let ok_rep = rehearse_publish(&RehearseOptions {
        package_dir: v2_ok,
        baseline_dir: Some(v1.clone()),
        consumers: vec![consumer.clone()],
        target: TargetKind::Native,
        stage_registry_dir: Some(stage.clone()),
        owner_key: Some(Ed25519Keypair::from_seed([31u8; 32])),
        log_key: Some(Ed25519Keypair::from_seed([32u8; 32])),
        require_docs: true,
        require_license: true,
        require_slime_compat: true,
    })
    .expect("rehearse compatible upgrade");
    assert!(ok_rep.passed, "expected pass, got blockers: {:?}", ok_rep.blockers);
    assert!(ok_rep.staged_release.is_some());
    assert!(ok_rep.to_json().contains("\"passed\":true"));
    verify_registry_log(&stage).expect("staged registry verifies");

    let bad_rep = rehearse_publish(&RehearseOptions {
        package_dir: v2_break,
        baseline_dir: Some(v1),
        consumers: vec![consumer],
        target: TargetKind::Native,
        stage_registry_dir: Some(base.join("stage_blocked")),
        owner_key: Some(owner),
        log_key: Some(log_key),
        require_docs: true,
        require_license: true,
        require_slime_compat: true,
    })
    .expect("rehearse breaking upgrade");
    assert!(!bad_rep.passed);
    assert!(bad_rep.breaking);
    assert!(!bad_rep.consumer_failures.is_empty());
    assert!(!bad_rep.docs.has_readme);
    assert_eq!(bad_rep.docs.missing_docs, vec!["add"]);
    assert!(bad_rep.staged_release.is_none());
    assert!(!base.join("stage_blocked").exists(), "blocked rehearsal must not stage");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn real_repo_packages_catalog_is_deterministic_and_searchable() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let packages_dir = repo_root.join("packages");
    let opts = CatalogOptions {
        roots: vec![packages_dir],
        ..Default::default()
    };
    let cat1 = build_local_catalog(&opts).expect("build repo catalog 1");
    let cat2 = build_local_catalog(&opts).expect("build repo catalog 2");
    assert!(
        cat1.failures.is_empty(),
        "real packages failed catalog scan: {:?}",
        cat1.failures
    );
    assert!(cat1.entries.len() >= 55, "expected >= 55 packages, got {}", cat1.entries.len());
    assert_eq!(cat1.to_json(), cat2.to_json(), "repo catalog JSON must be byte-identical");
    assert!(
        !cat1.to_json().contains(&repo_root.display().to_string()),
        "repo catalog JSON must not leak host repo path"
    );

    for needle in ["base32", "cidr", "bloom", "sqlite"] {
        let hits = search_catalog(
            &cat1,
            &CatalogQuery {
                text: needle.to_owned(),
                ..Default::default()
            },
        );
        assert!(!hits.is_empty(), "expected search hit for `{needle}`");
    }
}
