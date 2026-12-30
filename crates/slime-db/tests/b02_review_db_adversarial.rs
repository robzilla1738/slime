//! Independent adversarial tests for slime-db incremental soundness and parity.
use slime_db::SlimeDb;
use slime_pkg::TargetKind;
use slime_syntax::Edition;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

fn temp_dir(prefix: &str) -> PathBuf {
    let n = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("slime_b02_rev_db_{prefix}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

type DiagKey = (Option<String>, String, Option<(u32, u32)>);

fn diag_key(db: &SlimeDb, path: &str) -> Vec<DiagKey> {
    let fid = db.file_id(path).expect("file id");
    db.diagnostics(fid)
        .into_iter()
        .map(|d| {
            let span = d.primary_span().map(|s| (s.start, s.end));
            (d.code.map(|c| c.as_str().to_owned()), d.message, span)
        })
        .collect()
}

fn symbol_key(db: &SlimeDb, path: &str) -> Vec<(String, u32, u32)> {
    let fid = db.file_id(path).expect("file id");
    db.document_symbols(fid)
        .into_iter()
        .map(|s| (s.name, s.span.start, s.span.end))
        .collect()
}

fn run_vm_main(db: &SlimeDb, path: &str) -> Option<String> {
    let fid = db.file_id(path)?;
    let mir = db.verified_mir(fid)?;
    let val = slime_vm::Vm::new(mir).call_by_name("main", vec![]).ok()?;
    Some(format!("{val:?}"))
}

fn assert_matches_clean(db: &SlimeDb, path: &str, src: &str, target: TargetKind, edition: Edition, label: &str) {
    let mut clean = SlimeDb::new();
    clean.set_file_with_edition(path, src, target, edition);
    assert_eq!(
        diag_key(db, path),
        diag_key(&clean, path),
        "{label}: diagnostics differ from clean build"
    );
    assert_eq!(
        symbol_key(db, path),
        symbol_key(&clean, path),
        "{label}: symbols differ from clean build"
    );
    assert_eq!(
        run_vm_main(db, path),
        run_vm_main(&clean, path),
        "{label}: VM main() result differs from clean build"
    );
}

#[test]
fn same_length_edits_layout_changes_and_recovery_match_clean_db() {
    let path = "b02_adv.slime";
    let mut db = SlimeDb::new();

    let v0 = "\
@copy
struct Pair { a: i32, b: i32 }
fn helper(p: Pair) -> i32 { p.a + p.b }
fn main() -> i32 {
    // 111
    let p = Pair { a: 1, b: 2 }
    helper(p)
}
";
    db.set_file(path, v0);
    assert_matches_clean(&db, path, v0, TargetKind::Native, Edition::default(), "v0");

    // Same-byte-length comment edit must be a cache hit.
    let v_comment = v0.replace("// 111", "// 222");
    assert_eq!(v0.len(), v_comment.len());
    let rep = db.set_file(path, &v_comment);
    assert!(rep.cache_hit && rep.check_skipped, "same-length comment edit must skip check: {rep:?}");
    assert_matches_clean(&db, path, &v_comment, TargetKind::Native, Edition::default(), "v_comment");

    // Same-byte-length semantic edit (1 -> 9) MUST NOT hit cache.
    let v_same_len = v_comment.replace("a: 1, b: 2", "a: 9, b: 2");
    assert_eq!(v_comment.len(), v_same_len.len());
    let rep = db.set_file(path, &v_same_len);
    assert!(!rep.cache_hit && !rep.check_skipped, "same-length semantic edit must recheck: {rep:?}");
    assert_matches_clean(&db, path, &v_same_len, TargetKind::Native, Edition::default(), "v_same_len");
    assert_eq!(run_vm_main(&db, path).as_deref(), Some("I32(11)"));

    // Same-byte-length type edit (i32 -> u32 in struct field).
    let v_type = v_same_len.replace("a: i32", "a: u32");
    assert_eq!(v_same_len.len(), v_type.len());
    let rep = db.set_file(path, &v_type);
    assert!(!rep.cache_hit && !rep.check_skipped, "struct field width/signedness edit must recheck");
    assert_matches_clean(&db, path, &v_type, TargetKind::Native, Edition::default(), "v_type");

    // Sequence of 20 invalid edits -> back to clean v_same_len -> different clean v_new.
    for i in 0..20 {
        let bad = format!(
            "\
@copy
struct Pair {{ a: i32, b: i32 }}
fn helper(p: Pair) -> i32 {{ missing_{i} }}
fn main() -> i32 {{
    let p = Pair {{ a: 9, b: 2 }}
    helper(p)
}}
"
        );
        db.set_file(path, &bad);
        assert_matches_clean(&db, path, &bad, TargetKind::Native, Edition::default(), &format!("bad_{i}"));
    }
    db.set_file(path, &v_same_len);
    assert_matches_clean(&db, path, &v_same_len, TargetKind::Native, Edition::default(), "recovered");
    assert_eq!(run_vm_main(&db, path).as_deref(), Some("I32(11)"));

    // Reorder struct fields and change helper.
    let v_reorder = "\
@copy
struct Pair { b: i32, a: i32 }
fn helper(p: Pair) -> i32 { p.a * 10 + p.b }
fn main() -> i32 {
    let p = Pair { a: 3, b: 4 }
    helper(p)
}
";
    db.set_file(path, v_reorder);
    assert_matches_clean(&db, path, v_reorder, TargetKind::Native, Edition::default(), "reorder");
    assert_eq!(run_vm_main(&db, path).as_deref(), Some("I32(34)"));

    // Target switch on byte-identical source must invalidate.
    let rep_web = db.set_file_for_target(path, v_reorder, TargetKind::Web);
    assert!(rep_web.target_changed && !rep_web.check_skipped, "target switch must invalidate: {rep_web:?}");
    assert_matches_clean(&db, path, v_reorder, TargetKind::Web, Edition::default(), "target_web");
}

#[test]
fn leading_growing_comment_is_trivia_noop() {
    let path = "lead_comment.slime";
    let mut db = SlimeDb::new();
    let v0 = "\
struct Point { x: i32, y: i32 }
fn sum(p: Point) -> i32 { p.x + p.y }
";
    db.set_file(path, v0);
    let v1 = format!("// added leading comment\n{v0}");
    let rep = db.set_file(path, &v1);
    assert!(
        rep.cache_hit && rep.check_skipped,
        "adding a leading comment (no-op edit) must skip check: {rep:?}"
    );
    assert_matches_clean(&db, path, &v1, TargetKind::Native, Edition::default(), "lead_comment");
}

#[test]
fn hash_distinguishes_field_project_from_array_and_tracks_let_from_sources() {
    let path = "hash_disc.slime";
    let mut db = SlimeDb::new();
    let v0 = "\
@copy
struct Pair { a: i32, b: i32 }
fn f(p: Pair) -> i32 {
    let x = p.a
    x
}
";
    db.set_file(path, v0);
    let v1 = "\
@copy
struct Pair { a: i32, b: i32 }
fn f(p: Pair) -> i32 {
    let x = [p.a][0usize]
    x
}
";
    let rep = db.set_file(path, v1);
    assert!(!rep.cache_hit && !rep.check_skipped);
    assert_matches_clean(&db, path, v1, TargetKind::Native, Edition::default(), "field_vs_array");
}

#[test]
fn existing_leading_comment_growth_still_fails_or_skips_check() {
    // Probes the disclosed slime-syntax/src/incremental.rs:286 gap directly.
    let path = "grow_comment.slime";
    let mut db = SlimeDb::new();
    let v0 = "// \n@copy pub struct Point { pub x: i32, pub y: i32 }\npub fn sum(p: Point) -> i32 { p.x + p.y }\n";
    let v1 = "// n0\n@copy pub struct Point { pub x: i32, pub y: i32 }\npub fn sum(p: Point) -> i32 { p.x + p.y }\n";
    db.set_file(path, v0);
    let rep = db.set_file(path, v1);
    assert_matches_clean(&db, path, v1, TargetKind::Native, Edition::default(), "grow_comment");
    // Log exact behavior without masking if check_skipped is false.
    eprintln!("grow_comment_probe: cache_hit={} check_skipped={}", rep.cache_hit, rep.check_skipped);
}

#[test]
fn embed_asset_change_forces_recheck_on_identical_source() {
    let n = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
    let rel_dir = format!("target/b02_rev_embed_{}_{n}", std::process::id());
    let dir = PathBuf::from(&rel_dir);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let asset = dir.join("data.bin");
    let rel_asset = format!("{rel_dir}/data.bin");
    let src_path = dir.join("main.slime");
    fs::write(&asset, b"ABC").expect("write asset");
    let src = format!(
        "pub fn main() -> u8 {{\n    let b = embed(\"{rel_asset}\")\n    b[0usize]\n}}\n"
    );
    fs::write(&src_path, &src).expect("write src");
    let sp = src_path.to_string_lossy().into_owned();
    let mut db = SlimeDb::new();
    db.set_file(&sp, &src);
    let fid = db.file_id(&sp).expect("fid");
    assert!(db.diagnostics(fid).is_empty(), "unexpected diags: {:?}", db.diagnostics(fid));
    assert_eq!(run_vm_main(&db, &sp).as_deref(), Some("U32(65)"));

    // Identical source, modified external asset bytes.
    fs::write(&asset, b"ZBCDEFGH").expect("update asset");
    let rep = db.set_file(&sp, &src);
    assert!(!rep.check_skipped, "modified embed asset must force recheck: {rep:?}");
    assert_eq!(run_vm_main(&db, &sp).as_deref(), Some("U32(90)"));

    // Deleted external asset must produce diagnostic on identical source.
    fs::remove_file(&asset).expect("remove asset");
    let rep_del = db.set_file(&sp, &src);
    assert!(!rep_del.check_skipped, "deleted embed asset must force recheck");
    assert_matches_clean(&db, &sp, &src, TargetKind::Native, Edition::default(), "embed_deleted");

    // Recreated asset recovers cleanly.
    fs::write(&asset, b"XY").expect("recreate asset");
    let rep_rec = db.set_file(&sp, &src);
    assert!(!rep_rec.check_skipped, "recreated embed asset must force recheck");
    assert_eq!(run_vm_main(&db, &sp).as_deref(), Some("U32(88)"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn workspace_overlay_private_vs_public_visibility_flip_and_revert_from_disk() {
    let dir = temp_dir("ws");
    let dep = dir.join("dep");
    let app = dir.join("app");
    fs::create_dir_all(dep.join("src")).expect("dep src");
    fs::create_dir_all(app.join("src")).expect("app src");
    fs::write(
        dir.join("slime.toml"),
        "[workspace]\nmembers = [\"dep\", \"app\"]\n",
    )
    .expect("ws toml");
    fs::write(
        dep.join("slime.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nentry = \"src/main.slime\"\n",
    )
    .expect("dep toml");
    let dep_entry = dep.join("src/main.slime");
    let dep_v0 = "\
fn priv_helper(x: i32) -> i32 { x + 1 }
pub fn api(x: i32) -> i32 { priv_helper(x) }
";
    fs::write(&dep_entry, dep_v0).expect("dep src");
    fs::write(
        app.join("slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.slime\"\n[dependencies]\ndep = { path = \"../dep\" }\n",
    )
    .expect("app toml");
    let app_entry = app.join("src/main.slime");
    let app_v0 = "\
use dep.api
fn run() -> i32 { api(5) }
";
    fs::write(&app_entry, app_v0).expect("app src");

    let mut db = SlimeDb::new();
    db.load_workspace(&dir, TargetKind::Native).expect("load ws");

    // 1. Private body edit reuses downstream app.
    let dep_priv = dep_v0.replace("x + 1", "x + 2");
    let r1 = db.update_overlay(&dep_entry, &dep_priv);
    assert!(!r1.pub_iface_changed, "private body edit must not change pub iface");
    assert!(r1.reused_dependents.iter().any(|d| d == "app"), "app should be reused: {r1:?}");

    // 2. Flip pub fn api -> private fn api invalidates downstream app.
    let dep_unpub = dep_priv.replace("pub fn api", "fn api");
    let r2 = db.update_overlay(&dep_entry, &dep_unpub);
    assert!(r2.pub_iface_changed, "visibility flip must change pub iface");
    assert!(r2.invalidated_dependents.iter().any(|d| d == "app"), "app must be invalidated: {r2:?}");
    let app_fid = db.file_id(&fs::canonicalize(&app_entry).expect("canon app").to_string_lossy()).expect("app fid");
    assert!(
        !db.cross_pkg_diagnostics_for_file(app_fid).is_empty(),
        "app must get cross-package diagnostic when dep.api becomes private"
    );

    // 3. Disk file did not change during overlays, then disk changes before revert_overlay.
    assert_eq!(fs::read_to_string(&dep_entry).expect("read dep"), dep_v0, "overlay must not mutate disk");
    let dep_disk_new = "\
fn priv_helper(x: i32) -> i32 { x + 10 }
pub fn api(x: i32) -> i32 { priv_helper(x) }
";
    fs::write(&dep_entry, dep_disk_new).expect("modify disk while overlay active");
    let r3 = db.revert_overlay(&dep_entry).expect("revert");
    assert!(r3.pub_iface_changed && r3.invalidated_dependents.iter().any(|d| d == "app"));
    assert!(
        db.cross_pkg_diagnostics_for_file(app_fid).is_empty(),
        "reverted overlay reading updated disk pub api must clear app diagnostic"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mir_gc_evicts_unused_specialization_and_preserves_live_ones() {
    let path = "gc_live.slime";
    let mut db = SlimeDb::new();
    let v0 = "\
fn id<T>(x: T) -> T { x }
fn keep() -> i32 { id(42) }
fn drop_me() -> bool { id(true) }
fn main() -> i32 {
    let _b = drop_me()
    keep()
}
";
    db.set_file(path, v0);
    assert_eq!(run_vm_main(&db, path).as_deref(), Some("I32(42)"));

    let v1 = v0.replace("id(true)", "false");
    let rep = db.set_file(path, v1);
    assert!(
        rep.mir_evicted_specializations >= 1,
        "removing last caller of id::<bool> should evict specialization: {rep:?}"
    );
    assert_eq!(run_vm_main(&db, path).as_deref(), Some("I32(42)"));
}
