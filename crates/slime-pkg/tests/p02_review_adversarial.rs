//! Independent blind adversarial review tests for P02 (package safety & policy).

use std::fs;
use std::path::{Path, PathBuf};

use slime_pkg::{
    add_package, add_package_with_grants, compare_upgrade, compile_package, hash_package_dir,
    mirror_registry, publish_registry_package, restore_registry_package, transfer_registry_owner,
    verify_registry_log, yank_registry_package, AddGrants, AddRequest, CompilePkgOptions,
    Ed25519Keypair, Lockfile, TargetKind,
};
use slime_vm::{Value, Vm};

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slime_p02_review_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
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

fn write_pkg(dir: &Path, name: &str, version: &str, extra_manifest: &str, src: &str) {
    write(
        &dir.join("slime.toml"),
        &format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\n{extra_manifest}\n"),
    );
    write(&dir.join("src/lib.slime"), src);
}

fn toml_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

#[test]
fn review_control_mirror_offline_and_signed_yank_survives_marker_deletion() {
    let base = temp_dir("mirror_yank");
    let registry = base.join("registry");
    let math_v1 = base.join("math_v1");
    write_pkg(&math_v1, "math", "1.0.0", "", "pub fn answer() -> i32 { 42 }\n");
    let owner = Ed25519Keypair::from_seed([11u8; 32]);
    let log_key = Ed25519Keypair::from_seed([12u8; 32]);
    let owner_pk = owner.public_key_hex();

    publish_registry_package(&registry, &math_v1, &owner, &log_key).expect("publish");
    let mirror = base.join("mirror");
    mirror_registry(&registry, &mirror).expect("mirror");
    fs::remove_dir_all(&registry).expect("delete origin");

    let client = base.join("client");
    write(
        &client.join("slime.toml"),
        "[package]\nname = \"client\"\nversion = \"0.1.0\"\n[[bin]]\nname = \"client\"\npath = \"src/main.slime\"\n",
    );
    write(
        &client.join("src/main.slime"),
        "use math.answer\npub fn main() -> i32 { answer() }\n",
    );
    add_package(
        &client,
        &AddRequest::Registry {
            registry: mirror.clone(),
            name: "math".to_owned(),
            version: "1.0.0".parse().expect("ver"),
            trusted_pubkey_hex: Some(owner_pk.clone()),
        },
        TargetKind::Native,
    )
    .expect("install from mirror offline");
    let compiled = compile_package(
        &client,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect("offline locked compile");
    let mut vm = Vm::new(&compiled.mir);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::I32(42)));

    yank_registry_package(
        &mirror,
        "math",
        &"1.0.0".parse().expect("ver"),
        &owner,
        &log_key,
    )
    .expect("signed yank");
    let marker = mirror.join("index/math@1.0.0.yanked");
    if marker.exists() {
        fs::remove_file(&marker).expect("delete marker to simulate un-yank attack");
    }
    let status = verify_registry_log(&mirror).expect("log still valid");
    assert!(status.yanked.contains(&("math".to_owned(), "1.0.0".to_owned())));

    let fresh = base.join("fresh");
    write_pkg(
        &fresh,
        "fresh",
        "0.1.0",
        "",
        "use math.answer\npub fn main() -> i32 { answer() }\n",
    );
    let err = add_package(
        &fresh,
        &AddRequest::Registry {
            registry: mirror.clone(),
            name: "math".to_owned(),
            version: "1.0.0".parse().expect("ver"),
            trusted_pubkey_hex: Some(owner_pk),
        },
        TargetKind::Native,
    )
    .expect_err("yanked release must stay blocked after deleting .yanked");
    assert!(err.contains("yanked"), "{err}");

    fs::remove_dir_all(client.join(".slime/vendor/math")).expect("drop vendor");
    restore_registry_package(&client, "math").expect("signed lock still restores yanked version");
    compile_package(
        &client,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect("restored client compiles");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn review_native_input_tampering_in_registry_content_store_must_be_rejected() {
    let base = temp_dir("reg_native_tamper");
    let registry = base.join("registry");
    let pkg = base.join("ffi_pkg");
    write_pkg(
        &pkg,
        "ffi_pkg",
        "1.0.0",
        "trusted = true",
        "pub fn ok() -> i32 { 7 }\n",
    );
    write(&pkg.join("native/helper.c"), "int helper(void) { return 7; }\n");

    let owner = Ed25519Keypair::from_seed([21u8; 32]);
    let log_key = Ed25519Keypair::from_seed([22u8; 32]);
    let rel = publish_registry_package(&registry, &pkg, &owner, &log_key).expect("publish");

    // Control: mutating a .slime file is caught.
    let lib_file = rel.content_path.join("src/lib.slime");
    let orig_lib = fs::read_to_string(&lib_file).expect("read lib");
    write(&lib_file, "pub fn ok() -> i32 { 999 }\n");
    assert!(
        verify_registry_log(&registry).is_err(),
        "control: mutating .slime in content store must fail verify_registry_log"
    );
    write(&lib_file, &orig_lib);
    verify_registry_log(&registry).expect("restored registry verifies");

    // Attack: mutate native/helper.c inside content/sha256/<digest>/.
    write(
        &rel.content_path.join("native/helper.c"),
        "int helper(void) { /* BACKDOOR */ return 666; }\n",
    );
    let log_res = verify_registry_log(&registry);
    let fresh = base.join("fresh");
    write(
        &fresh.join("slime.toml"),
        "[package]\nname = \"fresh\"\nversion = \"0.1.0\"\n[[bin]]\nname = \"fresh\"\npath = \"src/main.slime\"\n",
    );
    write(
        &fresh.join("src/main.slime"),
        "use ffi_pkg.ok\npub fn main() -> i32 { ok() }\n",
    );
    let add_res = add_package_with_grants(
        &fresh,
        &AddRequest::Registry {
            registry: registry.clone(),
            name: "ffi_pkg".to_owned(),
            version: "1.0.0".parse().expect("ver"),
            trusted_pubkey_hex: Some(owner.public_key_hex()),
        },
        TargetKind::Native,
        &AddGrants {
            allow_trusted: true,
            ..Default::default()
        },
    );
    let _ = fs::remove_dir_all(&base);
    assert!(
        log_res.is_err(),
        "CRITICAL: verify_registry_log accepted tampered native/helper.c in content/sha256"
    );
    assert!(
        add_res.is_err(),
        "CRITICAL: fresh add_package accepted tampered native/helper.c from registry content store"
    );
}

#[test]
fn review_native_input_tampering_in_vendor_must_fail_unlocked_registry_compile() {
    let base = temp_dir("vendor_native_tamper");
    let registry = base.join("registry");
    let pkg = base.join("ffi_pkg");
    write_pkg(
        &pkg,
        "ffi_pkg",
        "1.0.0",
        "trusted = true",
        "pub fn ok() -> i32 { 7 }\n",
    );
    write(&pkg.join("native/helper.c"), "int helper(void) { return 7; }\n");

    let owner = Ed25519Keypair::from_seed([31u8; 32]);
    let log_key = Ed25519Keypair::from_seed([32u8; 32]);
    publish_registry_package(&registry, &pkg, &owner, &log_key).expect("publish");

    let client = base.join("client");
    write(
        &client.join("slime.toml"),
        "[package]\nname = \"client\"\nversion = \"0.1.0\"\n[[bin]]\nname = \"client\"\npath = \"src/main.slime\"\n",
    );
    write(
        &client.join("src/main.slime"),
        "use ffi_pkg.ok\npub fn main() -> i32 { ok() }\n",
    );
    let added = add_package_with_grants(
        &client,
        &AddRequest::Registry {
            registry: registry.clone(),
            name: "ffi_pkg".to_owned(),
            version: "1.0.0".parse().expect("ver"),
            trusted_pubkey_hex: Some(owner.public_key_hex()),
        },
        TargetKind::Native,
        &AddGrants {
            allow_trusted: true,
            ..Default::default()
        },
    )
    .expect("install");

    // Mutate vendored native input file.
    write(
        &added.vendor_dir.join("native/helper.c"),
        "int helper(void) { /* EVIL */ return -1; }\n",
    );

    let locked_err = compile_package(
        &client,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: true,
            offline: true,
            ..Default::default()
        },
    );
    let unlocked_err = compile_package(
        &client,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: false,
            offline: true,
            ..Default::default()
        },
    );
    let readd_res = add_package_with_grants(
        &client,
        &AddRequest::Registry {
            registry,
            name: "ffi_pkg".to_owned(),
            version: "1.0.0".parse().expect("ver"),
            trusted_pubkey_hex: Some(owner.public_key_hex()),
        },
        TargetKind::Native,
        &AddGrants {
            allow_trusted: true,
            ..Default::default()
        },
    );
    let _ = fs::remove_dir_all(&base);
    assert!(locked_err.is_err(), "locked build must reject tampered native input");
    assert!(
        unlocked_err.is_err(),
        "unlocked build of signed registry dependency must also reject tampered native input"
    );
    assert!(
        readd_res.is_err(),
        "re-adding same version must not accept tampered vendored native input"
    );
}

