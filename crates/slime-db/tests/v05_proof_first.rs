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

    // Inspect body byte_delta=+1 vs byte_delta=0 and invalid->clean recovery on core_cur.
    let core_cur = edit_last(&core_src, "c", 19);
    let b0 = core_cur.replacen("fn core_priv() -> i32 { 7 }", "fn core_priv() -> i32 { 10 }", 1);
    let b1 = core_cur.replacen("fn core_priv() -> i32 { 7 }", "fn core_priv() -> i32 { 12 }", 1);
    let bad = core_cur.replacen("fn core_priv() -> i32 { 7 }", "fn core_priv() -> i32 { true }", 1);
    let rec = core_cur.replacen("fn core_priv() -> i32 { 7 }", "fn core_priv() -> i32 { 14 }", 1);
    for (label, next) in [("body_grow_1", b0), ("body_same", b1), ("break_core", bad), ("recover_core", rec)] {
        let t = Instant::now();
        let r = db.update_overlay(&core_p, next);
        eprintln!(
            "{label}_us={} reused={} rechecked={} mir_reused={} check_skipped={} cache_hit={}",
            t.elapsed().as_micros(),
            r.file_report.reused_defs.len(),
            r.file_report.rechecked_defs.len(),
            r.file_report.mir_reused_functions,
            r.file_report.check_skipped,
            r.file_report.cache_hit,
        );
    }
    // Check 250k-line single-file leaf edit components (pure syntax vs db).
    let (big_rules, big_count) = gen_rules("b", 250_000);
    let big_init = format!("fn head() -> i32 {{ 7 }}\n{big_rules}");
    let last_big = big_count - 1;
    let needle = format!("fn b_rule_{last_big}(units: i32) -> i32 {{\n    let cost = units * ");
    let pos = big_init.find(&needle).expect("n") + needle.len();
    let end = big_init[pos..].find('\n').expect("e") + pos;
    let big_edited = format!("{}19{}", &big_init[..pos], &big_init[end..]);
    let t = Instant::now();
    let mut parsed = slime_syntax::parse(FileId(0), &big_init).module;
    let parse_ms = t.elapsed().as_secs_f64() * 1000.0;
    let t = Instant::now();
    let _ = slime_syntax::reparse_module_range(&mut parsed, &big_init, &big_edited).expect("reparse");
    let reparse_us = t.elapsed().as_micros();
    let mut sdb = SlimeDb::new();
    sdb.set_file("b.slime", &big_init);
    let t = Instant::now();
    let r = sdb.set_file("b.slime", &big_edited);
    let db_leaf_us = t.elapsed().as_micros();
    eprintln!("250k_single parse_ms={parse_ms:.2} reparse_us={reparse_us} db_leaf_us={db_leaf_us} mir_reused={}", r.mir_reused_functions);
    let big_head_grow = big_edited.replacen("fn head() -> i32 { 7 }", "fn head() -> i32 { 10 }", 1);
    let t = Instant::now();
    let r = sdb.set_file("b.slime", &big_head_grow);
    eprintln!("250k_single head_grow_us={} mir_reused={}", t.elapsed().as_micros(), r.mir_reused_functions);
    let big_head_same = big_edited.replacen("fn head() -> i32 { 7 }", "fn head() -> i32 { 12 }", 1);
    let t = Instant::now();
    let r = sdb.set_file("b.slime", &big_head_same);
    eprintln!("250k_single head_same_us={} mir_reused={}", t.elapsed().as_micros(), r.mir_reused_functions);
}

