//! P01 raised-bar attacks: stolen key, changed file, rolled-back index, look-alike
//! name, public log verification, ownership, revocation, content-addressed storage,
//! registry-down recovery and offline mirrors.

use std::fs;
use std::path::{Path, PathBuf};

use slime_pkg::{
    add_package, compile_package, hash_package_dir, mirror_registry, publish_registry_package,
    resolve_package_graph, restore_registry_package, revoke_registry_key,
    transfer_registry_owner, verify_registry_log, AddRequest, CompilePkgOptions, Ed25519Keypair,
    Lockfile, TargetKind,
};
use slime_vm::{Value, Vm};

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_p01_reg_{label}_{}", std::process::id()));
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

fn write_pkg(dir: &Path, name: &str, version: &str, extra: &str, source: &str) {
    write(
        &dir.join("slime.toml"),
        &format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\n{extra}\n"),
    );
    write(&dir.join("src/lib.slime"), source);
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create destination");
    for entry in fs::read_dir(from).expect("read dir") {
        let entry = entry.expect("entry");
        let ty = entry.file_type().expect("type");
        let dest = to.join(entry.file_name());
        if ty.is_dir() {
            copy_dir(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), dest).expect("copy file");
        }
    }
}

fn toml_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn assert_release_log_seq(registry: &Path, name: &str, version: &str, seq: u64) {
    let text = fs::read_to_string(registry.join("log/entries.jsonl")).expect("read public log");
    let needle = format!("\"name\":\"{name}\"");
    let version_needle = format!("\"version\":\"{version}\"");
    let line = text
        .lines()
        .find(|line| line.contains("\"kind\":\"release\"") && line.contains(&needle) && line.contains(&version_needle))
        .unwrap_or_else(|| panic!("missing release log entry for {name}@{version}"));
    assert!(
        line.contains(&format!("\"seq\":{seq}")),
        "published log_seq {seq} does not match log entry: {line}"
    );
    assert!(
        line.contains("\"prev\":"),
        "log entry missing chain hash: {line}"
    );
}

fn client_app(base: &Path, name: &str) -> PathBuf {
    let app = base.join(name);
    write(
        &app.join("slime.toml"),
        "[package]\nname = \"app\"\nversion = \"1.0.0\"\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n",
    );
    write(
        &app.join("src/main.slime"),
        "use math.value\npub fn main() -> i32 { value() }",
    );
    app
}

