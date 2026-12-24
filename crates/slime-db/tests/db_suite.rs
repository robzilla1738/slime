#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use slime_db::{CompletionKind, SlimeDb, SymbolKind};

fn repo_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn find_offset(src: &str, needle: &str) -> u32 {
    src.find(needle)
        .unwrap_or_else(|| panic!("needle `{needle}` not found")) as u32
}

fn find_nth_offset(src: &str, needle: &str, n: usize) -> u32 {
    src.match_indices(needle)
        .nth(n)
        .unwrap_or_else(|| panic!("{n}th needle `{needle}` not found"))
        .0 as u32
}

fn assert_valid_json(json: &str) {
    use std::io::Write;
    let mut child = Command::new("python3")
        .args(["-c", "import json, sys; json.loads(sys.stdin.read())"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.as_mut().unwrap().write_all(json.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success(), "invalid JSON: {json}");
}

#[test]
fn incremental_hashing_distinguishes_cache_hit_body_edit_and_sig_edit() {
    let v1 = r#"
fn helper(x: i32) -> i32 {
    x + 1
}

fn caller(y: i32) -> i32 {
    helper(y) * 2
}

fn unrelated() -> i32 {
    42
}

test "uses helper transitively" {
    assert caller(3) == 8
}

test "unrelated test" {
    assert unrelated() == 42
}
"#;

    let mut db = SlimeDb::new();
    let r1 = db.set_file("sim.slime", v1);
    let fid = r1.file;
    assert!(!r1.cache_hit);
    assert!(!r1.check_skipped);
    assert!(db.diagnostics(fid).is_empty());

    // 1. Exact same content -> instant cache hit.
    let r_same = db.set_file("sim.slime", v1);
    assert!(r_same.cache_hit);
    assert!(r_same.check_skipped);
    assert!(r_same.rechecked_defs.is_empty());
    assert_eq!(db.stats().2, 1);

    // 2. Whitespace & comment-only edit -> semantic cache hit, slime-check skipped!
    let v_ws = format!("// header comment\n\n{v1}\n// trailing comment\n");
    let r_ws = db.set_file("sim.slime", &v_ws);
    assert!(r_ws.cache_hit);
    assert!(r_ws.check_skipped);
    assert!(r_ws.changed_sigs.is_empty());
    assert!(r_ws.changed_bodies.is_empty());
    assert!(r_ws.affected_tests.is_empty());
    assert_eq!(db.stats().2, 1);
    // Hover spans must track the shifted line number (+2 lines)!
    let call_off = find_offset(&v_ws, "helper(y)");
    let def_loc = db.goto_definition(fid, call_off).unwrap();
    let ((start_line, _), _) = db.span_line_col(def_loc.span).unwrap();
    assert_eq!(start_line, 4);

    // 3. Body-only edit to `helper` -> caller is reused, only transitive test affected!
    let v_body = v_ws.replace("x + 1", "x + 10");
    let r_body = db.set_file("sim.slime", &v_body);
    assert!(!r_body.cache_hit);
    assert_eq!(r_body.changed_sigs, Vec::<String>::new());
    assert_eq!(r_body.changed_bodies, vec!["fn:helper"]);
    assert!(r_body.reused_callers.contains(&"fn:caller".to_string()));
    assert_eq!(r_body.affected_tests, vec!["uses helper transitively"]);
    assert_eq!(db.stats().2, 2);

    // 4. Signature edit to `helper` -> direct caller `fn:caller` is invalidated & rechecked!
    let v_sig = v_body.replace("fn helper(x: i32) -> i32", "fn helper(x: i32, bias: i32) -> i32");
    let r_sig = db.set_file("sim.slime", &v_sig);
    assert!(r_sig.changed_sigs.contains(&"fn:helper".to_string()));
    assert!(r_sig.rechecked_defs.contains(&"fn:caller".to_string()));
    assert!(r_sig.reused_callers.is_empty());
    assert!(r_sig.affected_tests.contains(&"uses helper transitively".to_string()));
}

#[test]
fn semantic_queries_on_golden_particle_arena_and_landing_flight() {
    let root = repo_root();
    let arena_src = fs::read_to_string(root.join("examples/02_particle_arena.slime")).unwrap();
    let flight_src = fs::read_to_string(root.join("examples/04_landing_flight.slime")).unwrap();

    let mut db = SlimeDb::new();
    let r_arena = db.set_file("examples/02_particle_arena.slime", &arena_src);
    let r_flight = db.set_file("examples/04_landing_flight.slime", &flight_src);
    let af = r_arena.file;
    let ff = r_flight.file;

    assert!(db.diagnostics(af).is_empty(), "{}", db.diagnostics_human(af));
    assert!(db.diagnostics(ff).is_empty(), "{}", db.diagnostics_human(ff));

    // Hover on `fade_color` call inside `particle_vert` shows @no_alloc and signature.
    let fade_call_off = find_nth_offset(&arena_src, "fade_color(", 1);
    let hover = db.hover(af, fade_call_off).unwrap();
    assert!(
        hover.markdown.contains("fade_color") || hover.type_str.contains("vec4"),
        "unexpected hover: {hover:?}"
    );
    // Hover on `particle_vert` declaration shows @gpu(vertex).
    let vert_off = find_offset(&arena_src, "fn particle_vert");
    let vert_hover = db.hover(af, vert_off).unwrap();
    assert!(vert_hover.attrs.iter().any(|a| a == "@gpu(vertex)"), "{vert_hover:?}");

    // Hover on `draw` declaration shows needs { Gpu } and @render.
    let draw_off = find_offset(&arena_src, "pub fn draw(");
    let draw_hover = db.hover(af, draw_off).unwrap();
    assert!(draw_hover.needs.contains(&"Gpu".to_string()), "{draw_hover:?}");
    assert!(draw_hover.attrs.contains(&"@render".to_string()), "{draw_hover:?}");

    // Go-to-definition from `fade_color(...)` call jumps to `fn fade_color`.
    let fade_def_off = find_offset(&arena_src, "fn fade_color");
    let target = db.goto_definition(af, fade_call_off).unwrap();
    assert_eq!(target.file, af);
    assert!(target.span.start <= fade_def_off && fade_def_off < target.span.end);

    // References finds def + both GPU call sites of `fade_color`.
    let refs = db.references(af, fade_call_off);
    assert!(refs.len() >= 3, "expected >=3 refs for fade_color, got {}", refs.len());

    // Document symbols contain key structs, functions, and tests.
    let syms = db.document_symbols(af);
    assert!(syms.iter().any(|s| s.name == "Particle" && s.kind == SymbolKind::Struct));
    assert!(syms.iter().any(|s| s.name == "particle_vert" && s.kind == SymbolKind::Function));
    assert!(syms.iter().any(|s| s.kind == SymbolKind::Test));

    // Completions include keywords, top-level items, and member suggestions after `.`.
    let top_comps = db.completions(af, vert_off);
    assert!(top_comps.iter().any(|c| c.label == "Arena"));
    assert!(top_comps.iter().any(|c| c.label == "match" && c.kind == CompletionKind::Keyword));

    let dot_off = find_offset(&arena_src, "arena.particles") + "arena.particles".len() as u32;
    let member_src = format!(
        "{}.{}",
        &arena_src[..dot_off as usize],
        &arena_src[dot_off as usize..]
    );
    let _ = db.set_file("examples/02_particle_arena_dot.slime", &member_src);
    let df = db.file_id("examples/02_particle_arena_dot.slime").unwrap();
    let mcomps = db.completions(df, dot_off + 1);
    assert!(
        mcomps.iter().any(|c| c.label == "retain_mut"),
        "expected retain_mut completion, got {mcomps:?}"
    );

    // Flight example go-to-def on `next_speed(` call.
    let ns_call = find_nth_offset(&flight_src, "next_speed(", 1);
    let ns_def = db.goto_definition(ff, ns_call).unwrap();
    let ns_decl = find_offset(&flight_src, "pub fn next_speed");
    assert!(ns_def.span.start <= ns_decl && ns_decl < ns_def.span.end);

    // Formatter succeeds cleanly.
    let formatted = db.format_file(ff).unwrap();
    assert!(formatted.contains("struct Flight"));

    // query_json emits valid RFC 8259 JSON for every query kind.
    for (q, off) in [
        ("diagnostics", None),
        ("hover", Some(vert_off)),
        ("definition", Some(fade_call_off)),
        ("symbols", None),
        ("completions", Some(vert_off)),
        ("references", Some(fade_call_off)),
        ("stats", None),
    ] {
        let js = db.query_json(q, af, off).unwrap();
        assert_valid_json(&js);
    }

    // Warm edit latency check (<30 ms budget on real particle arena edit).
    let edited = arena_src.replace("arena.score.saturating_add(10u32)", "arena.score.saturating_add(25u32)");
    let warm = db.set_file("examples/02_particle_arena.slime", edited);
    assert!(
        warm.elapsed_us < 30_000,
        "warm incremental edit exceeded 30ms: {}us",
        warm.elapsed_us
    );
}

#[test]
fn remove_file_preserves_remaining_file_ids_in_source_map() {
    let mut db = SlimeDb::new();
    let f0 = db.set_file("a.slime", "fn a() -> i32 { 1 }\n").file;
    let f1 = db.set_file("b.slime", "fn b() -> i32 { true }\n").file;
    assert_ne!(f0, f1);
    assert!(db.remove_file("a.slime"));
    let _ = db.set_file("b.slime", "fn b() -> i32 { true }\n\n");
    let diags = db.diagnostics(f1);
    assert!(!diags.is_empty());
    let rendered = db.diagnostics_human(f1);
    assert!(rendered.contains("b.slime"), "rendered: {rendered}");
}