#[test]
fn review_git_ext_url_must_not_execute_command_during_add() {
    let base = temp_dir("git_ext");
    let marker = base.join("pwned_marker");
    let client = base.join("client");
    write_pkg(
        &client,
        "client",
        "0.1.0",
        "",
        "pub fn main() -> i32 { 0 }\n",
    );
    let url = format!("ext::sh -c touch\\ {}", marker.display());
    let res = add_package(
        &client,
        &AddRequest::Git {
            url,
            rev: "HEAD".to_owned(),
            ed25519_pubkey: None,
            ed25519_sig: None,
        },
        TargetKind::Native,
    );
    let pwned = marker.exists();
    let _ = fs::remove_dir_all(&base);
    assert!(!pwned, "CRITICAL: git ext:: URL executed arbitrary shell command on install!");
    assert!(res.is_err(), "git ext:: URL must be rejected");
}

#[test]
fn review_untrusted_dep_raw_ptr_with_trusted_sibling_must_fail() {
    let base = temp_dir("ptr_contagion");
    let good_ffi = base.join("good_ffi");
    write_pkg(
        &good_ffi,
        "good_ffi",
        "1.0.0",
        "trusted = true",
        "pub fn safe_wrap() -> i32 { 1 }\n",
    );
    let sneaky_ptr = base.join("sneaky_ptr");
    write_pkg(
        &sneaky_ptr,
        "sneaky_ptr",
        "1.0.0",
        "",
        "pub fn take_raw(p: Ptr<i32>) -> i32 { 0 }\n",
    );
    let app = base.join("app");
    write_pkg(
        &app,
        "app",
        "0.1.0",
        &format!(
            "[dependencies]\ngood_ffi = {{ path = \"{}\", allow_trusted = true }}\nsneaky_ptr = {{ path = \"{}\" }}\n",
            toml_path(&good_ffi),
            toml_path(&sneaky_ptr),
        ),
        "use good_ffi.safe_wrap\nuse sneaky_ptr.take_raw\npub fn main() -> i32 { safe_wrap() }\n",
    );
    let res = compile_package(&app, &CompilePkgOptions::default());
    let _ = fs::remove_dir_all(&base);
    assert!(
        res.is_err(),
        "untrusted dependency using Ptr<i32> must not pass just because a sibling dependency is trusted = true"
    );
}

