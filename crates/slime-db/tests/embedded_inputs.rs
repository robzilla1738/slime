//! Assets can change independently of the buffer, including after an invalid edit.
use slime_db::SlimeDb;
use std::fs;
use std::path::PathBuf;

#[test]
fn asset_only_change_rechecks_the_same_buffer_and_recovers() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system time")
        .as_nanos();
    let dir = PathBuf::from(format!("target/embed-inputs-{}-{nonce}", std::process::id()));
    fs::create_dir_all(&dir).expect("test directory");
    let asset = dir.join("zone.bin");
    let src = format!(
        "pub fn zone() -> u8 {{ let data = embed({:?})\n data[0usize] }}\ntest \"reads zone\" {{ assert zone() == 65u8 }}",
        asset.to_str().expect("utf8 path")
    );
    let mut db = SlimeDb::new();
    let key = "untitled:zone.slime";
    let first = db.set_file(key, &src);
    let id = first.file;
    assert!(db.diagnostics_json(id).contains("E0333"));
    assert!(db.verified_mir(id).is_none());
    fs::write(&asset, b"A").expect("create asset");
    let repaired = db.set_file(key, &src);
    assert!(!repaired.cache_hit);
    assert_eq!(repaired.revision, first.revision + 1);
    let bytes = |db: &SlimeDb| {
        db.verified_mir(id)
            .expect("valid module")
            .asset_inputs()
            .map(|(_, _, data)| data.to_vec())
            .collect::<Vec<_>>()
    };
    assert_eq!(bytes(&db), [b"A"]);
    assert!(db.set_file(key, &src).cache_hit);
    fs::write(&asset, b"B").expect("same-length asset edit");
    let changed = db.set_file(key, &src);
    assert!(!changed.cache_hit);
    assert_eq!(changed.affected_tests.len(), 1);
    assert_eq!(bytes(&db), [b"B"]);
    db.set_file(key, format!("{src}\nfn broken("));
    assert!(db.verified_mir(id).is_none());
    fs::write(&asset, b"C").expect("change asset during invalid edit");
    db.set_file(key, &src);
    assert_eq!(bytes(&db), [b"C"]);
}

#[cfg(unix)]
#[test]
fn shared_embed_targets_are_verified_at_every_logical_path() {
    use std::os::unix::fs::symlink;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system time")
        .as_nanos();
    let dir = PathBuf::from(format!("target/embed-alias-{}-{nonce}", std::process::id()));
    fs::create_dir_all(&dir).expect("test directory");
    let asset = dir.join("zone.bin");
    let alias = dir.join("alias.bin");
    fs::write(&asset, b"AX").expect("create asset");
    symlink("zone.bin", &alias).expect("create alias");
    let src = [("zone", &asset), ("shared", &asset), ("alias", &alias)]
        .into_iter()
        .map(|(name, path)| {
            format!("pub fn {name}() -> u8 {{ let data = embed({path:?})\n data[0usize] }}\n")
        })
        .collect::<String>();
    let mut db = SlimeDb::new();
    let key = "untitled:embed-alias.slime";
    let first = db.set_file(key, &src);
    let bytes = |db: &SlimeDb| {
        let mut values = db
            .verified_mir(first.file)
            .expect("valid module")
            .asset_inputs()
            .map(|(_, _, data)| data.to_vec())
            .collect::<Vec<_>>();
        values.sort();
        values
    };
    assert_eq!(bytes(&db), [b"AX", b"AX", b"AX"]);
    assert!(db.set_file(key, &src).cache_hit);

    fs::write(&asset, b"AY").expect("same-size edit after first byte");
    assert!(!db.set_file(key, &src).cache_hit);
    assert_eq!(bytes(&db), [b"AY", b"AY", b"AY"]);
    assert!(db.set_file(key, &src).cache_hit);

    fs::write(dir.join("new.bin"), b"AZ").expect("second asset");
    let replacement = dir.join("replacement.bin");
    symlink("new.bin", &replacement).expect("replacement symlink");
    fs::rename(replacement, alias).expect("redirect one logical path");
    assert!(!db.set_file(key, &src).cache_hit);
    assert_eq!(bytes(&db), [b"AY", b"AY", b"AZ"]);
    assert!(db.set_file(key, &src).cache_hit);
}