#[test]
fn hardened_registry_blocks_attacks_and_mirrors_offline() {
    let base = temp_dir("attacks");
    let registry = base.join("registry");
    let math_v1 = base.join("math_v1");
    let math_v2 = base.join("math_v2");
    write_pkg(&math_v1, "math", "1.0.0", "", "pub fn value() -> i32 { 42 }");
    write_pkg(&math_v2, "math", "1.1.0", "", "pub fn value() -> i32 { 43 }");
    let owner = Ed25519Keypair::from_seed([7u8; 32]);
    let log_key = Ed25519Keypair::from_seed([8u8; 32]);
    let owner_pk = owner.public_key_hex();

    let rel1 = publish_registry_package(&registry, &math_v1, &owner, &log_key)
        .expect("first publish");
    assert_eq!(rel1.log_seq, 2, "owner claim is sequence 1, first release is sequence 2");
    assert_release_log_seq(&registry, "math", "1.0.0", rel1.log_seq);
    assert_eq!(rel1.sha256, hash_package_dir(&math_v1).expect("digest"));
    assert!(rel1.content_path.is_dir());
    let status = verify_registry_log(&registry).expect("log verifies");
    assert_eq!(status.owners.get("math"), Some(&owner_pk));
    assert!(registry.join("log/entries.jsonl").is_file());
    assert!(registry.join("log/checkpoint.json").is_file());

    // Client installs a signed release and locks the public log checkpoint.
    let app = client_app(&base, "app");
    let added = add_package(
        &app,
        &AddRequest::Registry {
            registry: registry.clone(),
            name: "math".to_owned(),
            version: "1.0.0".parse().expect("version"),
            trusted_pubkey_hex: Some(owner_pk.clone()),
        },
        TargetKind::Native,
    )
    .expect("signed install");
    assert_eq!(added.sha256, rel1.sha256);
    let lock = Lockfile::load(&app.join("slime.lock")).expect("lock loads");
    let pin = lock.packages.iter().find(|p| p.name == "math").expect("math lock");
    assert_eq!(pin.source, format!("sha256:{}", rel1.sha256));
    assert_eq!(pin.registry_log_pubkey.as_deref(), Some(status.log_pubkey.as_str()));
    assert!(pin.registry_log_seq.is_some());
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
    let mut vm = Vm::new(&compiled.mir);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::I32(42)));

    // Steal: a different key cannot publish under the owned name.
    let attacker = Ed25519Keypair::from_seed([99u8; 32]);
    let stolen = publish_registry_package(&registry, &math_v2, &attacker, &log_key)
        .expect_err("stolen key must be rejected");
    assert!(stolen.contains("owned") || stolen.contains("cannot publish"), "{stolen}");

    // Changed file: content-addressed storage detects mutated bytes.
    let lib_path = rel1.content_path.join("src/lib.slime");
    let original = fs::read_to_string(&lib_path).expect("read content");
    write(&lib_path, "pub fn value() -> i32 { 0 }");
    let fresh = client_app(&base, "fresh_changed");
    let changed = add_package(
        &fresh,
        &AddRequest::Registry {
            registry: registry.clone(),
            name: "math".to_owned(),
            version: "1.0.0".parse().expect("version"),
            trusted_pubkey_hex: Some(owner_pk.clone()),
        },
        TargetKind::Native,
    )
    .expect_err("changed file must be rejected");
    assert!(
        changed.contains("changed") || changed.contains("mismatch") || changed.contains("hash"),
        "{changed}"
    );
    assert!(!fresh.join(".slime").exists());
    write(&lib_path, &original);

    // Rolled-back index: removing a logged version from index is detected.
    let old_registry = base.join("registry_old");
    copy_dir(&registry, &old_registry);
    let rel2 = publish_registry_package(&registry, &math_v2, &owner, &log_key)
        .expect("second publish");
    assert_eq!(rel2.log_seq, 3, "second release is log sequence 3");
    assert_release_log_seq(&registry, "math", "1.1.0", rel2.log_seq);
    let index_path = registry.join("index/math.json");
    let good_index = fs::read(&index_path).expect("index");
    let old_index = fs::read(old_registry.join("index/math.json")).expect("old index");
    fs::write(&index_path, &old_index).expect("roll back index");
    let rolled = verify_registry_log(&registry).expect_err("rolled back index must fail");
    assert!(
        rolled.contains("missing logged release") || rolled.contains("changed"),
        "{rolled}"
    );
    fs::write(&index_path, &good_index).expect("restore index");

    // A client that pinned the newer checkpoint rejects an old registry snapshot.
    let app2 = base.join("app2");
    copy_dir(&app, &app2);
    // Reinstall app2's lock against the newer checkpoint.
    let updated = add_package(
        &app2,
        &AddRequest::Registry {
            registry: registry.clone(),
            name: "math".to_owned(),
            version: "1.1.0".parse().expect("version"),
            trusted_pubkey_hex: Some(owner_pk.clone()),
        },
        TargetKind::Native,
    )
    .expect("upgrade install");
    assert_eq!(updated.sha256, rel2.sha256);
    let new_backup = base.join("registry_new");
    copy_dir(&registry, &new_backup);
    fs::remove_dir_all(&registry).expect("remove registry");
    copy_dir(&old_registry, &registry);
    let rollback = add_package(
        &app2,
        &AddRequest::Registry {
            registry: registry.clone(),
            name: "math".to_owned(),
            version: "1.0.0".parse().expect("version"),
            trusted_pubkey_hex: Some(owner_pk.clone()),
        },
        TargetKind::Native,
    )
    .expect_err("registry rollback must be rejected");
    assert!(rollback.contains("rolled back") || rollback.contains("does not extend"), "{rollback}");
    fs::remove_dir_all(&registry).expect("remove old");
    copy_dir(&new_backup, &registry);

    // Look-alike names are rejected on publish and on verification.
    let math_reg_pkg = base.join("math_reg_pkg");
    write_pkg(&math_reg_pkg, "math_reg", "1.0.0", "", "pub fn value() -> i32 { 5 }");
    publish_registry_package(&registry, &math_reg_pkg, &owner, &log_key)
        .expect("math_reg publish");
    let look_pkg = base.join("math_look");
    write_pkg(&look_pkg, "mathreg", "1.0.0", "", "pub fn value() -> i32 { 1 }");
    let look_err = publish_registry_package(&registry, &look_pkg, &owner, &log_key)
        .expect_err("look-alike publish must fail");
    assert!(look_err.contains("look-alike") || look_err.contains("canonical"), "{look_err}");
    let case_pkg = base.join("math_case");
    write_pkg(&case_pkg, "Math_Case", "1.0.0", "", "pub fn value() -> i32 { 1 }");
    let case_err = publish_registry_package(&registry, &case_pkg, &owner, &log_key)
        .expect_err("non-canonical case publish must fail");
    assert!(case_err.contains("canonical") || case_err.contains("invalid"), "{case_err}");
    let look_registry = base.join("registry_look");
    copy_dir(&registry, &look_registry);
    fs::copy(
        look_registry.join("index/math_reg.json"),
        look_registry.join("index/mathreg.json"),
    )
    .expect("copy lookalike index");
    let look_verify = verify_registry_log(&look_registry).expect_err("look-alike index must fail");
    assert!(
        look_verify.contains("look-alike") || look_verify.contains("look"),
        "{look_verify}"
    );
    let look_fresh = client_app(&base, "fresh_lookalike");
    let look_add = add_package(
        &look_fresh,
        &AddRequest::Registry {
            registry: look_registry,
            name: "math".to_owned(),
            version: "1.0.0".parse().expect("version"),
            trusted_pubkey_hex: Some(owner_pk.clone()),
        },
        TargetKind::Native,
    )
    .expect_err("look-alike registry must be rejected");
    assert!(
        look_add.contains("look-alike") || look_add.contains("look"),
        "{look_add}"
    );

    // Mirror: copy registry, delete original, install and rebuild offline.
    let mirror = base.join("registry_mirror");
    let copied = mirror_registry(&registry, &mirror).expect("mirror registry");
    assert!(copied > 0);
    verify_registry_log(&mirror).expect("mirror verifies");
    fs::remove_dir_all(&registry).expect("delete original registry");
    let mirror_client = client_app(&base, "mirror_client");
    add_package(
        &mirror_client,
        &AddRequest::Registry {
            registry: mirror.clone(),
            name: "math".to_owned(),
            version: "1.0.0".parse().expect("version"),
            trusted_pubkey_hex: Some(owner_pk.clone()),
        },
        TargetKind::Native,
    )
    .expect("install from mirror while original registry is down");
    let mirror_build = compile_package(
        &mirror_client,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect("mirror locked build");
    let mut vm = Vm::new(&mirror_build.mir);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::I32(42)));

    // Registry down recovery: restore missing vendor cache from content store.
    let mirrored_app = base.join("mirrored_app");
    copy_dir(&app2, &mirrored_app);
    // app2's manifest points at the original registry path which is gone;
    // its content-addressed store still satisfies the signed lock.
    let app2_lock = Lockfile::load(&app2.join("slime.lock")).expect("app2 lock");
    let app2_math = app2_lock.packages.iter().find(|p| p.name == "math").expect("math");
    // Ensure the store entry for app2 is present and remove the vendor copy.
    let store = app2.join(".slime/store/sha256").join(&app2_math.sha256);
    assert!(store.is_dir(), "content store entry must exist");
    fs::remove_dir_all(app2.join(".slime/vendor/math")).expect("remove vendor cache");
    let restored = restore_registry_package(&app2, "math").expect("restore while registry down");
    assert!(restored.join("slime.toml").is_file());
    let offline = compile_package(
        &app2,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect("restored locked build");
    let mut vm = Vm::new(&offline.mir);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::I32(43)));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn ownership_transfer_revocation_and_log_tamper() {
    let base = temp_dir("ownership");
    let registry = base.join("registry");
    let pkg_v1 = base.join("pkg_v1");
    let pkg_v2 = base.join("pkg_v2");
    let pkg_v3 = base.join("pkg_v3");
    write_pkg(&pkg_v1, "owned", "1.0.0", "", "pub fn value() -> i32 { 1 }");
    write_pkg(&pkg_v2, "owned", "1.1.0", "", "pub fn value() -> i32 { 2 }");
    write_pkg(&pkg_v3, "owned", "1.2.0", "", "pub fn value() -> i32 { 3 }");
    let key_a = Ed25519Keypair::from_seed([21u8; 32]);
    let key_b = Ed25519Keypair::from_seed([22u8; 32]);
    let log_key = Ed25519Keypair::from_seed([23u8; 32]);

    publish_registry_package(&registry, &pkg_v1, &key_a, &log_key).expect("publish v1");
    transfer_registry_owner(&registry, "owned", &key_a, &key_b, &log_key).expect("transfer");
    let stale = publish_registry_package(&registry, &pkg_v2, &key_a, &log_key)
        .expect_err("old owner key must stop working");
    assert!(stale.contains("owned") || stale.contains("cannot publish"), "{stale}");
    publish_registry_package(&registry, &pkg_v2, &key_b, &log_key).expect("new owner publish");

    revoke_registry_key(&registry, "owned", &key_b.public_key_hex(), &log_key).expect("revoke");
    let revoked = publish_registry_package(&registry, &pkg_v3, &key_b, &log_key)
        .expect_err("revoked key must not publish");
    assert!(revoked.contains("revoked"), "{revoked}");
    let transfer_err = transfer_registry_owner(&registry, "owned", &key_b, &key_a, &log_key)
        .expect_err("revoked owner key must not transfer ownership");
    assert!(transfer_err.contains("revoked"), "{transfer_err}");
    let status = verify_registry_log(&registry).expect("historical log remains valid");
    assert_eq!(status.owners.get("owned"), Some(&key_b.public_key_hex()));

    // Tamper with an entry: hash chain/checkpoint must reject.
    let entries_path = registry.join("log/entries.jsonl");
    let entries = fs::read_to_string(&entries_path).expect("entries");
    fs::write(&entries_path, entries.replacen("\"kind\":\"release\"", "\"kind\":\"yank\"", 1))
        .expect("tamper entry");
    assert!(verify_registry_log(&registry).is_err(), "tampered log must fail");
    fs::write(&entries_path, &entries).expect("restore entries");
    verify_registry_log(&registry).expect("restored log verifies");

    // Tamper with checkpoint signature.
    let checkpoint_path = registry.join("log/checkpoint.json");
    let checkpoint = fs::read_to_string(&checkpoint_path).expect("checkpoint");
    let tampered = checkpoint.replace("\"ed25519_sig\":\"", "\"ed25519_sig\":\"00");
    fs::write(&checkpoint_path, tampered).expect("tamper checkpoint");
    assert!(verify_registry_log(&registry).is_err(), "tampered checkpoint must fail");
    fs::write(&checkpoint_path, &checkpoint).expect("restore checkpoint");
    verify_registry_log(&registry).expect("restored checkpoint verifies");
    let _ = fs::remove_dir_all(&base);
}


