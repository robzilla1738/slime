#![allow(missing_docs)]

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use slime_db::SlimeDb;
use slime_diagnostics::FileId;
use slime_pkg::TargetKind;

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_v05_proof_{tag}_{}_{}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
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
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, content).expect("write file");
}

fn gen_rules(prefix: &str, lines: usize) -> (String, usize) {
    let mut s = String::with_capacity(lines * 24);
    let count = lines.saturating_sub(20) / 10;
    for i in 0..count {
        writeln!(
            s,
            "fn {prefix}_rule_{i}(units: i32) -> i32 {{\n    let cost = units * {}\n    let adjusted = cost + 10\n    let discount = if adjusted > 500 {{\n        20\n    }} else {{\n        0\n    }}\n    adjusted - discount\n}}",
            (i % 31) + 1
        )
        .expect("write rule");
    }
    (s, count)
}

#[test]
fn same_length_trivia_gap_skips_check_and_matches_cold() {
    let src_a = "// n0\n@copy pub struct Point { pub x: i32, pub y: i32 }\npub fn get_x(p: Point) -> i32 { p.x }\n";
    let src_b = "// n1\n@copy pub struct Point { pub x: i32, pub y: i32 }\npub fn get_x(p: Point) -> i32 { p.x }\n";
    let mut db = SlimeDb::new();
    let r0 = db.set_file("demo.slime", src_a);
    let r1 = db.set_file("demo.slime", src_b);
    assert!(r1.check_skipped, "control failed: same-length comment did not skip check");
    assert_eq!(db.diagnostics_json(r0.file), db.diagnostics_json(r1.file));

    let mut cold = SlimeDb::new();
    let rc = cold.set_file("demo.slime", src_b);
    assert_eq!(
        db.verified_mir(r1.file).expect("warm mir").functions,
        cold.verified_mir(rc.file).expect("cold mir").functions
    );
}

#[test]
fn variable_length_trivia_gap_skips_check_and_matches_cold() {
    let base = "@copy pub struct Point { pub x: i32, pub y: i32 }\npub fn get_x(p: Point) -> i32 { p.x }\npub fn run() -> i32 { get_x(Point { x: 1, y: 2 }) }\n";
    let grown = format!("// a longer leading comment\n{base}");
    let mid_grown = grown.replace("\npub fn run()", "\n// mid-file comment with unicode λ\n\npub fn run()");

    // Syntax layer must report an empty item splice with the exact byte delta.
    let mut parsed = slime_syntax::parse(FileId(0), base).module;
    let edit = slime_syntax::reparse_module_range(&mut parsed, base, &grown)
        .expect("variable-length leading comment should reparse incrementally");
    assert!(
        edit.old_items.is_empty() && edit.new_item_count == 0,
        "expected pure trivia edit, got {edit:?}"
    );
    assert_eq!(edit.byte_delta, (grown.len() as i64) - (base.len() as i64));
    assert_eq!(parsed, slime_syntax::parse(FileId(0), &grown).module);

    let mut db = SlimeDb::new();
    let r0 = db.set_file("demo.slime", base);
    assert!(db.verified_mir(r0.file).is_some());

    for (label, text) in [
        ("grow_leading", grown.as_str()),
        ("grow_mid", mid_grown.as_str()),
        ("shrink_mid", grown.as_str()),
        ("shrink_leading", base),
    ] {
        let rep = db.set_file("demo.slime", text);
        assert!(
            rep.check_skipped,
            "{label}: expected check_skipped=true, got {rep:?}"
        );
        let mut cold = SlimeDb::new();
        let rc = cold.set_file("demo.slime", text);
        assert_eq!(db.diagnostics_json(rep.file), cold.diagnostics_json(rc.file), "{label} diags");
        assert_eq!(
            db.verified_mir(rep.file).expect("warm mir").functions,
            cold.verified_mir(rc.file).expect("cold mir").functions,
            "{label} MIR"
        );
        assert_eq!(
            db.document_symbols(rep.file),
            cold.document_symbols(rc.file),
            "{label} symbols"
        );
        let run_pos = text.find("run").expect("run") as u32;
        assert_eq!(db.hover(rep.file, run_pos), cold.hover(rc.file, run_pos), "{label} hover");
        assert_eq!(
            db.goto_definition(rep.file, run_pos),
            cold.goto_definition(rc.file, run_pos),
            "{label} goto"
        );
    }

    // Negative control: adding a doc comment changes item docs and must NOT be treated as empty pure trivia.
    let doc_src = format!("/// real doc\n{base}");
    let mut doc_parsed = slime_syntax::parse(FileId(0), base).module;
    if let Some(doc_edit) = slime_syntax::reparse_module_range(&mut doc_parsed, base, &doc_src) {
        assert!(
            !(doc_edit.old_items.is_empty() && doc_edit.new_item_count == 0),
            "doc comment must not use pure-trivia fast path: {doc_edit:?}"
        );
    }
}

