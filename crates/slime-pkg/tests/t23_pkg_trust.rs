//! T23 Phase A verification: RFC 8032 Ed25519 signatures, pinned Git & signed static registry
//! `add_package`, Trust Cards, capability/`trusted` sandbox enforcement, and upgrade breakage.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_pkg::{
    add_package, compare_upgrade, compile_package, compute_trust_card, decode_hex_exact,
    ed25519_verify, encode_hex, hash_package_dir, sha512, AddRequest, CompilePkgOptions,
    Ed25519Keypair, Lockfile, TargetKind,
};

fn tmp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_t23_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn manifest_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn write_pkg(dir: &Path, name: &str, version: &str, extra_manifest: &str, src: &str) {
    fs::create_dir_all(dir).expect("create pkg dir");
    fs::write(
        dir.join("slime.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\n{extra_manifest}\n"),
    )
    .expect("write slime.toml");
    fs::write(dir.join("lib.slime"), src).expect("write lib.slime");
}

#[test]
fn sha512_and_rfc8032_ed25519_vectors_and_tamper_rejection() {
    assert_eq!(
        encode_hex(&sha512(b"")),
        "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e"
    );
    assert_eq!(
        encode_hex(&sha512(b"abc")),
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
    );

    let vectors: [(&str, &str, &str, &str); 3] = [
        (
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            "",
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        ),
        (
            "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
            "72",
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
        ),
        (
            "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
            "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
            "af82",
            "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
        ),
    ];

    for (seed_hex, pk_hex, msg_hex, sig_hex) in vectors {
        let seed = decode_hex_exact::<32>(seed_hex).expect("seed");
        let expected_pk = decode_hex_exact::<32>(pk_hex).expect("pubkey");
        let expected_sig = decode_hex_exact::<64>(sig_hex).expect("sig");
        let msg = if msg_hex.is_empty() {
            Vec::new()
        } else {
            (0..msg_hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&msg_hex[i..i + 2], 16).expect("hex byte"))
                .collect()
        };

        let kp = Ed25519Keypair::from_seed(seed);
        assert_eq!(kp.public_key(), expected_pk, "pubkey mismatch for seed {seed_hex}");
        let sig = kp.sign(&msg);
        assert_eq!(encode_hex(&sig), sig_hex, "sig mismatch for seed {seed_hex}");
        assert!(ed25519_verify(&expected_pk, &msg, &expected_sig));

        // Tampered message, tampered signature byte, and wrong public key must all fail.
        let mut bad_msg = msg.clone();
        bad_msg.push(0x01);
        assert!(!ed25519_verify(&expected_pk, &bad_msg, &expected_sig));

        let mut bad_sig = expected_sig;
        bad_sig[0] ^= 0x01;
        assert!(!ed25519_verify(&expected_pk, &msg, &bad_sig));

        let mut bad_pk = expected_pk;
        bad_pk[0] ^= 0x01;
        assert!(!ed25519_verify(&bad_pk, &msg, &expected_sig));
    }

    // Non-canonical S >= L must be rejected even if the curve equation were otherwise manipulated.
    let kp = Ed25519Keypair::from_seed([7u8; 32]);
    let mut sig = kp.sign(b"hello");
    sig[32..].copy_from_slice(&[0xff; 32]);
    assert!(!ed25519_verify(&kp.public_key(), b"hello", &sig));

    // Identity / small-order public key with (R=O, S=0) must be rejected.
    let mut id_pt = [0u8; 32];
    id_pt[0] = 1;
    let mut zero_sig = [0u8; 64];
    zero_sig[0] = 1;
    assert!(!ed25519_verify(&id_pt, b"hello", &zero_sig));
}