#[test]
fn registry_version_ranges_require_signed_locks_and_restore() {
    let base = temp_dir("range_gate");
    let registry = base.join("registry");
    let pkg = base.join("math_v1");
    write_pkg(&pkg, "math", "1.0.0", "", "pub fn value() -> i32 { 42 }");
    let owner = Ed25519Keypair::from_seed([7u8; 32]);
    let log_key = Ed25519Keypair::from_seed([8u8; 32]);
    let owner_pk = owner.public_key_hex();
    let release = publish_registry_package(&registry, &pkg, &owner, &log_key)
        .expect("publish signed release");
    assert_eq!(release.log_seq, 2);
    assert_release_log_seq(&registry, "math", "1.0.0", release.log_seq);

    // Unsigned vendor bytes for a registry range must not compile, with or
    // without --locked, and cannot be rescued by an unsigned lockfile.
    let unsigned = base.join("unsigned_range");
    let registry_toml = toml_path(&registry);
    write(
        &unsigned.join("slime.toml"),
        &format!(
            "[package]\nname = \"range_app\"\nversion = \"1.0.0\"\n[[bin]]\nname = \"range_app\"\npath = \"src/main.slime\"\n[dependencies]\nmath = {{ registry = \"{registry_toml}\", version = \"^1.0\" }}\n"
        ),
    );
    write(
        &unsigned.join("src/main.slime"),
        "use math.value\npub fn main() -> i32 { value() }",
    );
    copy_dir(&release.content_path, &unsigned.join(".slime/vendor/math/1.0.0"));
    let missing_lock = compile_package(
        &unsigned,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: false,
            offline: true,
            ..Default::default()
        },
    )
    .expect_err("range without slime.lock must require a signed lock");
    assert!(
        missing_lock.iter().any(|d| {
            d.code.as_ref().is_some_and(|c| c.0 == "E0220")
                && d.message.contains("slime.lock")
                && d.message.contains("signed registry dependency")
        }),
        "{missing_lock:?}"
    );
    let graph = resolve_package_graph(&unsigned, TargetKind::Native)
        .expect("range resolves to unsigned vendor bytes");
    graph
        .to_lockfile()
        .save(&unsigned.join("slime.lock"))
        .expect("save unsigned lockfile");
    for locked in [false, true] {
        let errs = compile_package(
            &unsigned,
            &CompilePkgOptions {
                target: TargetKind::Native,
                locked,
                offline: true,
                ..Default::default()
            },
        )
        .expect_err("unsigned range bytes must fail the signed-lock gate");
        assert!(
            errs.iter().any(|d| {
                d.code.as_ref().is_some_and(|c| c.0 == "E0221")
                    && d.message.contains("missing matching signed lock entry")
                    && d.message.contains("math")
            }),
            "locked={locked}: {errs:?}"
        );
    }

    // A properly signed lock entry unlocks the range, and restore handles it.
    let signed = base.join("signed_range");
    write(
        &signed.join("slime.toml"),
        "[package]\nname = \"range_app\"\nversion = \"1.0.0\"\n[[bin]]\nname = \"range_app\"\npath = \"src/main.slime\"\n",
    );
    write(
        &signed.join("src/main.slime"),
        "use math.value\npub fn main() -> i32 { value() }",
    );
    add_package(
        &signed,
        &AddRequest::Registry {
            registry: registry.clone(),
            name: "math".to_owned(),
            version: "1.0.0".parse().expect("version"),
            trusted_pubkey_hex: Some(owner_pk.clone()),
        },
        TargetKind::Native,
    )
    .expect("signed exact install");
    write(
        &signed.join("slime.toml"),
        &format!(
            "[package]\nname = \"range_app\"\nversion = \"1.0.0\"\n[[bin]]\nname = \"range_app\"\npath = \"src/main.slime\"\n[dependencies]\nmath = {{ registry = \"{registry_toml}\", version = \"^1.0\" }}\n"
        ),
    );
    let unlocked = compile_package(
        &signed,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: false,
            offline: true,
            ..Default::default()
        },
    )
    .expect("signed range compiles unlocked");
    let mut vm = Vm::new(&unlocked.mir);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::I32(42)));
    unlocked.lockfile.save(&signed.join("slime.lock")).expect("save signed range lock");
    compile_package(
        &signed,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect("signed range compiles with --locked");

    fs::remove_dir_all(signed.join(".slime/vendor/math")).expect("remove vendor cache");
    let restored = restore_registry_package(&signed, "math")
        .expect("restore handles registry version ranges");
    assert!(restored.join("slime.toml").is_file());
    compile_package(
        &signed,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect("restored signed range compiles with --locked");
    let _ = fs::remove_dir_all(&base);
}
