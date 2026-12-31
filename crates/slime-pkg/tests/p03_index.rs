//! Publish only to an isolated local test index. The installed signed lock is immutable.
use slime_pkg::{
    add_package, compare_upgrade_with_repin, publish_registry_package, verify_registry_log,
    AddRequest, Ed25519Keypair, Lockfile, TargetKind,
};
use std::{fs, io, time::SystemTime};

#[test]
fn signed_release_widens_the_loan_without_changing_the_users_source() -> io::Result<()> {
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime-p03-index-{}-{nonce}", std::process::id()));
    let registry = dir.join("index");
    let owner = Ed25519Keypair::from_seed([31; 32]);
    let log = Ed25519Keypair::from_seed([32; 32]);
    let publish = |version: &str, origins: &str| -> io::Result<_> {
        let root = dir.join(version);
        fs::create_dir_all(&root)?;
        fs::write(
            root.join("slime.toml"),
            format!(
                "[package]\nname = \"views\"\nversion = \"{version}\"\ntargets = [\"native\"]\n"
            ),
        )?;
        fs::write(
            root.join("lib.slime"),
            format!("pub fn pick(a: str, b: str) -> str from {origins} {{ a }}"),
        )?;
        Ok(publish_registry_package(&registry, &root, &owner, &log).expect("signed publication"))
    };
    let first = publish("1.0.0", "a")?;
    let second = publish("1.0.1", "a, b")?;
    assert_ne!(first.sha256, second.sha256);
    assert_eq!(
        verify_registry_log(&registry)
            .expect("valid index")
            .owners
            .get("views"),
        Some(&owner.public_key_hex())
    );
    let app = dir.join("app");
    fs::create_dir_all(&app)?;
    fs::write(
        app.join("slime.toml"),
        "[package]\nname = \"reader\"\ntargets = [\"native\"]\n",
    )?;
    fs::write(
        app.join("lib.slime"),
        "use views.pick\npub fn use_view(a: str, b: str) -> str from a, b { pick(a,b) }",
    )?;
    let request = |version: &str| AddRequest::Registry {
        registry: registry.clone(),
        name: "views".to_owned(),
        version: version.parse().expect("version"),
        trusted_pubkey_hex: Some(owner.public_key_hex()),
    };
    let installed =
        add_package(&app, &request("1.0.0"), TargetKind::Native).expect("signed installation");
    assert_eq!(installed.sha256, first.sha256);
    let lock = app.join("slime.lock");
    let before = fs::read(&lock)?;
    let locked = Lockfile::load(&lock).expect("lock");
    assert!(locked
        .packages
        .iter()
        .any(|p| p.name == "views" && p.sha256 == first.sha256 && p.registry_log_seq.is_some()));
    let report = compare_upgrade_with_repin(
        &first.content_path,
        &second.content_path,
        std::slice::from_ref(&app),
        true,
    )
    .expect("checked preview");
    assert!(
        report.breaking()
            && report
                .changes
                .iter()
                .any(|c| c.aspect == "returned view" && c.breaking),
        "{report:?}"
    );
    assert_eq!(report.consumers.len(), 1);
    // A vendor-only --repin must not silently relax a signed registry constraint.
    assert!(
        matches!(report.consumers[0].errors.as_slice(), [e] if e.contains("E0213")),
        "{report:?}"
    );
    let trial = dir.join("trial");
    fs::create_dir_all(&trial)?;
    fs::write(
        trial.join("slime.toml"),
        "[package]\nname = \"reader\"\ntargets = [\"native\"]\n",
    )?;
    fs::copy(app.join("lib.slime"), trial.join("lib.slime"))?;
    let next = add_package(&trial, &request("1.0.1"), TargetKind::Native).expect("signed trial");
    assert_eq!(next.sha256, second.sha256);
    slime_pkg::compile_package(
        &trial,
        &slime_pkg::CompilePkgOptions {
            offline: true,
            locked: true,
            ..Default::default()
        },
    )
    .expect("unmodified consumer source compiles");
    assert_eq!(fs::read(lock)?, before);
    Ok(())
}