#[test]
fn multi_pkg_app_leaf_with_import_diags_stays_fast_and_matches_cold() {
    let tmp = TempDir::new("app_leaf");
    let root = tmp.path();
    write_file(
        &root.join("slime.toml"),
        "[workspace]\nmembers = [\"packages/engine\", \"apps/app\"]\n",
    );
    write_file(
        &root.join("packages/engine/slime.toml"),
        "[package]\nname = \"engine\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &root.join("packages/engine/src/lib.slime"),
        "pub fn engine_tick() -> i32 { 42 }\n",
    );
    write_file(
        &root.join("apps/app/slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nengine = { path = \"../../packages/engine\" }\n\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n",
    );
    let (app_rules, count) = gen_rules("a", 50_000);
    let app_init = format!(
        "use engine.{{engine_tick}}\nfn app_priv() -> i32 {{ 9 }}\npub fn app_run() -> i32 {{ engine_tick() + app_priv() }}\n{app_rules}"
    );
    let app_p = root.join("apps/app/src/main.slime");
    write_file(&app_p, &app_init);

    let mut db = SlimeDb::new();
    db.load_workspace(root, TargetKind::Native).expect("load ws");

    let last = count - 1;
    let needle = format!("fn a_rule_{last}(units: i32) -> i32 {{\n    let cost = units * ");
    let pos = app_init.find(&needle).expect("needle") + needle.len();
    let end = app_init[pos..].find('\n').expect("eol") + pos;
    let edited = format!("{}17{}", &app_init[..pos], &app_init[end..]);

    let rep = db.update_overlay(&app_p, &edited);
    assert!(!rep.pub_iface_changed);
    assert!(rep.invalidated_dependents.is_empty());
    // Must reuse nearly all functions even though `app_run` has an unresolved-import diagnostic.
    assert!(
        rep.file_report.reused_defs.len() >= count,
        "expected app_leaf to reuse >= {count} defs, got reused={} rechecked={}",
        rep.file_report.reused_defs.len(),
        rep.file_report.rechecked_defs.len()
    );

    let mut cold = SlimeDb::new();
    write_file(&app_p, &edited);
    cold.load_workspace(root, TargetKind::Native).expect("cold ws");
    let cold_fid = cold.file_id(&app_p.canonicalize().expect("canon").to_string_lossy()).expect("fid");
    assert_eq!(
        db.diagnostics_json(rep.file),
        cold.diagnostics_json(cold_fid),
        "warm vs cold diagnostics mismatch on app_leaf"
    );
    let app_priv_off = edited.find("app_priv").expect("app_priv") as u32;
    assert_eq!(
        db.hover(rep.file, app_priv_off),
        cold.hover(cold_fid, app_priv_off),
        "warm vs cold hover mismatch"
    );
}

#[test]
fn leaf_edit_95k_lines_preserves_exact_cold_parity() {
    let lines = 95_000usize;
    let (rules, count) = gen_rules("r", lines);
    let init = format!("pub fn head() -> i32 {{ 1 }}\n{rules}");
    let last = count - 1;
    let needle = format!("fn r_rule_{last}(units: i32) -> i32 {{\n    let cost = units * ");
    let pos = init.find(&needle).expect("needle") + needle.len();
    let end = init[pos..].find('\n').expect("eol") + pos;

    let mut db = SlimeDb::new();
    let r0 = db.set_file("big.slime", &init);
    assert!(db.verified_mir(r0.file).is_some());

    let mut last_src = init.clone();
    for step in 0..10usize {
        last_src = format!("{}{}{}", &init[..pos], 2 + (step % 23), &init[end..]);
        let rep = db.set_file("big.slime", &last_src);
        assert!(rep.mir_reused_functions >= last, "mir reuse dropped: {rep:?}");
        assert_eq!(rep.rechecked_defs, [format!("fn:r_rule_{last}")]);
    }
    let mut cold = SlimeDb::new();
    let rc = cold.set_file("big.slime", &last_src);
    assert_eq!(db.diagnostics_json(r0.file), cold.diagnostics_json(rc.file));
    assert_eq!(
        db.verified_mir(r0.file).expect("warm mir").functions,
        cold.verified_mir(rc.file).expect("cold mir").functions
    );
}

#[test]
#[ignore = "timing breakdown for core_leaf/app_leaf/body/recovery at 100k lines"]
fn v05_stage_breakdown_100k() {
    let tmp = TempDir::new("breakdown");
    let root = tmp.path();
    write_file(
        &root.join("slime.toml"),
        "[workspace]\nmembers = [\"packages/core\", \"packages/math\", \"packages/engine\", \"apps/app\"]\n",
    );
    write_file(
        &root.join("packages/core/slime.toml"),
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &root.join("packages/math/slime.toml"),
        "[package]\nname = \"math\"\nversion = \"0.1.0\"\n\n[dependencies]\ncore = { path = \"../core\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &root.join("packages/engine/slime.toml"),
        "[package]\nname = \"engine\"\nversion = \"0.1.0\"\n\n[dependencies]\ncore = { path = \"../core\" }\nmath = { path = \"../math\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &root.join("apps/app/slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nengine = { path = \"../../packages/engine\" }\n\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n",
    );
    let per = 25_000;
    let (cr, count) = gen_rules("c", per);
    let (mr, _) = gen_rules("m", per);
    let (er, _) = gen_rules("e", per);
    let (ar, _) = gen_rules("a", per);
    let core_src = format!(
        "// \n@copy pub struct Point {{ pub x: i32, pub y: i32 }}\nfn core_priv() -> i32 {{ 7 }}\npub fn core_used(x: i32) -> i32 {{ x + core_priv() }}\n{cr}"
    );
    let app_src = format!(
        "use engine.{{engine_tick}}\nfn app_priv() -> i32 {{ 9 }}\npub fn app_run() -> i32 {{ engine_tick() + app_priv() }}\n{ar}"
    );
    let core_p = root.join("packages/core/src/lib.slime");
    let app_p = root.join("apps/app/src/main.slime");
    write_file(&core_p, &core_src);
    write_file(
        &root.join("packages/math/src/lib.slime"),
        &format!("use core.{{Point, core_used}}\npub fn math_read_x(p: Point) -> i32 {{ p.x + core_used(3) }}\n{mr}"),
    );
    write_file(
        &root.join("packages/engine/src/lib.slime"),
        &format!("use core.{{Point}}\nuse math.{{math_read_x}}\npub fn engine_tick() -> i32 {{ math_read_x(Point {{ x: 1, y: 2 }}) }}\n{er}"),
    );
    write_file(&app_p, &app_src);

    let mut db = SlimeDb::new();
    let t = Instant::now();
    db.load_workspace(root, TargetKind::Native).expect("load");
    let cold_ms = t.elapsed().as_secs_f64() * 1000.0;

    let app_fid = db.file_id(&app_p.canonicalize().expect("c").to_string_lossy()).expect("f");
    let app_diags = db.diagnostics(app_fid);
    eprintln!("cold_ms={cold_ms:.2} app_diags={}", app_diags.len());
    for d in app_diags.iter().take(5) {
        eprintln!("  app_diag: {:?} {}", d.code, d.message);
    }

    let last = count - 1;
    let edit_last = |orig: &str, prefix: &str, val: usize| {
        let needle = format!("fn {prefix}_rule_{last}(units: i32) -> i32 {{\n    let cost = units * ");
        let pos = orig.find(&needle).expect("n") + needle.len();
        let end = orig[pos..].find('\n').expect("e") + pos;
        format!("{}{val}{}", &orig[..pos], &orig[end..])
    };
    let t = Instant::now();
    let r = db.update_overlay(&core_p, edit_last(&core_src, "c", 19));
    eprintln!("core_leaf_us={} reused={} rechecked={} mir_reused={}", t.elapsed().as_micros(), r.file_report.reused_defs.len(), r.file_report.rechecked_defs.len(), r.file_report.mir_reused_functions);
    let t = Instant::now();
    let r = db.update_overlay(&app_p, edit_last(&app_src, "a", 19));
    eprintln!("app_leaf_us={} reused={} rechecked={} mir_reused={} check_skipped={}", t.elapsed().as_micros(), r.file_report.reused_defs.len(), r.file_report.rechecked_defs.len(), r.file_report.mir_reused_functions, r.file_report.check_skipped);
}
