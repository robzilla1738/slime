//! Independent adversarial review tests for Y09 lazy zero-clone CompletionCollector (`ca31e743`).
//!
//! Written from `git diff 6279f4db...ca31e743 -- crates/slime-db/src` alone (before reading
//! `y09_completion_bounded.rs` or `docs/v0.1.0/evidence/orders/Y09/helium-closures.md`).

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_db::SlimeDb;
use slime_pkg::TargetKind;

fn ref_bounded_labels(db: &SlimeDb, file: slime_diagnostics::FileId, offset: u32, prefix: Option<&str>) -> Vec<String> {
    let mut raw = db.completions_cross_pkg(file, offset);
    if raw.len() > 256 {
        if let Some(pre) = prefix {
            let low = pre.to_ascii_lowercase();
            raw.retain(|it| it.label.to_ascii_lowercase().starts_with(&low));
        }
        if raw.len() > 256 {
            raw.truncate(256);
        }
    }
    let mut out: Vec<String> = raw.into_iter().map(|it| it.label).collect();
    out.sort();
    out
}

fn next_call_labels(db: &SlimeDb, file: slime_diagnostics::FileId, offset: u32) -> Vec<String> {
    let mut out: Vec<String> = db
        .legal_next_calls(file, offset)
        .calls
        .into_iter()
        .map(|c| c.label)
        .collect();
    out.sort();
    out
}