#[test]
fn parallel_load_workspace_matches_sequential_across_worker_counts() {
    let tmp = TempDir::new("parallel_det");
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
    let (cr, _) = gen_rules("c", 2_000);
    let (mr, _) = gen_rules("m", 2_000);
    let (er, _) = gen_rules("e", 2_000);
    let (ar, _) = gen_rules("a", 2_000);
    write_file(
        &root.join("packages/core/src/lib.slime"),
        &format!("@copy pub struct Point {{ pub x: i32, pub y: i32 }}\npub fn core_used(x: i32) -> i32 {{ x + 1 }}\n{cr}"),
    );
    write_file(
        &root.join("packages/math/src/lib.slime"),
        &format!("use core.{{Point, core_used}}\npub fn math_fn(p: Point) -> i32 {{ p.x + core_used(2) }}\n{mr}"),
    );
    write_file(
        &root.join("packages/engine/src/lib.slime"),
        &format!("use core.{{Point}}\nuse math.{{math_fn}}\npub fn engine_tick() -> i32 {{ math_fn(Point {{ x: 1, y: 2 }}) }}\n{er}"),
    );
    write_file(
        &root.join("apps/app/src/main.slime"),
        &format!("use engine.{{engine_tick}}\npub fn app_run() -> i32 {{ engine_tick() }}\n{ar}"),
    );

    let snapshot = |workers: usize| {
        let mut db = SlimeDb::new();
        db.set_worker_count(workers);
        let loaded = db.load_workspace(root, TargetKind::Native).expect("load");
        let files: Vec<_> = loaded
            .iter()
            .map(|name| {
                let rel = if name == "app" {
                    "apps/app/src/main.slime".to_owned()
                } else {
                    format!("packages/{name}/src/lib.slime")
                };
                let canon = root.join(rel).canonicalize().expect("canon").to_string_lossy().into_owned();
                let fid = db.file_id(&canon).expect("fid");
                (
                    name.clone(),
                    fid,
                    db.diagnostics_json(fid),
                    db.document_symbols(fid),
                    db.verified_mir(fid).map(|m| m.functions.clone()),
                    db.hover(fid, 10),
                    db.goto_definition(fid, 10),
                )
            })
            .collect();
        (loaded, files)
    };

    let base = snapshot(1);
    for w in [2, 4, 8] {
        assert_eq!(snapshot(w), base, "output differed at worker_count={w}");
    }
}