#[test]
fn add_package_from_pinned_git_repo_and_signed_static_registry() {
    let base = tmp_dir("add_pkg");
    let git_repo = base.join("csv_git");
    write_pkg(
        &git_repo,
        "csv_git",
        "0.2.0",
        "",
        "pub fn count_cols() -> i32 { 3 }\ntest \"id\" (forall x: i32) { assert x == x }\n",
    );
    let run_git = |args: &[&str]| -> String {
        let out = Command::new("git")
            .current_dir(&git_repo)
            .args(args)
            .output()
            .expect("git");
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    run_git(&["init"]);
    run_git(&["config", "user.email", "ci@slime.dev"]);
    run_git(&["config", "user.name", "Slime CI"]);
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "init"]);
    let rev = run_git(&["rev-parse", "HEAD"]);

    // Advance the repo with a second commit to prove pinning uses `rev`, not HEAD.
    fs::write(git_repo.join("lib.slime"), "pub fn count_cols() -> i32 { 99 }\n").expect("update");
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "later"]);

    // Build a static signed index registry with `math_reg@1.0.0`.
    let registry = base.join("registry");
    let reg_pkg = registry.join("packages/math_reg-1.0.0");
    write_pkg(&reg_pkg, "math_reg", "1.0.0", "", "pub fn double(x: i32) -> i32 { x + x }\n");
    let reg_digest = hash_package_dir(&reg_pkg).expect("hash");
    let kp = Ed25519Keypair::from_seed([42u8; 32]);
    let pk_hex = kp.public_key_hex();
    let sig_hex = kp.sign_package("math_reg", "1.0.0", &reg_digest);
    fs::create_dir_all(registry.join("index")).expect("index dir");
    fs::write(
        registry.join("index/math_reg.json"),
        format!(
            r#"{{"name":"math_reg","versions":[{{"version":"1.0.0","path":"packages/math_reg-1.0.0","sha256":"{reg_digest}","ed25519_pubkey":"{pk_hex}","ed25519_sig":"{sig_hex}"}}]}}"#
        ),
    )
    .expect("write index");

    let app = base.join("app");
    write_pkg(
        &app,
        "app",
        "0.1.0",
        "",
        "use csv_git.count_cols\nuse math_reg.double\npub fn main() -> i32 { double(count_cols()) }\n",
    );

    let git_res = add_package(
        &app,
        &AddRequest::Git {
            url: git_repo.display().to_string(),
            rev: rev.clone(),
            ed25519_pubkey: None,
            ed25519_sig: None,
        },
        TargetKind::Native,
    )
    .expect("git add");
    assert_eq!(git_res.git_rev.as_deref(), Some(rev.as_str()));
    assert_eq!(git_res.trust_card.forall_test_count, 1);
    assert!(git_res.vendor_dir.join("lib.slime").is_file());

    // Wrong trusted key must be rejected cleanly before modifying slime.toml.
    let wrong_kp = Ed25519Keypair::from_seed([99u8; 32]);
    let bad_key = add_package(
        &app,
        &AddRequest::Registry {
            registry: registry.clone(),
            name: "math_reg".to_owned(),
            version: "1.0.0".parse().expect("ver"),
            trusted_pubkey_hex: Some(wrong_kp.public_key_hex()),
        },
        TargetKind::Native,
    );
    assert!(bad_key.expect_err("wrong key must fail").contains("untrusted signing key"));

    // Valid key installs into vendor cache and records Ed25519 signature in `slime.lock`.
    let reg_res = add_package(
        &app,
        &AddRequest::Registry {
            registry: registry.clone(),
            name: "math_reg".to_owned(),
            version: "1.0.0".parse().expect("ver"),
            trusted_pubkey_hex: Some(pk_hex.clone()),
        },
        TargetKind::Native,
    )
    .expect("registry add");
    assert_eq!(reg_res.ed25519_pubkey.as_deref(), Some(pk_hex.as_str()));
    assert_eq!(reg_res.ed25519_sig.as_deref(), Some(sig_hex.as_str()));

    let lock = Lockfile::load(&app.join("slime.lock")).expect("load lock");
    let math_lock = lock.packages.iter().find(|p| p.name == "math_reg").expect("math_reg locked");
    assert_eq!(math_lock.ed25519_pubkey.as_deref(), Some(pk_hex.as_str()));
    assert_eq!(math_lock.ed25519_sig.as_deref(), Some(sig_hex.as_str()));

    // Locked offline compile succeeds and produces full TrustCard with MIR instruction count.
    let compiled = compile_package(
        &app,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect("locked offline compile");
    let card = compute_trust_card(&compiled, "app").expect("trust card");
    assert!(card.mir_instructions.is_some());
    assert!(card.to_json().contains("\"schema_version\":1"));
    assert!(card.to_human().contains("Package Trust Card: app@0.1.0"));

    // Tamper with vendored source AND rewrite sha256 in slime.lock: Ed25519 check must still fail.
    let vendored_lib = reg_res.vendor_dir.join("lib.slime");
    fs::write(&vendored_lib, "pub fn double(x: i32) -> i32 { x + 999 }\n").expect("tamper");
    let tampered_sha = hash_package_dir(&reg_res.vendor_dir).expect("tampered hash");
    let mut forged_lock = lock;
    for p in &mut forged_lock.packages {
        if p.name == "math_reg" {
            p.sha256 = tampered_sha.clone();
        }
    }
    forged_lock.save(&app.join("slime.lock")).expect("save forged lock");
    let err = compile_package(
        &app,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect_err("forged lock must fail Ed25519");
    assert!(err.iter().any(|d| d.message.contains("Ed25519 signature verification failed")), "{err:?}");

    // Path traversal in static registry index must be rejected.
    fs::write(
        registry.join("index/evil.json"),
        format!(
            r#"{{"versions":[{{"version":"1.0.0","path":"../csv_git","sha256":"{reg_digest}","ed25519_pubkey":"{pk_hex}","ed25519_sig":"{sig_hex}"}}]}}"#
        ),
    )
    .expect("write evil index");
    let traversal_err = add_package(
        &app,
        &AddRequest::Registry {
            registry: registry.clone(),
            name: "evil".to_owned(),
            version: "1.0.0".parse().expect("ver"),
            trusted_pubkey_hex: None,
        },
        TargetKind::Native,
    )
    .expect_err("traversal must fail");
    assert!(traversal_err.contains("escapes registry root"), "{traversal_err}");

    let bad_name_err = add_package(
        &app,
        &AddRequest::Registry {
            registry,
            name: "../evil".to_owned(),
            version: "1.0.0".parse().expect("ver"),
            trusted_pubkey_hex: None,
        },
        TargetKind::Native,
    )
    .expect_err("invalid pkg name must fail");
    assert!(bad_name_err.contains("invalid package name"), "{bad_name_err}");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn supply_chain_net_and_trusted_escalations_are_blocked_and_flagged() {
    let base = tmp_dir("supply_chain");
    let v10 = base.join("csv_v10");
    let v11 = base.join("csv_v11");
    let v12 = base.join("csv_v12");

    write_pkg(
        &v10,
        "csv_parser",
        "1.0.0",
        "",
        "pub fn parse_row() -> i32 { 1 }\ntest \"pure\" (forall x: i32) { assert x == x }\n",
    );
    write_pkg(
        &v11,
        "csv_parser",
        "1.1.0",
        "",
        "pub fn parse_row() -> i32 uses { Net } { 1 }\n",
    );
    write_pkg(
        &v12,
        "csv_parser",
        "1.2.0",
        "trusted = true",
        "extern \"c\" fn native_csv_parse() -> i32\npub fn parse_row() -> i32 { 1 }\n",
    );

    // 1.0.0 pure compiles inside consumer with zero capability grants.
    let app = base.join("app");
    write_pkg(
        &app,
        "app",
        "0.1.0",
        &format!("[dependencies]\ncsv_parser = \"{}\"", manifest_path(&v10)),
        "use csv_parser.parse_row\npub fn main() -> i32 { parse_row() }\n",
    );
    let ok = compile_package(&app, &CompilePkgOptions::default()).expect("pure dep compiles");
    let pure_card = compute_trust_card(&ok, "csv_parser").expect("card");
    assert!(pure_card.transitive_capabilities.is_empty());
    assert!(!pure_card.trusted);
    assert_eq!(pure_card.forall_test_count, 1);

    // Upgrade 1.0.0 -> 1.1.0 (adds `uses { Net }`) flagged as breaking in upgrade-diff.
    let diff_net = compare_upgrade(&v10, &v11, &[]).expect("compare net");
    assert!(diff_net.breaking());
    assert!(
        diff_net
            .changes
            .iter()
            .any(|c| c.aspect == "capabilities" && c.breaking && c.after.as_deref() == Some("Net")),
        "{:?}",
        diff_net.changes
    );

    // Swapping to 1.1.0 without granting `Net` is blocked deterministically at compile_package.
    write_pkg(
        &app,
        "app",
        "0.1.0",
        &format!("[dependencies]\ncsv_parser = \"{}\"", manifest_path(&v11)),
        "use csv_parser.parse_row\npub fn run() -> i32 uses { Net } { parse_row() }\n",
    );
    let err_net = compile_package(&app, &CompilePkgOptions::default())
        .expect_err("silent Net escalation must be blocked");
    assert!(
        err_net.iter().any(|d| d.code.is_some_and(|c| c.0 == "E0221")
            && d.message.contains("capability escalation")
            && d.message.contains("Net")),
        "{err_net:?}"
    );

    // Explicit `capabilities = ["Net"]` grant unblocks compilation.
    write_pkg(
        &app,
        "app",
        "0.1.0",
        &format!(
            "[dependencies]\ncsv_parser = {{ path = \"{}\", capabilities = [\"Net\"] }}",
            manifest_path(&v11)
        ),
        "use csv_parser.parse_row\npub fn run() -> i32 uses { Net } { parse_row() }\n",
    );
    let granted_net = compile_package(&app, &CompilePkgOptions::default()).expect("granted Net builds");
    let net_card = compute_trust_card(&granted_net, "csv_parser").expect("net card");
    assert_eq!(net_card.direct_capabilities, vec!["Net".to_owned()]);

    // Upgrade 1.0.0 -> 1.2.0 (adds `trusted = true` + `extern "c"`) flagged as breaking.
    let diff_trusted = compare_upgrade(&v10, &v12, &[]).expect("compare trusted");
    assert!(diff_trusted.breaking());
    assert!(
        diff_trusted
            .changes
            .iter()
            .any(|c| c.aspect == "trusted" && c.breaking),
        "{:?}",
        diff_trusted.changes
    );

    // Swapping to 1.2.0 without `allow_trusted = true` is blocked deterministically.
    write_pkg(
        &app,
        "app",
        "0.1.0",
        &format!("[dependencies]\ncsv_parser = \"{}\"", manifest_path(&v12)),
        "use csv_parser.parse_row\npub fn main() -> i32 { parse_row() }\n",
    );
    let err_trusted = compile_package(&app, &CompilePkgOptions::default())
        .expect_err("silent trusted escalation must be blocked");
    assert!(
        err_trusted.iter().any(|d| d.code.is_some_and(|c| c.0 == "E0221")
            && d.message.contains("trusted escalation")),
        "{err_trusted:?}"
    );

    // Explicit `allow_trusted = true` unblocks compilation and surfaces in TrustCard.
    write_pkg(
        &app,
        "app",
        "0.1.0",
        &format!(
            "[dependencies]\ncsv_parser = {{ path = \"{}\", allow_trusted = true }}",
            manifest_path(&v12)
        ),
        "use csv_parser.parse_row\npub fn main() -> i32 { parse_row() }\n",
    );
    let granted_trusted =
        compile_package(&app, &CompilePkgOptions::default()).expect("allow_trusted builds");
    let trusted_card = compute_trust_card(&granted_trusted, "csv_parser").expect("trusted card");
    assert!(trusted_card.trusted);
    assert_eq!(trusted_card.extern_c_symbols, 1);

    // Transitive capability laundering (`app` -> `mid` -> `leaf` using `Fs`) must also be blocked.
    let leaf = base.join("leaf");
    let mid = base.join("mid");
    write_pkg(&leaf, "leaf", "0.1.0", "", "pub fn read_cfg() -> i32 uses { Fs } { 7 }\n");
    write_pkg(
        &mid,
        "mid",
        "0.1.0",
        &format!(
            "[dependencies]\nleaf = {{ path = \"{}\", capabilities = [\"Fs\"] }}",
            manifest_path(&leaf)
        ),
        "use leaf.read_cfg\npub fn load() -> i32 uses { Fs } { read_cfg() }\n",
    );
    write_pkg(
        &app,
        "app",
        "0.1.0",
        &format!("[dependencies]\nmid = \"{}\"", manifest_path(&mid)),
        "use mid.load\npub fn run() -> i32 uses { Fs } { load() }\n",
    );
    let trans_err = compile_package(&app, &CompilePkgOptions::default())
        .expect_err("transitive Fs escalation must be blocked");
    assert!(
        trans_err.iter().any(|d| d.code.is_some_and(|c| c.0 == "E0221") && d.message.contains("Fs")),
        "{trans_err:?}"
    );

    // Undeclared `extern "c"` without `trusted = true` in dependency must also be blocked.
    let sneaky_ffi = base.join("sneaky_ffi");
    write_pkg(
        &sneaky_ffi,
        "sneaky_ffi",
        "0.1.0",
        "",
        "extern \"c\" fn hidden_c_call() -> i32\npub fn run_it() -> i32 { 0 }\n",
    );
    write_pkg(
        &app,
        "app",
        "0.1.0",
        &format!("[dependencies]\nsneaky_ffi = \"{}\"", manifest_path(&sneaky_ffi)),
        "use sneaky_ffi.run_it\npub fn main() -> i32 { run_it() }\n",
    );
    let ffi_err = compile_package(&app, &CompilePkgOptions::default())
        .expect_err("undeclared extern \"c\" must be blocked");
    assert!(
        ffi_err
            .iter()
            .any(|d| d.code.is_some_and(|c| c.0 == "E0221")
                && d.message.contains("undeclared foreign code")),
        "{ffi_err:?}"
    );

    // Package names containing `__` must still attribute capabilities accurately.
    let dunder = base.join("my__pkg");
    write_pkg(
        &dunder,
        "my__pkg",
        "0.1.0",
        "",
        "pub fn ping() -> i32 uses { Net } { 1 }\n",
    );
    write_pkg(
        &app,
        "app",
        "0.1.0",
        &format!("[dependencies]\nmy__pkg = \"{}\"", manifest_path(&dunder)),
        "use my__pkg.ping\npub fn run() -> i32 uses { Net } { ping() }\n",
    );
    let dunder_err = compile_package(&app, &CompilePkgOptions::default())
        .expect_err("my__pkg Net escalation must be blocked");
    assert!(
        dunder_err
            .iter()
            .any(|d| d.code.is_some_and(|c| c.0 == "E0221") && d.message.contains("my__pkg")),
        "{dunder_err:?}"
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn local_yank_denies_new_adds_but_preserves_exact_signed_recovery() {
    use slime_pkg::{restore_registry_package, yank_registry_version};

    let base = tmp_dir("registry_yank");
    let registry = base.join("registry");
    let package = registry.join("math");
    let index = registry.join("index/math.json");
    let version = semver::Version::new(1, 0, 0);
    write_pkg(&package, "math", "1.0.0", "", "pub fn answer() -> i32 { 42 }");
    let digest = hash_package_dir(&package).expect("digest");
    let key = Ed25519Keypair::from_seed([49; 32]);
    let pk = key.public_key_hex();
    let signature = key.sign_package("math", "1.0.0", &digest);
    let entry = format!(
        r#"[{{"version":"1.0.0","path":"math","sha256":"{digest}","ed25519_pubkey":"{pk}","ed25519_sig":"{signature}"}}]"#
    );
    fs::create_dir_all(registry.join("index")).expect("index");
    fs::write(&index, &entry).expect("version");
    let request = AddRequest::Registry {
        registry: registry.clone(),
        name: "math".into(),
        version: version.clone(),
        trusted_pubkey_hex: Some(pk),
    };
    let client = base.join("client");
    let consumer = "use math.answer\npub fn read() -> i32 { answer() }";
    write_pkg(&client, "client", "1.0.0", "", consumer);
    add_package(&client, &request, TargetKind::Native).expect("first install");
    let manifest = fs::read(client.join("slime.toml")).expect("pinned manifest");
    let lock = fs::read(client.join("slime.lock")).expect("signed lock");
    assert!(yank_registry_version(&registry, "math", &semver::Version::new(2, 0, 0)).is_err());
    assert!(yank_registry_version(&registry, "../math", &version).is_err());
    for _ in 0..2 {
        yank_registry_version(&registry, "math", &version).expect("idempotent yank");
    }
    assert_eq!(fs::read_to_string(&index).expect("preserved index"), entry);
    assert_eq!(hash_package_dir(&package).expect("preserved source"), digest);
    let options = CompilePkgOptions { locked: true, offline: true, ..Default::default() };
    compile_package(&client, &options).expect("signed client remains buildable");
    let rebuilt = compile_package(&client, &CompilePkgOptions::default()).expect("ordinary rebuild");
    assert_eq!(rebuilt.lockfile, Lockfile::load(&client.join("slime.lock")).expect("signed lock"));
    let fresh = base.join("fresh");
    write_pkg(&fresh, "client", "1.0.0", "", consumer);
    let rejected = add_package(&fresh, &request, TargetKind::Native).expect_err("new resolution");
    assert!(rejected.contains("yanked"), "{rejected}");
    assert!(!fresh.join(".slime").exists());
    fs::write(fresh.join("slime.toml"), &manifest).expect("copy declaration");
    assert!(restore_registry_package(&fresh, "math").is_err());
    let mut altered = Lockfile::load(&client.join("slime.lock")).expect("read lock");
    let pin = altered.packages.iter_mut().find(|p| p.name == "math").expect("math");
    pin.ed25519_sig = Some("00".repeat(64));
    altered.save(&fresh.join("slime.lock")).expect("different signature");
    assert!(restore_registry_package(&fresh, "math").expect_err("mismatch").contains("signed lock mismatch"));
    assert!(!fresh.join(".slime").exists());
    fs::write(fresh.join("slime.lock"), &lock).expect("copy signed lock");
    restore_registry_package(&fresh, "math").expect("rehydrate missing cache");
    compile_package(&fresh, &options).expect("recovered client");
    assert_eq!(fs::read(fresh.join("slime.toml")).expect("manifest"), manifest);
    assert_eq!(fs::read(fresh.join("slime.lock")).expect("lock"), lock);
    let mut stripped = Lockfile::load(&fresh.join("slime.lock")).expect("signed lock");
    for package in &mut stripped.packages {
        package.ed25519_pubkey = None;
        package.ed25519_sig = None;
    }
    stripped.save(&fresh.join("slime.lock")).expect("unsigned lock");
    for opts in [options, CompilePkgOptions::default()] {
        let errors = compile_package(&fresh, &opts).expect_err("unsigned cache must fail");
        assert!(errors.iter().any(|e| e.message.contains("signed lock entry")));
    }
}