fn unique_temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime_rev_y09_{tag}_{}_{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn bounded_matches_unbounded_with_prefix_past_256_and_ascii_ci() {
    let mut src = String::new();
    for i in 0..320 {
        src.push_str(&format!("fn filler_{i}(x: i32) -> i32 {{ x }}\n"));
    }
    // Place mixed-case matches strictly past the 256th symbol.
    src.push_str("fn Mix_alpha(x: i32) -> i32 { x }\n");
    src.push_str("fn MIX_beta(x: i32) -> i32 { x }\n");
    src.push_str("fn mix_gamma(x: i32) -> i32 { x }\n");
    src.push_str("fn unique_exact_name(x: i32) -> i32 { x }\n");
    src.push_str("fn driver(filler_0: i32) -> i32 {\n");
    src.push_str("    mIx_\n");
    src.push_str("    unique_exact_name\n");
    src.push_str("    zzz_no_match\n");
    src.push_str("    \n");
    src.push_str("}\n");

    let mut db = SlimeDb::new();
    let rep = db.set_file("many.slime", &src);

    let cases: [(&str, Option<&str>); 4] = [
        ("mIx_", Some("mIx_")),
        ("unique_exact_name", Some("unique_exact_name")),
        ("zzz_no_match", Some("zzz_no_match")),
        ("    \n}", None),
    ];
    for (needle, prefix) in cases {
        let base = src.find(needle).expect("needle") as u32;
        let off = if prefix.is_some() {
            base + needle.len() as u32
        } else {
            base + 4
        };
        let got = next_call_labels(&db, rep.file, off);
        let want = ref_bounded_labels(&db, rep.file, off, prefix);
        assert_eq!(got, want, "mismatch for prefix={prefix:?}");

        // Verify no duplicates ever appear.
        let uniq: BTreeSet<&str> = got.iter().map(String::as_str).collect();
        assert_eq!(uniq.len(), got.len(), "duplicate completion for prefix={prefix:?}");
    }

    let mix_off = (src.find("mIx_").expect("mIx_") + 4) as u32;
    let mix_got = next_call_labels(&db, rep.file, mix_off);
    assert_eq!(mix_got, vec!["MIX_beta", "Mix_alpha", "mix_gamma"]);

    let exact_off = (src.find("unique_exact_name\n").expect("exact") + "unique_exact_name".len()) as u32;
    assert_eq!(next_call_labels(&db, rep.file, exact_off), vec!["unique_exact_name"]);

    let miss_off = (src.find("zzz_no_match").expect("miss") + "zzz_no_match".len()) as u32;
    assert!(next_call_labels(&db, rep.file, miss_off).is_empty());

    let empty_off = (src.find("    \n}").expect("empty") + 4) as u32;
    assert_eq!(next_call_labels(&db, rep.file, empty_off).len(), 256);
}

#[test]
fn exact_256_boundary_with_duplicates_stays_unfiltered() {
    let probe_src = "fn driver() -> i32 {\n    zzz_only\n}\n";
    let mut db0 = SlimeDb::new();
    let rep0 = db0.set_file("probe.slime", probe_src);
    let off0 = (probe_src.find("zzz_only").expect("probe") + "zzz_only".len()) as u32;
    let base_count = db0.completions_cross_pkg(rep0.file, off0).len();
    assert!(
        base_count < 256,
        "expected baseline completion count < 256, got {base_count}"
    );
    let need = 256 - base_count;

    // Hit exactly 256 unique completions, adding duplicate local name `driver` so raw pre-dedup > 256.
    let mut at_256 = String::new();
    for i in 0..need {
        at_256.push_str(&format!("fn filler_{i}(x: i32) -> i32 {{ x }}\n"));
    }
    at_256.push_str("fn driver(driver: i32) -> i32 {\n");
    at_256.push_str("    zzz_only\n");
    at_256.push_str("}\n");

    let mut db1 = SlimeDb::new();
    let rep1 = db1.set_file("at256.slime", &at_256);
    let off1 = (at_256.find("zzz_only").expect("zzz") + "zzz_only".len()) as u32;
    let all_256 = db1.completions_cross_pkg(rep1.file, off1);
    assert_eq!(
        all_256.len(),
        256,
        "adjust `need` so total unique completions == 256"
    );
    let got_256 = next_call_labels(&db1, rep1.file, off1);
    assert_eq!(got_256.len(), 256, "unique count == 256 must NOT trigger prefix filter");
    assert_eq!(got_256, ref_bounded_labels(&db1, rep1.file, off1, Some("zzz_only")));

    // Add 1 more unique function -> 257 unique candidates -> prefix filter MUST activate.
    let mut at_257 = at_256;
    at_257.push_str("fn extra_one(x: i32) -> i32 { x }\n");
    let mut db2 = SlimeDb::new();
    let rep2 = db2.set_file("at257.slime", &at_257);
    let off2 = (at_257.find("zzz_only").expect("zzz") + "zzz_only".len()) as u32;
    assert_eq!(db2.completions_cross_pkg(rep2.file, off2).len(), 257);
    assert!(
        next_call_labels(&db2, rep2.file, off2).is_empty(),
        "unique count == 257 must filter non-matching prefix"
    );
}

#[test]
fn non_ascii_utf8_near_cursor_and_local_shadow_dedup() {
    let src = concat!(
        "// café résumé 日本語\n",
        "fn shadow(x: i32) -> i32 { x }\n",
        "fn f(shadow: i32) -> i32 {\n",
        "    let s = \"é\"\n",
        "    shadow\n",
        "}\n",
    );
    let mut db = SlimeDb::new();
    let rep = db.set_file("utf8.slime", src);

    // Mid-UTF-8 byte offset inside "é" must not panic and must match reference.
    let e_pos = src.find('é').expect("utf8") as u32;
    let mid_off = e_pos + 1;
    let got_mid = next_call_labels(&db, rep.file, mid_off);
    assert_eq!(got_mid, ref_bounded_labels(&db, rep.file, mid_off, None));

    // Local `shadow` parameter should win first-seen slot and appear exactly once.
    let sh_off = (src.rfind("shadow").expect("shadow") + "shadow".len()) as u32;
    let items = db.completions_cross_pkg(rep.file, sh_off);
    let shadow_count = items.iter().filter(|it| it.label == "shadow").count();
    assert_eq!(shadow_count, 1, "shadowed symbol duplicated: {items:?}");
    assert_eq!(items.first().map(|it| it.label.as_str()), Some("shadow"));
}

#[test]
fn cross_pkg_dedup_prefix_past_256_and_dot_member_completion() {
    let dir = unique_temp_dir("ws");
    let dep_dir = dir.join("dep");
    let app_dir = dir.join("app");
    fs::create_dir_all(dep_dir.join("src")).expect("dep src");
    fs::create_dir_all(app_dir.join("src")).expect("app src");

    fs::write(
        dep_dir.join("slime.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("dep toml");
    fs::write(
        dep_dir.join("src/lib.slime"),
        "pub fn shared_fn(x: i32) -> i32 { x + 1 }\npub fn dep_only_target(x: i32) -> i32 { x + 2 }\n",
    )
    .expect("dep lib");

    fs::write(
        app_dir.join("slime.toml"),
        format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\ndep = {{ path = \"{}\" }}\n\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n",
            dep_dir.display()
        ),
    )
    .expect("app toml");

    let mut main_src = String::from(
        "use dep.{dep_only_target}\n\
         struct Point { x: i32, y: i32 }\n\
         pub fn shared_fn(x: i32) -> i32 { x }\n",
    );
    for i in 0..270 {
        main_src.push_str(&format!("fn app_fill_{i}(x: i32) -> i32 {{ x }}\n"));
    }
    main_src.push_str(
        "pub fn main() -> i32 {\n\
             let p = Point { x: 1, y: 2 }\n\
             let _a = p.\n\
             DEP_ONLY_\n\
             shared_fn(1)\n\
         }\n",
    );
    let main_path = app_dir.join("src/main.slime");
    fs::write(&main_path, &main_src).expect("app main");

    let mut db = SlimeDb::new();
    db.load_workspace(&app_dir, TargetKind::Native)
        .expect("load workspace");
    let main_key = main_path.to_string_lossy();
    let app_file = db
        .file_id(&main_key)
        .or_else(|| {
            let canon = fs::canonicalize(&main_path).ok()?;
            db.file_id(&canon.to_string_lossy())
        })
        .expect("app file id");

    // 1. Cross-pkg prefix match sitting strictly past 256 app symbols is still found (ASCII CI).
    let dep_off = (main_src.find("DEP_ONLY_").expect("dep prefix") + "DEP_ONLY_".len()) as u32;
    let dep_got = next_call_labels(&db, app_file, dep_off);
    let dep_want = ref_bounded_labels(&db, app_file, dep_off, Some("DEP_ONLY_"));
    assert_eq!(dep_got, dep_want);
    assert!(
        dep_got.iter().any(|l| l == "dep_only_target"),
        "missed cross-pkg dep_only_target past 256 cap: {dep_got:?}"
    );

    // 2. Unbounded completions_cross_pkg deduplicates `shared_fn` (app wins over dep).
    let all_items = db.completions_cross_pkg(app_file, dep_off);
    let shared_items: Vec<_> = all_items.iter().filter(|i| i.label == "shared_fn").collect();
    assert_eq!(shared_items.len(), 1, "shared_fn duplicated across app and dep");
    assert_ne!(
        shared_items[0].detail.as_deref(),
        Some("pub from dep"),
        "dep symbol shadowed app symbol"
    );

    // 3. Dot-member completion returns struct fields cleanly without leaking dep symbols.
    let dot_off = (main_src.find("p.\n").expect("dot") + 2) as u32;
    let dot_calls = next_call_labels(&db, app_file, dot_off);
    assert!(dot_calls.contains(&"x".to_string()), "missing field x: {dot_calls:?}");
    assert!(dot_calls.contains(&"y".to_string()), "missing field y: {dot_calls:?}");
    let dot_cross: Vec<String> = db
        .completions_cross_pkg(app_file, dot_off)
        .into_iter()
        .map(|it| it.label)
        .collect();
    assert!(
        !dot_cross.iter().any(|l| l == "dep_only_target"),
        "note: dot-member completions_cross_pkg included dep symbol: {dot_cross:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}