#[test]
#[ignore = "V05 1M cold scaling and 4M warm edit benchmark"]
fn v05_cold_scaling_and_4m_benchmark() {
    let tmp = TempDir::new("scale_4m");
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
    let per_pkg = 250_000usize;
    let (cr, count) = gen_rules("c", per_pkg);
    let (mr, _) = gen_rules("m", per_pkg);
    let (er, _) = gen_rules("e", per_pkg);
    let (ar, _) = gen_rules("a", per_pkg);
    let core_init = format!("// \n@copy pub struct Point {{ pub x: i32, pub y: i32 }}\nfn core_priv() -> i32 {{ 7 }}\npub fn core_used(x: i32) -> i32 {{ x + core_priv() }}\n{cr}");
    let core_p = root.join("packages/core/src/lib.slime");
    let app_p = root.join("apps/app/src/main.slime");
    let app_init = format!("use engine.{{engine_tick}}\nfn app_priv() -> i32 {{ 9 }}\npub fn app_run() -> i32 {{ engine_tick() + app_priv() }}\n{ar}");
    write_file(&core_p, &core_init);
    write_file(
        &root.join("packages/math/src/lib.slime"),
        &format!("use core.{{Point, core_used}}\npub fn math_read_x(p: Point) -> i32 {{ p.x + core_used(3) }}\n{mr}"),
    );
    write_file(
        &root.join("packages/engine/src/lib.slime"),
        &format!("use core.{{Point}}\nuse math.{{math_read_x}}\npub fn engine_tick() -> i32 {{ math_read_x(Point {{ x: 1, y: 2 }}) }}\n{er}"),
    );
    write_file(&app_p, &app_init);
    let total_lines = core_init.lines().count() + app_init.lines().count() + mr.lines().count() + er.lines().count() + 4;
    for w in [1, 4] {
        let mut db = SlimeDb::new();
        db.set_worker_count(w);
        let t = Instant::now();
        let loaded = db.load_workspace(root, TargetKind::Native).expect("load");
        assert_eq!(loaded.len(), 4);
        eprintln!("v05_1m_cold lines={total_lines} workers={w} cold_ms={:.2}", t.elapsed().as_secs_f64() * 1000.0);
    }
    // Check 1M clean body/leaf/app_leaf edits (keeping earlier mutations in sync).
    let mut db = SlimeDb::new();
    db.set_worker_count(4);
    db.load_workspace(root, TargetKind::Native).expect("load");
    let last = count - 1;
    let edit_rule = |src: &str, prefix: &str, val: usize| {
        let needle = format!("fn {prefix}_rule_{last}(units: i32) -> i32 {{\n    let cost = units * ");
        let pos = src.find(&needle).expect("needle") + needle.len();
        let end = src[pos..].find('\n').expect("eol") + pos;
        format!("{}{val}{}", &src[..pos], &src[end..])
    };
    let mut core_cur = core_init;
    let mut leaf_us = Vec::new();
    for step in 0..20usize {
        core_cur = edit_rule(&core_cur, "c", 2 + (step % 23));
        let t = Instant::now();
        let rep = db.update_overlay(&core_p, &core_cur);
        leaf_us.push(t.elapsed().as_micros() as u64);
        assert!(!rep.pub_iface_changed);
    }
    let mut body_us = Vec::new();
    let mut prev_priv = 7usize;
    for step in 0..20usize {
        let next_priv = 10 + (step % 80);
        core_cur = core_cur.replacen(
            &format!("fn core_priv() -> i32 {{ {prev_priv} }}"),
            &format!("fn core_priv() -> i32 {{ {next_priv} }}"),
            1,
        );
        prev_priv = next_priv;
        let t = Instant::now();
        let rep = db.update_overlay(&core_p, &core_cur);
        body_us.push(t.elapsed().as_micros() as u64);
        assert!(!rep.pub_iface_changed);
    }
    let mut app_cur = app_init;
    let mut app_leaf_us = Vec::new();
    for step in 0..20usize {
        app_cur = edit_rule(&app_cur, "a", 2 + (step % 23));
        let t = Instant::now();
        let rep = db.update_overlay(&app_p, &app_cur);
        app_leaf_us.push(t.elapsed().as_micros() as u64);
        assert!(!rep.pub_iface_changed);
    }
    let stats = |mut v: Vec<u64>| {
        v.sort_unstable();
        let n = v.len();
        (v[n / 2], v[(n * 95) / 100], v[n - 1])
    };
    eprintln!(
        "v05_1m_edits lines={total_lines} p50,p95,max_us core_leaf={:?} body={:?} app_leaf={:?}",
        stats(leaf_us),
        stats(body_us),
        stats(app_leaf_us)
    );
}

#[cfg(target_os = "linux")]
fn rss_bytes() -> u64 {
    let text = fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let pages: u64 = text.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    pages.saturating_mul(4096)
}

#[cfg(target_os = "macos")]
fn rss_bytes() -> u64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok();
    out.and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0)
        .saturating_mul(1024)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn rss_bytes() -> u64 {
    0
}

