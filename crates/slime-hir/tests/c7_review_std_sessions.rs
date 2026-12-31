//! Concurrent editor sessions rebuild only their own changed line indexes.

use slime_diagnostics::{FileId, SourceMap};
use slime_hir::register_std_sources;
use std::sync::Barrier;

#[test]
fn concurrent_maps_share_indexes_across_user_edits_and_reopen() {
    let start = Barrier::new(4);
    let maps = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..4)
            .map(|n| {
                let start = &start;
                scope.spawn(move || {
                    let mut map = SourceMap::new();
                    let user = map.add_file("user.slime", format!("revision {n}"));
                    start.wait();
                    register_std_sources(&mut map);
                    let mut overlay = map.clone();
                    let first = map
                        .files()
                        .find(|file| file.id() != user)
                        .expect("indexed std file");
                    overlay
                        .replace_source(first.id(), "a\n🍋z".into())
                        .expect("overlay");
                    let edited = overlay.get(first.id()).expect("updated std file");
                    assert_eq!(edited.utf16_pos(6), (1, 2));
                    assert_eq!(edited.offset_from_utf16(1, 2), Some(6));
                    assert_ne!(first.source(), edited.source());
                    overlay
                        .replace_source(user, "🍋".into())
                        .expect("edit user file");
                    register_std_sources(&mut overlay);
                    assert!(std::ptr::eq(
                        first,
                        overlay.get(first.id()).expect("restored std file")
                    ));
                    assert_eq!(
                        map.get(user).expect("original user").source(),
                        format!("revision {n}")
                    );
                    assert_eq!(overlay.get(user).expect("edited user").source(), "🍋");
                    assert_eq!(overlay.add_file("second.slime", ""), FileId(1));
                    map
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|t| t.join().expect("session"))
            .collect::<Vec<_>>()
    });
    for file in maps[0].files() {
        for map in &maps[1..] {
            assert_eq!(
                std::ptr::eq(file, map.get(file.id()).expect("peer")),
                file.id() != FileId(0)
            );
        }
    }
}

#[test]
fn extending_a_map_honors_collisions_and_next_free_user_id() {
    let mut local = SourceMap::new();
    let mut incoming = SourceMap::new();
    let id = local.add_file("old", "before");
    incoming
        .add_file_with_id(id, "new", "after")
        .expect("collision");
    incoming
        .add_file_with_id(FileId(1), "reserved", "")
        .expect("next slot");
    assert!(incoming
        .add_file_with_id(FileId::DUMMY, "dummy", "")
        .is_none());
    local.extend_files(&incoming);
    assert_eq!(local.add_file("next", ""), FileId(2));
    incoming
        .replace_source(id, "later".into())
        .expect("replace");
    let original = local.get(id).expect("imported file");
    assert_eq!(original.name(), "new");
    assert_eq!(original.source(), "after");
    assert_eq!(local.len(), 3);
}
