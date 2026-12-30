#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use slime_db::SlimeDb;
use slime_pkg::TargetKind;

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_b02_inc_{tag}_{}_{}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

#[test]
fn duplicate_test_names_preserve_sibling_dep_projections() {
    let tmp = TempDir::new("dup_tests");
    let root = tmp.path();
    write_file(
        &root.join("slime.toml"),
        "[workspace]\nmembers = [\"packages/core\", \"packages/consumer\"]\n",
    );
    let core_p = root.join("packages/core/src/lib.slime");
    write_file(
        &root.join("packages/core/slime.toml"),
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    let core_src = "@copy pub struct Point { pub x: i32, pub y: i32 }\n";
    write_file(&core_p, core_src);

    let consumer_p = root.join("packages/consumer/src/lib.slime");
    write_file(
        &root.join("packages/consumer/slime.toml"),
        "[package]\nname = \"consumer\"\nversion = \"0.1.0\"\n\n[dependencies]\ncore = { path = \"../core\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    let consumer_proj_src = "\
use core.{Point}
test \"dup\" {
    let _keep = |p: Point| p.x
    assert true
}
test \"dup\" {
    let _keep = |p: Point| p.y
    assert true
}
";
    write_file(&consumer_p, consumer_proj_src);

    let mut db = SlimeDb::new();
    db.load_workspace(root, TargetKind::Native).unwrap();

    // Edit only the first `test "dup"` body (which uses `Point.x`). The sibling
    // `test "dup"` still reads `Point.y` and must stay tracked in dep projections.
    let edited_first = consumer_proj_src.replacen("assert true", "assert 1 == 1", 1);
    let r_edit = db.update_overlay(&consumer_p, &edited_first);
    assert!(!r_edit.pub_iface_changed);
    assert!(r_edit.invalidated_dependents.is_empty());

    let used = &db.workspace().unwrap().packages["consumer"].used_dep_projections["core"];
    assert!(
        used.contains("field:Point.x"),
        "control failed: missing field:Point.x in used_dep_projections: {used:?}"
    );
    assert!(
        used.contains("field:Point.y"),
        "missing field:Point.y after editing sibling dup test: {used:?}"
    );

    // Passing control: editing `Point.x` invalidates `consumer`.
    let r_x = db.update_overlay(&core_p, core_src.replace("pub x: i32", "pub x: f32"));
    assert!(
        r_x.invalidated_dependents.contains(&"consumer".to_owned()),
        "control failed: changing Point.x did not invalidate consumer: {r_x:?}"
    );

    // Restore core, then change `Point.y` (referenced only by the unedited sibling `test "dup"`).
    let _ = db.update_overlay(&core_p, core_src);
    let r_y = db.update_overlay(&core_p, core_src.replace("pub y: i32", "pub y: f32"));
    assert!(
        r_y.invalidated_dependents.contains(&"consumer".to_owned()),
        "changing Point.y failed to invalidate consumer after editing sibling dup test: {r_y:?}"
    );
}

#[test]
fn comment_only_edit_skips_check_and_dependents() {
    let tmp = TempDir::new("comment_noop");
    let root = tmp.path();
    write_file(
        &root.join("slime.toml"),
        "[workspace]\nmembers = [\"packages/core\", \"packages/consumer\"]\n",
    );
    let core_p = root.join("packages/core/src/lib.slime");
    write_file(
        &root.join("packages/core/slime.toml"),
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    let core_src = "pub fn add(a: i32, b: i32) -> i32 { a + b }\n";
    write_file(&core_p, core_src);

    let consumer_p = root.join("packages/consumer/src/lib.slime");
    write_file(
        &root.join("packages/consumer/slime.toml"),
        "[package]\nname = \"consumer\"\nversion = \"0.1.0\"\n\n[dependencies]\ncore = { path = \"../core\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &consumer_p,
        "use core.{add}\npub fn run() -> i32 { add(1, 2) }\n",
    );

    let mut db = SlimeDb::new();
    db.load_workspace(root, TargetKind::Native).unwrap();
    let rep = db.update_overlay(&core_p, format!("// harmless note\n{core_src}"));
    assert!(rep.file_report.check_skipped);
    assert!(!rep.pub_iface_changed);
    assert!(rep.invalidated_dependents.is_empty());
    assert_eq!(rep.reused_dependents, vec!["consumer"]);
}