#[test]
#[ignore = "V05 4M-line 16-package workspace benchmark"]
fn v05_4m_workspace_benchmark() {
    let tmp = TempDir::new("scale_4m_16pkg");
    let root = tmp.path();
    let pkg_count = 16usize;
    let per_pkg = 250_000usize;
    let mut members = Vec::with_capacity(pkg_count);
    let mut pkg_paths = Vec::with_capacity(pkg_count);
    let mut total_lines = 0usize;
    let mut first_src = String::new();
    let mut count = 0usize;
    for idx in 0..pkg_count {
        let name = format!("p{idx}");
        let rel = format!("packages/{name}");
        members.push(format!("\"{rel}\""));
        write_file(
            &root.join(format!("{rel}/slime.toml")),
            &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n"),
        );
        let (rules, n) = gen_rules(&format!("p{idx}"), per_pkg);
        if idx == 0 {
            count = n;
        }
        let src = format!(
            "fn p{idx}_priv() -> i32 {{ 7 }}\npub fn p{idx}_pub(x: i32) -> i32 {{ x + p{idx}_priv() }}\n{rules}"
        );
        total_lines += src.lines().count();
        let path = root.join(format!("{rel}/src/lib.slime"));
        write_file(&path, &src);
        if idx == 0 {
            first_src = src;
        }
        pkg_paths.push(path);
    }
    write_file(
        &root.join("slime.toml"),
        &format!("[workspace]\nmembers = [{}]\n", members.join(", ")),
    );
    let mut db = SlimeDb::new();
    db.set_worker_count(4);
    let t = Instant::now();
    let loaded = db.load_workspace(root, TargetKind::Native).expect("load 4m");
    let cold_ms = t.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(loaded.len(), pkg_count);
    let rss_cold = rss_bytes();

    let last = count - 1;
    let edit_rule = |src: &str, val: usize| {
        let needle = format!("fn p0_rule_{last}(units: i32) -> i32 {{\n    let cost = units * ");
        let pos = src.find(&needle).expect("needle") + needle.len();
        let end = src[pos..].find('\n').expect("eol") + pos;
        format!("{}{val}{}", &src[..pos], &src[end..])
    };
    let mut cur = first_src;
    let mut leaf_us = Vec::new();
    for step in 0..30usize {
        cur = edit_rule(&cur, 2 + (step % 23));
        let t = Instant::now();
        let rep = db.update_overlay(&pkg_paths[0], &cur);
        leaf_us.push(t.elapsed().as_micros() as u64);
        assert!(!rep.pub_iface_changed);
    }
    let mut body_us = Vec::new();
    let mut prev_priv = 7usize;
    for step in 0..30usize {
        let next_priv = 10 + (step % 80);
        cur = cur.replacen(
            &format!("fn p0_priv() -> i32 {{ {prev_priv} }}"),
            &format!("fn p0_priv() -> i32 {{ {next_priv} }}"),
            1,
        );
        prev_priv = next_priv;
        let t = Instant::now();
        let rep = db.update_overlay(&pkg_paths[0], &cur);
        body_us.push(t.elapsed().as_micros() as u64);
        assert!(!rep.pub_iface_changed);
    }
    let p0_fid = db
        .file_id(&pkg_paths[0].canonicalize().expect("c").to_string_lossy())
        .expect("fid");
    let mut cold = SlimeDb::new();
    let rc = cold.set_file("p0.slime", &cur);
    let warm_diags = db
        .diagnostics_json(p0_fid)
        .replace(&format!("\"file_id\":{}", p0_fid.0), "\"file_id\":0");
    assert_eq!(warm_diags, cold.diagnostics_json(rc.file));

    let pct = |mut v: Vec<u64>| {
        v.sort_unstable();
        let n = v.len();
        (v[n / 2], v[(n * 95) / 100], v[(n * 99) / 100], v[n - 1])
    };
    eprintln!(
        "v05_4m lines={total_lines} pkgs={pkg_count} cold_4w_ms={cold_ms:.2} rss_cold_bytes={rss_cold} rss_end_bytes={} p50,p95,p99,max_us leaf={:?} body={:?}",
        rss_bytes(),
        pct(leaf_us),
        pct(body_us)
    );
}

