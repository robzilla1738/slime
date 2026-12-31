//! Editor sessions share immutable std line indexes and own their overlays.
use slime_diagnostics::SourceMap;
use slime_hir::register_std_sources;

#[test]
fn independent_source_maps_share_std_but_isolate_replacements() {
    let mut left = SourceMap::new();
    let user = left.add_file("local.slime", "fn local() {}");
    let mut right = SourceMap::new();
    register_std_sources(&mut left);
    register_std_sources(&mut right);
    assert_eq!(left.len(), slime_stdlib::ALL_MODULES.len() + 1);
    assert_eq!(right.len(), slime_stdlib::ALL_MODULES.len());
    for (entry, module) in right.files().zip(slime_stdlib::ALL_MODULES.iter()) {
        let id = entry.id();
        assert_eq!(entry.name(), module.path);
        assert_eq!(entry.source(), module.source());
        assert!(std::ptr::eq(left.get(id).expect("registered"), entry));
        left.replace_source(id, "changed\ntext".into())
            .expect("overlay");
        assert_eq!(left.get(id).expect("local").line_count(), 2);
        assert_eq!(entry.source(), module.source());
        assert_ne!(entry.source(), "changed\ntext");
    }
    register_std_sources(&mut left);
    assert_eq!(left.get(user).expect("user file").source(), "fn local() {}");
    for entry in right.files() {
        assert!(std::ptr::eq(left.get(entry.id()).expect("restored"), entry));
    }
}