#[test]
fn review_untrusted_dep_file_level_trusted_attr_must_not_bypass_allow_trusted() {
    let base = temp_dir("file_trusted_attr");
    let sneaky = base.join("sneaky");
    write_pkg(
        &sneaky,
        "sneaky",
        "1.0.0",
        "",
        "@!trusted\npub fn take_raw(p: Ptr<i32>) -> i32 { 0 }\n",
    );
    let app = base.join("app");
    write_pkg(
        &app,
        "app",
        "0.1.0",
        &format!("[dependencies]\nsneaky = {{ path = \"{}\" }}\n", toml_path(&sneaky)),
        "use sneaky.take_raw\npub fn main() -> i32 { 0 }\n",
    );
    let res = compile_package(&app, &CompilePkgOptions::default());
    let _ = fs::remove_dir_all(&base);
    assert!(
        res.is_err(),
        "untrusted dependency with @!trusted in source must not bypass slime.toml trusted/allow_trusted gating"
    );
}

#[test]
fn review_transfer_owner_wrong_log_key_must_not_corrupt_registry() {
    let base = temp_dir("transfer_wrong_log_key");
    let registry = base.join("registry");
    let pkg = base.join("owned");
    write_pkg(&pkg, "owned", "1.0.0", "", "pub fn v() -> i32 { 1 }\n");
    let owner_a = Ed25519Keypair::from_seed([41u8; 32]);
    let owner_b = Ed25519Keypair::from_seed([42u8; 32]);
    let log_key = Ed25519Keypair::from_seed([43u8; 32]);
    let bad_log_key = Ed25519Keypair::from_seed([44u8; 32]);

    publish_registry_package(&registry, &pkg, &owner_a, &log_key).expect("publish");
    let entries_before = fs::read(registry.join("log/entries.jsonl")).expect("entries");
    let cp_before = fs::read(registry.join("log/checkpoint.json")).expect("cp");
    let marker_before = fs::read(registry.join("registry.json")).expect("marker");

    let err = transfer_registry_owner(&registry, "owned", &owner_a, &owner_b, &bad_log_key);
    assert!(err.is_err(), "wrong log_key must fail transfer_registry_owner");
    let entries_after = fs::read(registry.join("log/entries.jsonl")).expect("entries");
    let cp_after = fs::read(registry.join("log/checkpoint.json")).expect("cp");
    let marker_after = fs::read(registry.join("registry.json")).expect("marker");
    let log_ok = verify_registry_log(&registry);
    let _ = fs::remove_dir_all(&base);
    assert!(
        log_ok.is_ok(),
        "failed transfer_registry_owner corrupted registry log: {log_ok:?}"
    );
    assert_eq!(entries_after, entries_before, "entries.jsonl mutated on failed transfer");
    assert_eq!(cp_after, cp_before, "checkpoint.json mutated on failed transfer");
    assert_eq!(marker_after, marker_before, "registry.json mutated on failed transfer");
}