#[test]
#[ignore = "V05 10,000-edit RSS plateau verification at 100k lines"]
fn v05_10k_edit_rss_plateau_100k() {
    let tmp = TempDir::new("rss_10k");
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
    let per = 25_000usize;
    let (cr, count) = gen_rules("c", per);
    let (mr, _) = gen_rules("m", per);
    let (er, _) = gen_rules("e", per);
    let (ar, _) = gen_rules("a", per);
    let core_p = root.join("packages/core/src/lib.slime");
    let mut core_cur = format!("// \n@copy pub struct Point {{ pub x: i32, pub y: i32 }}\nfn core_priv() -> i32 {{ 7 }}\npub fn core_used(x: i32) -> i32 {{ x + core_priv() }}\n{cr}");
    write_file(&core_p, &core_cur);
    write_file(
        &root.join("packages/math/src/lib.slime"),
        &format!("use core.{{Point, core_used}}\npub fn math_read_x(p: Point) -> i32 {{ p.x + core_used(3) }}\n{mr}"),
    );
    write_file(
        &root.join("packages/engine/src/lib.slime"),
        &format!("use core.{{Point}}\nuse math.{{math_read_x}}\npub fn engine_tick() -> i32 {{ math_read_x(Point {{ x: 1, y: 2 }}) }}\n{er}"),
    );
    write_file(
        &root.join("apps/app/src/main.slime"),
        &format!("use engine.{{engine_tick}}\npub fn app_run() -> i32 {{ engine_tick() }}\n{ar}"),
    );

    let mut db = SlimeDb::new();
    db.set_worker_count(4);
    db.load_workspace(root, TargetKind::Native).expect("load");
    let last = count - 1;
    let needle = format!("fn c_rule_{last}(units: i32) -> i32 {{\n    let cost = units * ");
    let mut prev_priv = 7usize;
    let mut rss_warm = 0u64;
    let mut rss_mid = 0u64;
    for step in 0..10_000usize {
        if step % 2 == 0 {
            let pos = core_cur.find(&needle).expect("needle") + needle.len();
            let end = core_cur[pos..].find('\n').expect("eol") + pos;
            core_cur = format!("{}{}{}", &core_cur[..pos], 2 + (step % 23), &core_cur[end..]);
        } else {
            let next_priv = 10 + (step % 80);
            core_cur = core_cur.replacen(
                &format!("fn core_priv() -> i32 {{ {prev_priv} }}"),
                &format!("fn core_priv() -> i32 {{ {next_priv} }}"),
                1,
            );
            prev_priv = next_priv;
        }
        let rep = db.update_overlay(&core_p, &core_cur);
        assert!(!rep.pub_iface_changed);
        if step == 199 {
            rss_warm = rss_bytes();
        } else if step == 4_999 {
            rss_mid = rss_bytes();
        }
    }
    let rss_end = rss_bytes();
    let growth_pct = if rss_warm > 0 {
        ((rss_end as f64 - rss_warm as f64) / rss_warm as f64) * 100.0
    } else {
        0.0
    };
    eprintln!(
        "v05_rss_10k rss_warm_bytes={rss_warm} rss_mid_bytes={rss_mid} rss_end_bytes={rss_end} growth_pct={growth_pct:.2}%"
    );
    assert!(rss_end <= 2 * 1024 * 1024 * 1024, "RSS exceeded 2 GiB: {rss_end}");
}

