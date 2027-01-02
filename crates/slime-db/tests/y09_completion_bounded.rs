//! Regression & latency test for bounded `legal_next_calls` completions at 1M lines (Y09).

use std::collections::BTreeSet;
use std::time::Instant;

use slime_db::SlimeDb;
use slime_pkg::TargetKind;

#[test]
fn legal_next_calls_matches_unbounded_reference_semantics() {
    let mut db = SlimeDb::new();

    // Small file (<= 256 unique items): prefix does NOT filter out other completions.
    let small = "fn alpha() -> i32 { 1 }\nfn beta() -> i32 { 2 }\nfn run() -> i32 { al }\n";
    let fid = db.set_file("small.slime", small).file;
    let off = (small.find("al }").expect("small offset") + 2) as u32;
    let next = db.legal_next_calls(fid, off);
    let labels: BTreeSet<&str> = next.calls.iter().map(|c| c.label.as_str()).collect();
    let expected: BTreeSet<String> = db
        .completions_cross_pkg(fid, off)
        .into_iter()
        .map(|c| c.label)
        .collect();
    assert!(expected.len() <= 256, "expected small file <= 256 items");
    assert_eq!(labels.len(), expected.len());
    assert!(labels.contains("beta"), "small file should stay unfiltered");

    // Large file (> 256 unique items): prefix filters case-insensitively and caps at 256.
    let mut big = String::from("fn AlphaTarget() -> i32 { 0 }\nfn alpha_two() -> i32 { 1 }\n");
    for i in 0..320 {
        big.push_str(&format!("fn z_item_{i}() -> i32 {{ {i} }}\n"));
    }
    big.push_str("fn run() -> i32 {\n    ALPH\n}\n");
    let big_id = db.set_file("big.slime", &big).file;
    let big_off = (big.find("ALPH").expect("ALPH offset") + 4) as u32;
    let big_next = db.legal_next_calls(big_id, big_off);
    let big_labels: Vec<&str> = big_next.calls.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(big_labels, vec!["AlphaTarget", "alpha_two"]);

    // Large file without prefix caps strictly at 256 and matches first 256 unique labels.
    let empty_off = (big.find("    ALPH").expect("empty offset") + 4) as u32;
    let mut ref_labels: Vec<String> = db
        .completions_cross_pkg(big_id, empty_off)
        .into_iter()
        .map(|c| c.label)
        .collect();
    ref_labels.truncate(256);
    ref_labels.sort();
    let mut got_labels: Vec<String> = db
        .legal_next_calls(big_id, empty_off)
        .calls
        .into_iter()
        .map(|c| c.label)
        .collect();
    got_labels.sort();
    assert_eq!(got_labels, ref_labels);
}

#[test]
fn legal_next_calls_on_cross_pkg_overflow_and_1m_line_file() {
    let tmp = std::env::temp_dir().join(format!("slime_y09_comp_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let dep = tmp.join("dep");
    let app = tmp.join("app");
    std::fs::create_dir_all(dep.join("src")).expect("create dep src");
    std::fs::create_dir_all(app.join("src")).expect("create app src");
    std::fs::write(
        dep.join("slime.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write dep manifest");
    let mut dep_src = String::from("pub fn needle_dep() -> i32 { 7 }\n");
    for i in 0..260 {
        dep_src.push_str(&format!("pub fn dep_fn_{i}() -> i32 {{ {i} }}\n"));
    }
    std::fs::write(dep.join("src/lib.slime"), dep_src).expect("write dep lib");
    std::fs::write(
        app.join("slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[dependencies]\ndep = { path = \"../dep\" }\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write app manifest");
    let app_src = "use dep.needle_dep\npub fn main() -> i32 {\n    need\n}\n";
    let app_path = app.join("src/lib.slime");
    std::fs::write(&app_path, app_src).expect("write app lib");

    let mut db = SlimeDb::new();
    db.load_workspace(&app, TargetKind::Native).expect("load workspace");
    let app_key = std::fs::canonicalize(&app_path)
        .expect("canonicalize app")
        .to_string_lossy()
        .into_owned();
    let fid = db.file_id(&app_key).expect("app file id");
    let off = (app_src.find("need\n").expect("need offset") + 4) as u32;
    let next = db.legal_next_calls(fid, off);
    let labels: Vec<&str> = next.calls.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels, vec!["needle_dep"]);
    let _ = std::fs::remove_dir_all(&tmp);

    // 1M-line single file (200k functions x 5 lines) matching `prove_y09.py`.
    let mut million = String::with_capacity(14_000_000);
    million.push_str("/// Anchor helper.\nfn target_fn(x: i32, y: i32) -> i32 {\n    x + y\n}\n");
    for i in 0..200_000 {
        million.push_str(&format!(
            "fn g{i}(a: i32) -> i32 {{\n    let b = a + {}\n    let c = b * 2\n    c\n}}\n",
            i % 97
        ));
    }
    let mut db_1m = SlimeDb::new();
    let mid = db_1m.set_file("million.slime", &million).file;
    let moff = (million.find("    x + y").expect("target offset") + 4) as u32;
    let t0 = Instant::now();
    let mnext = db_1m.legal_next_calls(mid, moff);
    let no_prefix_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(mnext.calls.len(), 256);

    let poff = (million.find("fn g19999").expect("g19999 offset") + 7) as u32;
    let t1 = Instant::now();
    let pnext = db_1m.legal_next_calls(mid, poff);
    let prefix_ms = t1.elapsed().as_secs_f64() * 1000.0;
    assert!(pnext.calls.iter().any(|c| c.label == "g19999"));
    eprintln!(
        "Y09_COMPLETION_1M: no_prefix={no_prefix_ms:.2}ms prefix={prefix_ms:.2}ms"
    );
}