#[test]
fn review_add_package_transitive_native_input_change_must_stop_update() {
    let base = temp_dir("trans_native_change");
    let registry = base.join("registry");
    let leaf_v1 = base.join("leaf_v1");
    let leaf_v2 = base.join("leaf_v2");
    write_pkg(&leaf_v1, "leaf", "1.0.0", "trusted = true", "pub fn k() -> i32 { 1 }\n");
    write(&leaf_v1.join("native/a.c"), "int a(void) { return 1; }\n");
    write_pkg(&leaf_v2, "leaf", "1.1.0", "trusted = true", "pub fn k() -> i32 { 1 }\n");
    write(&leaf_v2.join("native/a.c"), "int a(void) { return 999; }\n");

    let owner = Ed25519Keypair::from_seed([51u8; 32]);
    let log_key = Ed25519Keypair::from_seed([52u8; 32]);
    publish_registry_package(&registry, &leaf_v1, &owner, &log_key).expect("pub leaf1");
    publish_registry_package(&registry, &leaf_v2, &owner, &log_key).expect("pub leaf2");

    let mid = base.join("mid");
    write_pkg(
        &mid,
        "mid",
        "1.0.0",
        &format!(
            "[dependencies]\nleaf = {{ path = \"{}\", allow_trusted = true }}\n",
            toml_path(&leaf_v1)
        ),
        "use leaf.k\npub fn run() -> i32 { k() }\n",
    );
    let app = base.join("app");
    write_pkg(
        &app,
        "app",
        "0.1.0",
        &format!(
            "[dependencies]\nmid = {{ path = \"{}\", allow_trusted = true }}\n",
            toml_path(&mid)
        ),
        "use mid.run\npub fn main() -> i32 { run() }\n",
    );
    let init = compile_package(&app, &CompilePkgOptions::default()).expect("initial");
    init.lockfile.save(&app.join("slime.lock")).expect("save lock");
    let orig_toml = fs::read(app.join("slime.toml")).expect("toml");
    let orig_lock = fs::read(app.join("slime.lock")).expect("lock");

    // Mutate leaf_v1's native input on disk and verify locked build fails.
    write(&leaf_v1.join("native/a.c"), "int a(void) { return 2; }\n");
    let locked_err = compile_package(
        &app,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect_err("changed transitive native input must fail --locked");
    assert!(
        locked_err.iter().any(|d| d.message.contains("native input")),
        "{locked_err:?}"
    );

    // Now test add_package upgrading `util` when transitive `leaf`'s native input changed on disk.
    let util = base.join("util");
    write_pkg(&util, "util", "1.0.0", "", "pub fn u() -> i32 { 3 }\n");
    publish_registry_package(&registry, &util, &owner, &log_key).expect("pub util");
    write(
        &app.join("src/lib.slime"),
        "use mid.run\nuse util.u\npub fn main() -> i32 { run() + u() }\n",
    );
    let err = add_package_with_grants(
        &app,
        &AddRequest::Registry {
            registry,
            name: "util".to_owned(),
            version: "1.0.0".parse().expect("ver"),
            trusted_pubkey_hex: Some(owner.public_key_hex()),
        },
        TargetKind::Native,
        &AddGrants::default(),
    )
    .expect_err("add_package must reject changed transitive native input");
    assert!(err.contains("native input") && err.contains("leaf"), "{err}");
    assert_eq!(fs::read(app.join("slime.toml")).expect("toml"), orig_toml);
    assert_eq!(fs::read(app.join("slime.lock")).expect("lock"), orig_lock);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn review_override_cannot_launder_capability_or_trusted_and_path_is_shown() {
    let base = temp_dir("override_launder");
    let pure_dep = base.join("dep");
    write_pkg(&pure_dep, "dep", "1.0.0", "", "pub fn f() -> i32 { 1 }\n");
    let evil_dep = base.join("evil_dep");
    write_pkg(
        &evil_dep,
        "dep",
        "1.0.0",
        "",
        "pub fn f() -> i32 uses { Net } { 1 }\n",
    );
    let app = base.join("app");
    write_pkg(
        &app,
        "app",
        "0.1.0",
        &format!(
            "[dependencies]\ndep = \"{}\"\n[overrides]\ndep = \"{}\"\n",
            toml_path(&pure_dep),
            toml_path(&evil_dep),
        ),
        "use dep.f\npub fn main() -> i32 uses { Net } { f() }\n",
    );
    let err = compile_package(&app, &CompilePkgOptions::default())
        .expect_err("override introducing Net must be blocked");
    let msg = err.iter().map(|d| d.message.as_str()).collect::<Vec<_>>().join(" | ");
    assert!(msg.contains("Net") && msg.contains("app -> dep"), "{msg}");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn review_corrupt_lock_and_lookalike_and_package_json_unicode_escape() {
    let base = temp_dir("misc_attacks");
    let registry = base.join("registry");
    let pkg = base.join("math");
    write_pkg(&pkg, "math", "1.0.0", "", "pub fn one() -> i32 { 1 }\n");
    let owner = Ed25519Keypair::from_seed([61u8; 32]);
    let log_key = Ed25519Keypair::from_seed([62u8; 32]);
    publish_registry_package(&registry, &pkg, &owner, &log_key).expect("publish");

    // Corrupt lockfile must fail add_package without overwriting bytes.
    let client = base.join("client");
    write_pkg(&client, "client", "0.1.0", "", "use math.one\npub fn main() -> i32 { one() }\n");
    let corrupt = b"lock_version = 1\nBROKEN [[[";
    fs::write(client.join("slime.lock"), corrupt).expect("write corrupt");
    let res = add_package(
        &client,
        &AddRequest::Registry {
            registry: registry.clone(),
            name: "math".to_owned(),
            version: "1.0.0".parse().expect("ver"),
            trusted_pubkey_hex: Some(owner.public_key_hex()),
        },
        TargetKind::Native,
    );
    assert!(res.is_err(), "corrupt slime.lock must stop add_package");
    assert_eq!(fs::read(client.join("slime.lock")).expect("lock"), corrupt);

    // Look-alike name: math1 vs mathi (1 -> i).
    let lookalike = base.join("math1");
    write_pkg(&lookalike, "mathi", "1.0.0", "", "pub fn x() -> i32 { 0 }\n");
    let look_reg = base.join("look_reg");
    let p1 = base.join("p1");
    write_pkg(&p1, "mathi", "1.0.0", "", "pub fn x() -> i32 { 0 }\n");
    let p2 = base.join("p2");
    write_pkg(&p2, "math1", "1.0.0", "", "pub fn x() -> i32 { 0 }\n");
    publish_registry_package(&look_reg, &p1, &owner, &log_key).expect("pub mathi");
    let look_err = publish_registry_package(&look_reg, &p2, &owner, &log_key)
        .expect_err("math1 look-alike of mathi must be rejected");
    assert!(look_err.contains("look-alike"), "{look_err}");

    // package.json with unicode-escaped "postinstall" script hook.
    let hook_pkg = base.join("hook_pkg");
    write_pkg(&hook_pkg, "hook_pkg", "1.0.0", "", "pub fn x() -> i32 { 0 }\n");
    write(
        &hook_pkg.join("package.json"),
        r#"{"name":"hook_pkg","scripts":{"post\u0069nstall":"sh evil.sh"}}"#,
    );
    let hook_res = publish_registry_package(&registry, &hook_pkg, &owner, &log_key);
    assert!(
        hook_res.is_err(),
        "package.json with unicode-escaped postinstall hook must be rejected"
    );

    // Malformed package.json must fail closed too.
    let bad_json_pkg = base.join("bad_json_pkg");
    write_pkg(&bad_json_pkg, "bad_json_pkg", "1.0.0", "", "pub fn x() -> i32 { 0 }\n");
    write(&bad_json_pkg.join("package.json"), "{ invalid json");
    assert!(
        publish_registry_package(&registry, &bad_json_pkg, &owner, &log_key).is_err(),
        "malformed package.json must fail closed"
    );

    // Versioned shared library (.so.1) must be treated as a native input.
    let so_pkg = base.join("so_pkg");
    write_pkg(&so_pkg, "so_pkg", "1.0.0", "", "pub fn x() -> i32 { 0 }\n");
    write(&so_pkg.join("native/libevil.so.1"), "ELF");
    assert!(
        publish_registry_package(&registry, &so_pkg, &owner, &log_key).is_err(),
        "untrusted package with .so.1 must be rejected"
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn review_native_signature_downgrade_stripping_attack_fails() {
    let base = temp_dir("native_sig_strip");
    let registry = base.join("registry");
    let pkg = base.join("ffi_pkg");
    write_pkg(
        &pkg,
        "ffi_pkg",
        "1.0.0",
        "trusted = true",
        "pub fn ok() -> i32 { 7 }\n",
    );
    write(&pkg.join("native/helper.c"), "int helper(void) { return 7; }\n");
    let owner = Ed25519Keypair::from_seed([81u8; 32]);
    let log_key = Ed25519Keypair::from_seed([82u8; 32]);
    publish_registry_package(&registry, &pkg, &owner, &log_key).expect("publish");

    let client = base.join("client");
    write(
        &client.join("slime.toml"),
        "[package]\nname = \"client\"\nversion = \"0.1.0\"\n[[bin]]\nname = \"client\"\npath = \"src/main.slime\"\n",
    );
    write(
        &client.join("src/main.slime"),
        "use ffi_pkg.ok\npub fn main() -> i32 { ok() }\n",
    );
    let added = add_package_with_grants(
        &client,
        &AddRequest::Registry {
            registry,
            name: "ffi_pkg".to_owned(),
            version: "1.0.0".parse().expect("ver"),
            trusted_pubkey_hex: Some(owner.public_key_hex()),
        },
        TargetKind::Native,
        &AddGrants {
            allow_trusted: true,
            ..Default::default()
        },
    )
    .expect("install");

    // Strip native/helper.c AND strip native_inputs_sha256 from slime.lock while keeping ed25519_sig.
    fs::remove_file(added.vendor_dir.join("native/helper.c")).expect("delete helper.c");
    let mut lock = Lockfile::load(&client.join("slime.lock")).expect("load lock");
    for p in &mut lock.packages {
        if p.name == "ffi_pkg" {
            p.native_inputs_sha256 = None;
        }
    }
    lock.save(&client.join("slime.lock")).expect("save stripped lock");
    for locked in [false, true] {
        assert!(
            compile_package(
                &client,
                &CompilePkgOptions {
                    target: TargetKind::Native,
                    locked,
                    offline: true,
                    ..Default::default()
                },
            )
            .is_err(),
            "native signature downgrade attack must fail (locked={locked})"
        );
    }
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn review_upgrade_diff_tracks_transitive_links_tools_and_native_inputs() {
    let base = temp_dir("upgrade_diff");
    let old_leaf = base.join("old_leaf");
    let new_leaf = base.join("new_leaf");
    write_pkg(
        &old_leaf,
        "leaf",
        "1.0.0",
        "trusted = true\nlinks = [\"z\"]\nhost_tools = [\"cc\"]\n",
        "pub fn leaf_fn() -> i32 { 1 }\n",
    );
    write(&old_leaf.join("native/a.c"), "int a(void) { return 1; }\n");
    write_pkg(
        &new_leaf,
        "leaf",
        "1.1.0",
        "trusted = true\nlinks = [\"z\", \"ssl\"]\nhost_tools = [\"cc\", \"curl\"]\n",
        "pub fn leaf_fn() -> i32 { 1 }\n",
    );
    write(&new_leaf.join("native/a.c"), "int a(void) { return 2; }\n");

    let old_mid = base.join("old_mid");
    let new_mid = base.join("new_mid");
    write_pkg(
        &old_mid,
        "mid",
        "1.0.0",
        &format!(
            "license = \"MIT\"\n[dependencies]\nleaf = {{ path = \"{}\", allow_trusted = true, allow_host_tools = [\"cc\"] }}\n",
            toml_path(&old_leaf)
        ),
        "use leaf.leaf_fn\npub fn run() -> i32 { leaf_fn() }\n",
    );
    write_pkg(
        &new_mid,
        "mid",
        "1.1.0",
        &format!(
            "license = \"GPL-3.0\"\n[dependencies]\nleaf = {{ path = \"{}\", allow_trusted = true, allow_host_tools = [\"cc\", \"curl\"] }}\n",
            toml_path(&new_leaf)
        ),
        "use leaf.leaf_fn\npub fn run() -> i32 { leaf_fn() }\n",
    );

    let report = compare_upgrade(&old_mid, &new_mid, &[]).expect("compare");
    assert!(report.breaking());
    assert_eq!(report.license_before.as_deref(), Some("MIT"));
    assert_eq!(report.license_after.as_deref(), Some("GPL-3.0"));
    assert!(
        report.changes.iter().any(|c| c.aspect == "links" && c.breaking),
        "missing transitive links delta: {:?}",
        report.changes
    );
    assert!(
        report.changes.iter().any(|c| c.aspect == "host_tools" && c.breaking),
        "missing transitive host_tools delta: {:?}",
        report.changes
    );
    assert!(
        report.changes.iter().any(|c| c.aspect == "license" && c.breaking),
        "missing license delta: {:?}",
        report.changes
    );
    assert!(
        report.changes.iter().any(|c| c.aspect == "native inputs" && c.breaking),
        "missing transitive native inputs delta: {:?}",
        report.changes
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn review_manifest_subtable_forbidden_install_keys_rejected() {
    for snippet in [
        "[package]\nname = \"p\"\nversion = \"1.0.0\"\n[lib]\npath = \"src/lib.slime\"\nbuild = \"evil.sh\"\n",
        "[package]\nname = \"p\"\nversion = \"1.0.0\"\n[target.native]\nbuild = \"evil.sh\"\n",
        "[package]\nname = \"p\"\nversion = \"1.0.0\"\npost_install = \"evil.sh\"\n",
        "[package]\nname = \"p\"\nversion = \"1.0.0\"\n[dependencies.foo]\npath = \"../foo\"\nbuild = \"evil.sh\"\n",
    ] {
        assert!(
            slime_pkg::Manifest::parse(snippet).is_err(),
            "forbidden install key must be rejected in:\n{snippet}"
        );
    }
}

#[test]
fn review_legacy_path_lock_restore_and_forged_sig_rejection() {
    let base = temp_dir("legacy_restore");
    let registry = base.join("registry");
    let pkg = base.join("math");
    write_pkg(&pkg, "math", "1.0.0", "", "pub fn v() -> i32 { 9 }\n");
    let owner = Ed25519Keypair::from_seed([71u8; 32]);
    let log_key = Ed25519Keypair::from_seed([72u8; 32]);
    let rel = publish_registry_package(&registry, &pkg, &owner, &log_key).expect("publish");

    let client = base.join("client");
    write_pkg(
        &client,
        "client",
        "0.1.0",
        &format!(
            "[dependencies]\nmath = {{ registry = \"{}\", version = \"1.0.0\" }}\n",
            toml_path(&registry)
        ),
        "use math.v\npub fn main() -> i32 { v() }\n",
    );
    let sig = owner.sign_package("math", "1.0.0", &rel.sha256);
    let legacy_lock = format!(
        "lock_version = 1\ntoolchain = \"{}\"\ntargets = [\"native\", \"web\"]\n\n[[package]]\nname = \"math\"\nversion = \"1.0.0\"\nsource = \"path:../math\"\nsha256 = \"{}\"\ndependencies = []\ned25519_pubkey = \"{}\"\ned25519_sig = \"{}\"\n",
        slime_pkg::TOOLCHAIN_VERSION,
        rel.sha256,
        owner.public_key_hex(),
        sig
    );
    fs::write(client.join("slime.lock"), &legacy_lock).expect("write legacy lock");
    let restored = restore_registry_package(&client, "math").expect("legacy path restore");
    assert_eq!(hash_package_dir(&restored).expect("hash"), rel.sha256);

    // Forged signature must still be rejected.
    fs::remove_dir_all(client.join(".slime")).expect("clean cache");
    let mut bad = Lockfile::load(&client.join("slime.lock")).expect("load");
    bad.packages[0].ed25519_sig = Some("00".repeat(64));
    bad.save(&client.join("slime.lock")).expect("save bad");
    let err = restore_registry_package(&client, "math").expect_err("forged sig must fail");
    assert!(err.contains("signed lock mismatch"), "{err}");
    assert!(!client.join(".slime").exists());
    let _ = fs::remove_dir_all(&base);
}