#[test]
fn round1_review_regressions_gpu_lowering_and_trivia_atomicity() {
    // 1. Check-only fast path must not suppress lower_to_gpu when old.verified is None.
    let v1 = "fn helper(x: f32) -> f32 { x + 1.0 }\n@gpu(compute)\nfn kern(x: f32) { let _v = helper(x); }\n";
    let v2 = "fn helper(x: f32) -> f32 { let s = \"nope\"; x + 1.0 }\n@gpu(compute)\nfn kern(x: f32) { let _v = helper(x); }\n";
    let mut db = SlimeDb::new();
    let _ = db.set_file("gpu.slime", v1);
    let r2 = db.set_file("gpu.slime", v2);
    let mut cold = SlimeDb::new();
    let rc = cold.set_file("gpu.slime", v2);
    assert_eq!(
        db.diagnostics_json(r2.file),
        cold.diagnostics_json(rc.file),
        "incremental GPU lowering diagnostics must match cold"
    );

    // 2. Variable-length trivia edit on a file containing const scopes must not corrupt index/HIR.
    let c1 = "const LIMIT: i32 = 4\npub fn use_limit(x: i32) -> i32 { x + LIMIT }\n";
    let c2 = "// leading longer comment\nconst LIMIT: i32 = 4\npub fn use_limit(x: i32) -> i32 { x + LIMIT }\n";
    let mut db = SlimeDb::new();
    let _ = db.set_file("c.slime", c1);
    let rc2 = db.set_file("c.slime", c2);
    let mut cold = SlimeDb::new();
    let rcc = cold.set_file("c.slime", c2);
    assert_eq!(db.document_symbols(rc2.file), cold.document_symbols(rcc.file));
    let off = c2.find("use_limit").expect("use_limit") as u32;
    assert_eq!(db.hover(rc2.file, off), cold.hover(rcc.file, off));
    assert_eq!(db.goto_definition(rc2.file, off), cold.goto_definition(rcc.file, off));

    // 3. Variable-length trivia edit with a user impl targeting a std type shifts impl span cleanly.
    let i1 = "pub struct Boxed { pub v: i32 }\npub fn get(b: Boxed) -> i32 { b.v }\n";
    let i2 = "// shift impl\npub struct Boxed { pub v: i32 }\npub fn get(b: Boxed) -> i32 { b.v }\n";
    let mut db = SlimeDb::new();
    let _ = db.set_file("imp.slime", i1);
    let ri2 = db.set_file("imp.slime", i2);
    let mut cold = SlimeDb::new();
    let ric = cold.set_file("imp.slime", i2);
    assert_eq!(db.document_symbols(ri2.file), cold.document_symbols(ric.file));
    let go = i2.find("get").expect("get") as u32;
    assert_eq!(db.hover(ri2.file, go), cold.hover(ric.file, go));
}

