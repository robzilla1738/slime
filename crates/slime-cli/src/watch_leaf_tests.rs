use super::*;

#[test]
fn cached_leaf_syntax_tracks_comment_bursts_and_rejects_unrelated_edits() {
    let id = FileId(4);
    let edition = slime_pkg::Edition::V05;
    let old = "use rates.*\nfn first() -> i32 { 3 }\nfn second() -> i32 { 7 }\n";
    let first = format!("// λ\n{old}");
    let latest = format!("// winter 水\n{old}");
    let parse = |text| slime_syntax::parse_with_edition(id, text, edition).module;
    let cached = || {
        let mut cache = LeafSyntax {
            module: parse(old),
            digest: blake3::hash(old.as_bytes()),
            before_comments: None,
        };
        cache.defer_comment(FileId(2), "other");
        assert!(cache.before_comments.is_none());
        cache.defer_comment(id, old);
        cache.defer_comment(id, &first);
        assert_eq!(cache.before_comments.as_deref(), Some(old));
        cache
    };
    for current in [old, &first, &latest] {
        let resumed = cached().resume(id, edition, current).expect("resume AST");
        assert_eq!(resumed, parse(current));
    }
    assert!(cached().resume(FileId(5), edition, old).is_none());
    assert!(cached().resume(id, slime_pkg::Edition::V04, old).is_none());
    let changed = latest.replace('3', "4");
    assert!(cached().resume(id, edition, &changed).is_none());
    assert!(cached()
        .resume(id, edition, &format!("/// docs\n{old}"))
        .is_none());
    let mut stale = cached();
    stale.digest = blake3::hash(b"wrong");
    assert!(stale.resume(id, edition, &first).is_none());
}

#[test]
fn comment_then_leaf_matches_rebuilt_mir_and_locations() {
    use std::fs;
    let root = std::env::temp_dir().join(format!(
        "slime-watch-comment-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    fs::create_dir_all(root.join("src")).expect("fixture");
    fs::write(root.join("slime.toml"), "[package]\nname = \"leaf\"\n").expect("manifest");
    let path = root.join("src/lib.slime");
    let render = |prefix: &str, price: i32| {
        format!("{prefix}pub fn price() -> i32 {{ {price} }}\npub fn tail() -> i32 {{ price() }}\n")
    };
    fs::write(&path, render("", 1)).expect("initial");
    let mut sources = slime_diagnostics::SourceMap::new();
    let mut index = slime_check::DirectCalls::default();
    let options = slime_pkg::CompilePkgOptions {
        offline: true,
        ..Default::default()
    };
    let pkg = slime_pkg::compile_package_tracking_calls(&root, &options, &mut sources, &mut index)
        .expect("initial compile");
    let mut checked = Checked {
        inputs: Inputs::package(&pkg, false).expect("inputs"),
        sources,
        calls: signature::CallSites::new(index, &pkg),
        report: CheckReport::Package(crate::commands::PackageCheck::new(&pkg)),
        package: Some(pkg.mir),
        overlay: None,
    };
    for (prefix, price) in [
        ("", 2),
        ("// λ\n", 2),
        ("// 東京\n", 2),
        ("// 東京\n", 300),
        ("", 300),
        ("// 東京\n", 300),
        ("// 東京\n", 4),
        ("", 4),
        ("", 1),
    ] {
        let stage = root.join("stage");
        fs::write(&stage, render(prefix, price)).expect("stage");
        fs::rename(stage, &path).expect("atomic save");
        let next = checked.inputs.snapshot();
        checked.patch(next, None).expect("incremental check");
        assert!(checked.inputs.syntax.is_some());
        let fresh = slime_pkg::compile_package(&root, &options).expect("clean rebuild");
        assert_eq!(
            checked.package.as_ref().expect("patched").functions,
            fresh.mir.functions
        );
        assert_eq!(checked.inputs.files, checked.inputs.snapshot());
    }
}