#[test]
#[ignore = "V05 high-volume 1,000,000 randomized edits differential parity campaign"]
fn v05_1m_random_edits_differential() {
    let total_edits: usize = std::env::var("SLIME_V05_DIFF_EDITS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1_000_000);
    let workers = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1)
        .min(16);
    let t0 = Instant::now();
    std::thread::scope(|scope| {
        let per = total_edits.div_ceil(workers);
        let handles: Vec<_> = (0..workers)
            .map(|w| {
                scope.spawn(move || {
                    let start = w * per;
                    let end = (start + per).min(total_edits);
                    let mut rng = 0x9e37_79b9_7f4a_7c15u64 ^ ((w as u64).wrapping_add(1) * 0xbf58_476d_1ce4_e5b9);
                    let mut db = SlimeDb::new();
                    let render = |comment_len: usize, pval: u32, hval: u32, sig2: bool, broken: bool, extra_field: bool| {
                        let pad = "x".repeat(comment_len);
                        let field = if extra_field { ", pub z: i32" } else { "" };
                        let ret_expr = if broken {
                            "true".to_owned()
                        } else if sig2 {
                            format!("helper(x, {hval}) + {pval}")
                        } else {
                            format!("helper(x) + {pval}")
                        };
                        let hsig = if sig2 {
                            "fn helper(a: i32, b: i32) -> i32 { a + b + 1 }"
                        } else {
                            "fn helper(a: i32) -> i32 { a + 1 }"
                        };
                        format!(
                            "// {pad}\n@copy pub struct P {{ pub x: i32{field} }}\n{hsig}\npub fn caller(x: i32) -> i32 {{ {ret_expr} }}\npub fn leaf(u: i32) -> i32 {{ u * {} }}\n",
                            (pval % 17) + 2
                        )
                    };
                    let mut comment_len = 2usize;
                    let mut pval = 3u32;
                    let mut hval = 5u32;
                    let mut sig2 = false;
                    let mut broken = false;
                    let mut extra_field = false;
                    let init = render(comment_len, pval, hval, sig2, broken, extra_field);
                    let _ = db.set_file("rand.slime", &init);
                    let mut done = 0usize;
                    for step in start..end {
                        rng ^= rng << 13;
                        rng ^= rng >> 7;
                        rng ^= rng << 17;
                        match rng % 7 {
                            0 | 1 => pval = (rng as u32 % 900) + 1,
                            2 => hval = (rng as u32 % 90) + 1,
                            3 => comment_len = (rng as usize % 32) + 1,
                            4 => sig2 = !sig2,
                            5 => broken = !broken,
                            _ => extra_field = !extra_field,
                        }
                        let src = render(comment_len, pval, hval, sig2, broken, extra_field);
                        let rep = db.set_file("rand.slime", &src);
                        // Compare diagnostics, MIR functions, symbols, hover, and goto vs clean build on every edit.
                        let mut cold = SlimeDb::new();
                        let rc = cold.set_file("rand.slime", &src);
                        assert_eq!(db.diagnostics_json(rep.file), cold.diagnostics_json(rc.file), "w={w} step={step}");
                        assert_eq!(
                            db.verified_mir(rep.file).map(|m| &m.functions),
                            cold.verified_mir(rc.file).map(|m| &m.functions),
                            "w={w} step={step} mir"
                        );
                        assert_eq!(db.document_symbols(rep.file), cold.document_symbols(rc.file), "w={w} step={step} sym");
                        let off = src.find("caller").expect("caller") as u32;
                        assert_eq!(db.hover(rep.file, off), cold.hover(rc.file, off), "w={w} step={step} hover");
                        assert_eq!(db.goto_definition(rep.file, off), cold.goto_definition(rc.file, off), "w={w} step={step} goto");
                        done += 1;
                    }
                    done
                })
            })
            .collect();
        let sum: usize = handles.into_iter().map(|h| h.join().expect("worker")).sum();
        assert_eq!(sum, total_edits);
    });
    let elapsed_s = t0.elapsed().as_secs_f64();
    eprintln!(
        "v05_random_diff total_edits={total_edits} diffs=0 workers={workers} elapsed_s={elapsed_s:.2} edits_per_sec={:.0}",
        total_edits as f64 / elapsed_s
    );
}

#[test]
fn mini_check_callee_stub_matches_cold_check() {
    let mut db = SlimeDb::new();
    let v1 = "\
fn helper(a: i32) -> i32 { a + 1 }
fn helper2(a: i32, b: i32) -> i32 { a * b }
pub fn caller(x: i32) -> i32 { helper(x) + 1 }
";
    let v2 = "\
fn helper(a: i32) -> i32 { a + 1 }
fn helper2(a: i32, b: i32) -> i32 { a * b }
pub fn caller(x: i32) -> i32 {
    let y = helper(x)
    helper2(y, 3) + 2
}
";
    let v3 = "\
fn helper(a: i32) -> i32 { a + 1 }
fn helper2(a: i32, b: i32) -> i32 { a * b }
pub fn caller(x: i32) -> i32 {
    let y = helper(x, 99)
    helper2(y, 3) + 2
}
";
    let _ = db.set_file("callee_mini.slime", v1);
    for src in [v2, v3, v2] {
        let rep = db.set_file("callee_mini.slime", src);
        let mut cold = SlimeDb::new();
        let rc = cold.set_file("callee_mini.slime", src);
        assert_eq!(db.diagnostics_json(rep.file), cold.diagnostics_json(rc.file));
        assert_eq!(
            db.verified_mir(rep.file).map(|m| &m.functions),
            cold.verified_mir(rc.file).map(|m| &m.functions)
        );
        assert_eq!(db.document_symbols(rep.file), cold.document_symbols(rc.file));
        let off = src.find("caller").expect("caller") as u32;
        assert_eq!(db.hover(rep.file, off), cold.hover(rc.file, off));
        assert_eq!(db.goto_definition(rep.file, off), cold.goto_definition(rc.file, off));
    }
}
