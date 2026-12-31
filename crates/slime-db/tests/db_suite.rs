#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use slime_db::{CompletionKind, SlimeDb, SymbolKind};
use slime_pkg::TargetKind;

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
    assert_eq!(r_ws.mir_reused_functions, 3);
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
    assert_eq!(r_body.mir_reused_functions, 2);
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
fn target_switch_reuses_index_only_when_indexed_semantics_agree() {
    let source = "fn value() -> i32 { 7 }\nfn caller() -> i32 { value() }\n";
    let mut db = SlimeDb::new();
    let first = db.set_file_for_target("target.slime", source, TargetKind::Native);
    assert!(db.diagnostics(first.file).is_empty());
    let before = db.file_index(first.file).unwrap().clone();
    let changed = db.set_file_for_target("target.slime", source, TargetKind::Web);
    assert!(changed.target_changed);
    assert!(changed.index_reused);
    assert_eq!(db.file_index(first.file).unwrap().hovers, before.hovers);
    assert_eq!(db.file_index(first.file).unwrap().occurrences, before.occurrences);

    let mut cold = SlimeDb::new();
    let fresh = cold.set_file_for_target("target.slime", source, TargetKind::Web);
    assert_eq!(db.file_index(changed.file).unwrap().hovers, cold.file_index(fresh.file).unwrap().hovers);
    assert_eq!(db.file_index(changed.file).unwrap().occurrences, cold.file_index(fresh.file).unwrap().occurrences);

    let edited = source.replace("7", "8");
    let changed = db.set_file_for_target("target.slime", edited, TargetKind::Native);
    assert!(!changed.index_reused);

    let invalid = "fn broken() -> i32 { missing }";
    let mut failed = SlimeDb::new();
    failed.set_file_for_target("invalid.slime", invalid, TargetKind::Native);
    let changed = failed.set_file_for_target("invalid.slime", invalid, TargetKind::Web);
    assert!(!changed.index_reused);

    let wide = "fn wide() -> usize { 4294967296usize }";
    let mut layout = SlimeDb::new();
    let native = layout.set_file_for_target("wide.slime", wide, TargetKind::Native);
    assert!(layout.diagnostics(native.file).is_empty());
    let web = layout.set_file_for_target("wide.slime", wide, TargetKind::Web);
    assert!(!web.index_reused);
    assert!(!layout.diagnostics(web.file).is_empty());
}

#[test]
fn ambiguous_definition_keys_rebuild_navigation_without_stale_entries() {
    // Two distinct trait impls on the same type share `fn:Item.same`, so
    // `unique_def_remap` cannot establish unique identity and must rebuild.
    let original = "trait A { fn same(self) -> i32 }\ntrait B { fn same(self) -> i32 }\n@copy struct Item { n: i32 }\nimpl A for Item { fn same(self) -> i32 { self.n } }\nimpl B for Item { fn same(self) -> i32 { self.n + 1 } }\nfn value() -> i32 { 7 }\nfn caller() -> i32 { value() }\n";
    let edited = original.replace("{ 7 }", "{ 8 }");
    let mut db = SlimeDb::new();
    db.set_file("ambiguous.slime", original);
    let updated = db.set_file("ambiguous.slime", &edited);
    assert_eq!(updated.navigation_reused_functions, 0);

    let mut cold = SlimeDb::new();
    let reference = cold.set_file("ambiguous.slime", &edited);
    assert_eq!(db.diagnostics_json(updated.file), cold.diagnostics_json(reference.file));
    assert_eq!(db.file_index(updated.file).unwrap().hovers, cold.file_index(reference.file).unwrap().hovers);
    assert_eq!(db.file_index(updated.file).unwrap().occurrences, cold.file_index(reference.file).unwrap().occurrences);

    // Distinct enums sharing a variant name are qualified as `variant:A.Same` vs `variant:B.Same`,
    // so unchanged functions relocate safely while still matching cold compilation.
    let qualified = "enum A { Same }\nenum B { Same }\nfn value() -> i32 { 7 }\nfn caller() -> i32 { value() }\n";
    let qualified_edited = qualified.replace("{ 7 }", "{ 8 }");
    let mut qdb = SlimeDb::new();
    qdb.set_file("qualified.slime", qualified);
    let qupdated = qdb.set_file("qualified.slime", &qualified_edited);
    let mut qcold = SlimeDb::new();
    let qref = qcold.set_file("qualified.slime", &qualified_edited);
    assert_eq!(qdb.diagnostics_json(qupdated.file), qcold.diagnostics_json(qref.file));
    assert_eq!(qdb.file_index(qupdated.file).unwrap().hovers, qcold.file_index(qref.file).unwrap().hovers);
    assert_eq!(qdb.file_index(qupdated.file).unwrap().occurrences, qcold.file_index(qref.file).unwrap().occurrences);
}

#[test]
fn changed_signature_and_removed_reference_rebuild_navigation() {
    let original = "fn callee(x: i32) -> i32 { x }\nfn caller() -> i32 { callee(1) }\n";
    for changed in [
        original.replace("callee(x: i32)", "callee(x: i32, y: i32)"),
        original.replace("fn callee(x: i32) -> i32 { x }\n", ""),
    ] {
        let mut db = SlimeDb::new();
        db.set_file("negative.slime", original);
        let updated = db.set_file("negative.slime", &changed);
        assert_eq!(updated.navigation_reused_functions, 0);

        let mut cold = SlimeDb::new();
        let reference = cold.set_file("negative.slime", &changed);
        assert_eq!(db.diagnostics_json(updated.file), cold.diagnostics_json(reference.file));
        assert_eq!(db.file_index(updated.file).unwrap().hovers, cold.file_index(reference.file).unwrap().hovers);
        assert_eq!(db.file_index(updated.file).unwrap().occurrences, cold.file_index(reference.file).unwrap().occurrences);
        assert_eq!(db.file_index(updated.file).unwrap().deps, cold.file_index(reference.file).unwrap().deps);
    }
}

#[test]
fn checked_types_rekey_nested_nominals_after_declaration_removal() {
    let original = "fn retired() -> u32 { 0u32 }\n@copy pub struct Item { pub value: u32 }\nfn item() -> Option<Item> { Some(Item { value: 7u32 }) }\nfn read() -> u32 { match item() { Some(v) => v.value, None => 0u32 } }\n";
    let edited = original.replacen("fn retired() -> u32 { 0u32 }\n", "", 1);
    let mut db = SlimeDb::new();
    let first = db.set_file("nominal.slime", original);
    assert!(db.diagnostics(first.file).is_empty(), "{}", db.diagnostics_human(first.file));
    let old_item = db.hir(first.file).unwrap().structs.values().next().unwrap().def_id;
    let updated = db.set_file("nominal.slime", &edited);
    let new_item = db.hir(updated.file).unwrap().structs.values().next().unwrap().def_id;
    assert_ne!(old_item, new_item);
    assert!(updated.reused_defs.contains(&"fn:item".to_string()));
    assert!(updated.reused_defs.contains(&"fn:read".to_string()));

    let mut cold = SlimeDb::new();
    let reference = cold.set_file("nominal.slime", &edited);
    assert_eq!(db.diagnostics_json(updated.file), cold.diagnostics_json(reference.file));
    assert_eq!(db.check_result(updated.file).unwrap().expr_types, cold.check_result(reference.file).unwrap().expr_types);
    assert_eq!(db.check_result(updated.file).unwrap().call_type_args, cold.check_result(reference.file).unwrap().call_type_args);
    assert_eq!(db.verified_mir(updated.file).unwrap().functions, cold.verified_mir(reference.file).unwrap().functions);

    let contract_changed = original.replace("fn item() -> Option<Item>", "fn item() -> Item");
    let mut invalid = SlimeDb::new();
    invalid.set_file("contract.slime", original);
    let changed = invalid.set_file("contract.slime", &contract_changed);
    assert!(!changed.reused_defs.contains(&"fn:item".to_string()));
    assert!(!changed.reused_defs.contains(&"fn:read".to_string()));
    let mut cold = SlimeDb::new();
    let fresh = cold.set_file("contract.slime", &contract_changed);
    assert_eq!(invalid.diagnostics_json(changed.file), cold.diagnostics_json(fresh.file));
    assert_eq!(invalid.check_result(changed.file).unwrap().expr_types, cold.check_result(fresh.file).unwrap().expr_types);

    let effect_changed = original.replace(
        "fn item() -> Option<Item> {",
        "fn item() -> Option<Item> uses { Clock } {",
    );
    let mut invalid = SlimeDb::new();
    invalid.set_file("effect.slime", original);
    let changed = invalid.set_file("effect.slime", &effect_changed);
    assert!(!changed.reused_defs.contains(&"fn:read".to_string()));
    let mut cold = SlimeDb::new();
    let fresh = cold.set_file("effect.slime", &effect_changed);
    assert_eq!(invalid.diagnostics_json(changed.file), cold.diagnostics_json(fresh.file));
    assert_eq!(invalid.check_result(changed.file).unwrap().expr_types, cold.check_result(fresh.file).unwrap().expr_types);
}

#[test]
fn moved_public_functions_rekey_mir_calls_and_entry_points() {
    let original = "pub fn alpha() -> u32 { 7u32 }\npub fn beta() -> u32 { 3u32 }\npub fn caller() -> u32 { alpha() * 10u32 + beta() }\n";
    let edited = "pub fn beta() -> u32 { 3u32 }\npub fn alpha() -> u32 { 7u32 }\npub fn caller() -> u32 { alpha() * 10u32 + beta() }\n";
    let mut db = SlimeDb::new();
    db.set_file("moved.slime", original);
    let updated = db.set_file("moved.slime", edited);
    assert!(updated.mir_reused_functions >= 3);
    let mut cold = SlimeDb::new();
    let reference = cold.set_file("moved.slime", edited);
    assert_eq!(db.diagnostics_json(updated.file), cold.diagnostics_json(reference.file));
    assert_eq!(db.check_result(updated.file).unwrap().expr_types, cold.check_result(reference.file).unwrap().expr_types);
    let warm = db.verified_mir(updated.file).unwrap();
    let fresh = cold.verified_mir(reference.file).unwrap();
    assert_eq!(warm.functions, fresh.functions);
    assert_eq!(warm.entry_points, fresh.entry_points);
    let result = slime_vm::Vm::new(warm).call_by_name("caller", vec![]).unwrap();
    assert!(matches!(result, slime_vm::Value::U32(73)));
}

#[test]
fn moved_callee_with_implicit_replay_need_rechecks_retained_caller() {
    let original = "@copy\npub struct Input { pub ok: bool }\nfn helper() -> u32 { 1u32 }\npub fn caller() -> u32 { helper() }\n";
    let edited = "@copy\npub struct Input { pub ok: bool }\npub fn caller() -> u32 { helper() }\nfn helper() -> u32 {\n let tape = Tape.generate(4, |tick| Input { ok: tick == 0u32 })\n 1u32\n}\n";
    let mut warm = SlimeDb::new();
    let first = warm.set_file("replay.slime", original);
    assert!(warm.diagnostics(first.file).is_empty());
    let updated = warm.set_file("replay.slime", edited);
    let mut cold = SlimeDb::new();
    let reference = cold.set_file("replay.slime", edited);
    assert_eq!(warm.diagnostics_json(updated.file), cold.diagnostics_json(reference.file));
    assert!(warm.diagnostics_human(updated.file).contains("E_MISSING_CAPABILITY"));
    assert_eq!(updated.mir_reused_functions, 0);
    assert!(warm.verified_mir(updated.file).is_none());
}

#[test]
fn moved_parameterized_callee_retains_verified_body() {
    let original = "fn alpha(x: u32) -> u32 { x + 7u32 }\nfn beta(x: u32) -> u32 { x * 3u32 }\npub fn caller() -> u32 { alpha(beta(2u32)) }\n";
    let edited = "fn beta(x: u32) -> u32 { x * 3u32 }\nfn alpha(x: u32) -> u32 { x + 7u32 }\npub fn caller() -> u32 { alpha(beta(2u32)) }\n";
    let mut warm = SlimeDb::new();
    warm.set_file("params.slime", original);
    let updated = warm.set_file("params.slime", edited);
    let mut cold = SlimeDb::new();
    let reference = cold.set_file("params.slime", edited);
    assert_eq!(warm.diagnostics_json(updated.file), cold.diagnostics_json(reference.file));
    assert!(updated.mir_reused_functions >= 3);
    assert_eq!(warm.verified_mir(updated.file).unwrap().functions,
        cold.verified_mir(reference.file).unwrap().functions);
}

#[test]
fn recovers_from_intervening_invalid_edits_using_last_clean_revision() {
    let original = "fn helper(x: u32) -> u32 { x + 7u32 }\nfn broken() -> u32 { 1u32 }\npub fn caller() -> u32 { helper(2u32) + broken() }\n";
    let invalid = original.replace("1u32", "missing");
    let still_invalid = invalid.replace("missing", "another_missing");
    let parse_invalid = "fn helper(";
    let recovered = original.replace("1u32", "3u32");
    let mut warm = SlimeDb::new();
    let first = warm.set_file("recover.slime", original);
    assert!(warm.verified_mir(first.file).is_some());
    for source in [&invalid, &still_invalid, parse_invalid, &recovered] {
        let updated = warm.set_file("recover.slime", source);
        let mut cold = SlimeDb::new();
        let reference = cold.set_file("recover.slime", source);
        assert_eq!(warm.diagnostics_json(updated.file), cold.diagnostics_json(reference.file));
        assert_eq!(warm.file_index(updated.file).unwrap().hovers,
            cold.file_index(reference.file).unwrap().hovers);
        assert_eq!(warm.file_index(updated.file).unwrap().occurrences,
            cold.file_index(reference.file).unwrap().occurrences);
        assert_eq!(warm.check_result(updated.file).unwrap().expr_types,
            cold.check_result(reference.file).unwrap().expr_types);
        match (warm.verified_mir(updated.file), cold.verified_mir(reference.file)) {
            (Some(actual), Some(expected)) => {
                assert_eq!(actual.functions, expected.functions);
                assert!(updated.mir_reused_functions >= 1);
            }
            (None, None) => {}
            _ => panic!("warm and cold verification differ"),
        }
    }
}

#[test]
fn invalid_revision_does_not_reuse_clean_snapshot_across_target() {
    let original = "fn wide() -> usize { 4294967296usize }\nfn other() -> u32 { 7u32 }\n";
    let invalid = original.replace("7u32", "missing");
    let mut warm = SlimeDb::new();
    warm.set_file_for_target("target-recover.slime", original, TargetKind::Native);
    warm.set_file_for_target("target-recover.slime", &invalid, TargetKind::Native);
    let updated = warm.set_file_for_target("target-recover.slime", original, TargetKind::Web);
    let mut cold = SlimeDb::new();
    let reference = cold.set_file_for_target("target-recover.slime", original, TargetKind::Web);
    assert_eq!(warm.diagnostics_json(updated.file), cold.diagnostics_json(reference.file));
    assert!(warm.verified_mir(updated.file).is_none());
    assert_eq!(updated.mir_reused_functions, 0);
}

#[test]
fn moved_declaration_relowers_generated_table_callback() {
    let prefix = "@copy pub struct Row { pub n: u32 }\n";
    let tail = "fn count() -> usize { let mut rows = table.<Row>.with_capacity(2u32)\nlet _ = rows.insert(Row { n: 1u32 })\nrows.retain_mut(|mut row| row.n > 0u32)\nrows.len() }\n";
    let original = format!("{prefix}fn alpha() -> u32 {{ 7u32 }}\nfn beta() -> u32 {{ 3u32 }}\n{tail}");
    let edited = format!("{prefix}fn beta() -> u32 {{ 3u32 }}\nfn alpha() -> u32 {{ 7u32 }}\n{tail}");
    let mut db = SlimeDb::new();
    let first = db.set_file("callback.slime", &original);
    assert!(db.diagnostics(first.file).is_empty(), "{}", db.diagnostics_human(first.file));
    let updated = db.set_file("callback.slime", &edited);
    let mut cold = SlimeDb::new();
    let reference = cold.set_file("callback.slime", &edited);
    assert_eq!(db.diagnostics_json(updated.file), cold.diagnostics_json(reference.file));
    let warm_index = db.file_index(updated.file).unwrap();
    let fresh_index = cold.file_index(reference.file).unwrap();
    assert_eq!(warm_index.symbols, fresh_index.symbols);
    assert_eq!(warm_index.hovers, fresh_index.hovers);
    assert_eq!(warm_index.occurrences, fresh_index.occurrences);
    assert_eq!(warm_index.scopes, fresh_index.scopes);
    assert_eq!(warm_index.deps, fresh_index.deps);
    for needle in ["rows.retain_mut", "row.n > 0u32", "rows.insert", "alpha", "beta", "count"] {
        let off = find_offset(&edited, needle);
        assert_eq!(db.goto_definition(updated.file, off), cold.goto_definition(reference.file, off), "{needle}");
        assert_eq!(db.hover(updated.file, off), cold.hover(reference.file, off), "{needle}");
        assert_eq!(db.references(updated.file, off), cold.references(reference.file, off), "{needle}");
    }
    let dotted = edited.replace("rows.len()", "rows..len()");
    let dot_off = find_offset(&dotted, "rows..len()") + "rows".len() as u32 + 1;
    let dotted_warm = db.set_file("callback_dot.slime", &dotted).file;
    let dotted_clean = cold.set_file("callback_dot.slime", &dotted).file;
    let warm_completions = db.completions(dotted_warm, dot_off);
    assert_eq!(warm_completions, cold.completions(dotted_clean, dot_off));
    assert!(
        warm_completions.iter().any(|c| c.label == "retain_mut"),
        "expected retain_mut completion after move, got {warm_completions:?}"
    );
    let warm = db.verified_mir(updated.file).unwrap();
    let fresh = cold.verified_mir(reference.file).unwrap();
    assert_eq!(warm.functions, fresh.functions);
    let run = |module| slime_vm::Vm::new(module).call_by_name("count", vec![]).unwrap();
    assert_eq!(run(warm), run(fresh));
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

    // Hover on `draw` declaration shows uses { Gpu } and @render.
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
    if std::env::var_os("SLIME_ENFORCE_TIMING").as_deref() != Some(std::ffi::OsStr::new("0")) {
        assert!(
            warm.elapsed_us < 30_000,
            "warm incremental edit exceeded 30ms: {}us",
            warm.elapsed_us
        );
    }
}

#[test]
fn remove_file_preserves_remaining_file_ids_in_source_map() {
    let mut db = SlimeDb::new();
    let f0 = db.set_file("a.slime", "fn a() -> i32 { 1 }\n").file;
    let f1 = db.set_file("b.slime", "fn b() -> i32 { true }\n").file;
    assert_ne!(f0, f1);
    assert_eq!(db.source_map().get(f0).unwrap().name(), "a.slime");
    assert!(db.remove_file("a.slime"));
    assert_eq!(db.source_map().get(f0).unwrap().source(), "");
    let _ = db.set_file("b.slime", "fn b() -> i32 { true }\n\n");
    assert_eq!(db.source_map().get(f1).unwrap().source(), db.source(f1).unwrap());
    let diags = db.diagnostics(f1);
    assert!(!diags.is_empty());
    let rendered = db.diagnostics_human(f1);
    assert!(rendered.contains("b.slime"), "rendered: {rendered}");
}

#[test]
fn distinct_expression_shapes_do_not_alias_in_the_cache() {
    let mut db = SlimeDb::new();
    let tuple = "fn pair() -> (i32, i32) { (1, 2) }";
    let array = tuple.replace("(1, 2)", "[1, 2]");
    let file = db.set_file("pair", tuple).file;
    assert!(db.diagnostics(file).is_empty());
    let report = db.set_file("pair", &array);
    assert_eq!(report.rechecked_defs, ["fn:pair"]);
    assert!(!db.diagnostics(file).is_empty());
    assert!(db.verified_mir(file).is_none());
    let mut cold = SlimeDb::new();
    let clean = cold.set_file("pair", &array).file;
    assert_eq!(db.diagnostics_json(file), cold.diagnostics_json(clean));
}

#[test]
fn imported_context_and_module_contracts_invalidate_cached_results() {
    let mut db = SlimeDb::new();
    let source = "fn twice(x: i32) -> i32 { x + x }\ntest \"math\" { assert twice(2) == 4 }";
    db.set_file("math", source);
    let update = db.set_file("math", format!("use library.{{twice_external}}\n{source}"));
    assert!(update.config_changed);
    assert!(update.reused_defs.is_empty());
    assert_eq!(update.affected_tests, ["math"]);
}

#[test]
fn a_new_local_before_a_reused_function_relocates_local_and_external_references() {
    let source = r#"fn seed() -> i32 { 3 }
fn use_seed(units: i32) -> i32 {
    let cost = units * seed()
    cost + 1
}
test "positive" { assert use_seed(2) > 0 }
"#;
    let edited = source.replace("{ 3 }", "{ let rate = 3\n    rate }");
    let mut db = SlimeDb::new();
    db.set_file("orders", source);
    let report = db.set_file("orders", &edited);
    let mut cold = SlimeDb::new();
    let id = cold.set_file("orders", &edited).file;
    assert_eq!(report.rechecked_defs, ["fn:seed"]);
    assert_eq!(report.reused_callers, ["fn:use_seed"]);
    assert!(db.diagnostics(id).is_empty(), "{}", db.diagnostics_human(id));
    let index = db.file_index(id).unwrap();
    let reference = cold.file_index(id).unwrap();
    assert_eq!(index.hovers, reference.hovers);
    assert_eq!(index.occurrences, reference.occurrences);
    for needle in ["cost +", "units *", "seed()\n"] {
        let pos = edited.rfind(needle).unwrap() as u32;
        assert_eq!(db.goto_definition(id, pos), cold.goto_definition(id, pos));
        assert_eq!(db.references(id, pos), cold.references(id, pos));
    }
}

#[test]
fn editing_a_transitive_gpu_helper_invalidates_cached_shader_checks() {
    let source = r#"fn leaf(x: u32) -> u32 { x + 1u32 }
fn helper(x: u32) -> u32 { leaf(x) }
@gpu(compute)
@workgroup_size(1)
fn on_gpu(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) out: [u32]) {
    if gid.x == 0u32 && gid.y == 0u32 && gid.z == 0u32 { out[0u32] = helper(3u32) }
}
fn cpu() -> u32 { 7u32 }
"#;
    let mut db = SlimeDb::new();
    let id = db.set_file("gpu", source).file;
    assert!(db.diagnostics(id).is_empty(), "{}", db.diagnostics_human(id));
    let cpu_edit = source.replace("7u32", "42u32");
    let report = db.set_file("gpu", &cpu_edit);
    assert_eq!(report.rechecked_defs, ["fn:cpu"]);
    assert!(db.diagnostics(id).is_empty());
    let gpu_edit = cpu_edit.replace("x + 1u32", "let message = \"gpu\"\n    x + 1u32");
    db.set_file("gpu", &gpu_edit);
    let mut cold = SlimeDb::new();
    let clean_id = cold.set_file("gpu", gpu_edit).file;
    assert_eq!(db.diagnostics_json(id), cold.diagnostics_json(clean_id));
    assert!(db.diagnostics_human(id).contains("E0529"), "{}", db.diagnostics_human(id));
    assert!(db.verified_mir(id).is_none());
    db.set_file("gpu", cpu_edit);
    assert!(db.diagnostics(id).is_empty());
}

#[test]
fn malformed_edits_and_repairs_match_clean_source_locations() {
    let head = "fn first() -> i32 { 4 }\n";
    let tail = "\n/// Consumer\nfn last() -> i32 { edited() + first() }";
    let mut db = SlimeDb::new();
    for body in [
        "1",
        "/* } */ 1",
        "/* comment spanning declarations",
        "22",
        "r#\"unterminated",
        "first() + 1",
        "1 +",
        "1 } fn inserted() -> i32 { 0",
        "7",
    ] {
        let text = format!("{head}fn edited() -> i32 {{ {body} }}{tail}");
        let mut clean = SlimeDb::new();
        let id = db.set_file("input", &text).file;
        let cold = clean.set_file("input", &text).file;
        assert_eq!(db.diagnostics_json(id), clean.diagnostics_json(cold), "{body}");
        assert_eq!(db.verified_mir(id).is_some(), clean.verified_mir(cold).is_some());
        let offset = text.rfind("first()").unwrap() as u32;
        assert_eq!(db.goto_definition(id, offset), clean.goto_definition(cold, offset));
        assert_eq!(db.hover(id, offset), clean.hover(cold, offset));
    }
}

#[test]
fn reports_interleaved_insertions_removals_and_contract_changes_once() {
    let before = "
fn alpha() {}
fn delta() -> i32 { 1 }
fn epsilon() {}
fn gamma<T>(x: T) -> T { x }
fn zeta() {}";
    let after = "
fn beta() {}
fn delta() -> i32 { 2 }
fn epsilon() uses { Gpu } {}
fn gamma<T: Ord>(x: T) -> T { x }
fn eta() {}";
    let mut db = SlimeDb::new();
    let id = db.set_file("input", before).file;
    assert!(db.diagnostics(id).is_empty());
    for revision in [after, before] {
        let report = db.set_file("input", revision);
        assert!(db.diagnostics(id).is_empty());
        assert_eq!(report.changed_bodies, ["fn:delta"]);
        assert_eq!(report.changed_generics, ["fn:gamma"]);
        assert_eq!(
            report.changed_effects,
            ["fn:alpha", "fn:beta", "fn:epsilon", "fn:eta", "fn:zeta"]
        );
        assert_eq!(
            report.changed_sigs,
            ["fn:alpha", "fn:beta", "fn:epsilon", "fn:eta", "fn:gamma", "fn:zeta"]
        );
    }
}

#[test]
fn consecutive_invalid_edits_cannot_relocate_hovers_from_an_unproven_revision() {
    let clean = "fn value() -> u32 { 1u32 }\nfn caller() { let item = value() }\nfn other() -> u32 { 1u32 }\n";
    let invalid = clean.replace("other() -> u32 { 1u32 }", "other() -> u32 { false }");
    let changed = invalid.replace("value() -> u32 { 1u32 }", "value() -> bool { true }");
    let mut warm = SlimeDb::new();
    warm.set_file("hover.slime", clean);
    warm.set_file("hover.slime", changed);
    let updated = warm.set_file("hover.slime", &invalid);
    let mut cold = SlimeDb::new();
    let reference = cold.set_file("hover.slime", &invalid);
    assert!(warm.verified_mir(updated.file).is_none());
    assert_eq!(warm.diagnostics_json(updated.file), cold.diagnostics_json(reference.file));
    assert_eq!(warm.check_result(updated.file).unwrap().expr_types,
        cold.check_result(reference.file).unwrap().expr_types);
    assert_eq!(warm.file_index(updated.file).unwrap().hovers,
        cold.file_index(reference.file).unwrap().hovers);
}

#[test]
fn renamed_test_removes_stale_rev_deps_and_affected_tests() {
    let before = "fn helper() -> i32 { 1 }\ntest \"old_name\" { assert helper() == 1 }\n";
    let renamed = "fn helper() -> i32 { 1 }\ntest \"new_name\" { assert helper() == 1 }\n";
    let body_edit = "fn helper() -> i32 { 2 }\ntest \"new_name\" { assert helper() == 1 }\n";
    let mut db = SlimeDb::new();
    db.set_file("t.slime", before);
    db.set_file("t.slime", renamed);
    let rep = db.set_file("t.slime", body_edit);
    assert_eq!(rep.affected_tests, vec!["new_name"]);
}

#[test]
fn fine_grained_struct_field_projection_reuses_unrelated_readers() {
    let v1 = "\
@copy pub struct Point { pub x: i32, pub y: i32 }
pub fn read_x(p: Point) -> i32 { p.x }
pub fn read_y(p: Point) -> i32 { p.y }
pub fn make_pt() -> Point { Point { x: 1, y: 2 } }
pub fn match_rest(p: Point) -> i32 { match p { Point { x, .. } => x } }
pub fn match_exact(p: Point) -> i32 { match p { Point { x, y } => x + y } }
";
    let mut db = SlimeDb::new();
    let f = db.set_file("pt.slime", v1).file;
    assert!(db.diagnostics(f).is_empty(), "{}", db.diagnostics_human(f));

    // Add field `z: i32` -> `read_x`, `read_y`, and `match_rest` (`..`) are reused;
    // `make_pt` and `match_exact` (no `..`) are rechecked!
    let v_add = v1.replace("pub y: i32 }", "pub y: i32, pub z: i32 }");
    let rep = db.set_file("pt.slime", &v_add);
    assert!(rep.reused_defs.contains(&"fn:read_x".to_owned()), "{rep:?}");
    assert!(rep.reused_defs.contains(&"fn:read_y".to_owned()), "{rep:?}");
    assert!(rep.reused_defs.contains(&"fn:match_rest".to_owned()), "{rep:?}");
    assert!(rep.rechecked_defs.contains(&"fn:make_pt".to_owned()), "{rep:?}");
    assert!(rep.rechecked_defs.contains(&"fn:match_exact".to_owned()), "{rep:?}");
    let mut cold = SlimeDb::new();
    let cf = cold.set_file("pt.slime", &v_add).file;
    assert_eq!(db.diagnostics_json(f), cold.diagnostics_json(cf));

    // Recover and change only field `y`'s type `i32 -> f32` -> `read_x` and `match_rest` reused!
    db.set_file("pt.slime", v1);
    let v_y_ty = v1.replace("pub y: i32 }", "pub y: f32 }");
    let rep_y = db.set_file("pt.slime", &v_y_ty);
    assert!(rep_y.reused_defs.contains(&"fn:read_x".to_owned()), "{rep_y:?}");
    assert!(rep_y.reused_defs.contains(&"fn:match_rest".to_owned()), "{rep_y:?}");
    assert!(rep_y.rechecked_defs.contains(&"fn:read_y".to_owned()), "{rep_y:?}");
    assert!(rep_y.rechecked_defs.contains(&"fn:make_pt".to_owned()), "{rep_y:?}");
    let mut cold_y = SlimeDb::new();
    let cfy = cold_y.set_file("pt.slime", &v_y_ty).file;
    assert_eq!(db.diagnostics_json(f), cold_y.diagnostics_json(cfy));
}

#[test]
fn fine_grained_enum_variant_projection_reuses_open_matches() {
    let v1 = "\
@copy pub enum Mode { A, B(i32) }
pub fn open_match_a(m: Mode) -> i32 { match m { Mode.A => 1, _ => 0 } }
pub fn match_b(m: Mode) -> i32 { match m { Mode.B(n) => n, _ => 0 } }
pub fn exhaustive_match(m: Mode) -> i32 { match m { Mode.A => 1, Mode.B(n) => n } }
";
    let mut db = SlimeDb::new();
    let f = db.set_file("mode.slime", v1).file;
    assert!(db.diagnostics(f).is_empty(), "{}", db.diagnostics_human(f));

    // Adding variant `C` reuses open matches (`open_match_a`, `match_b`) and
    // invalidates only `exhaustive_match` (producing non-exhaustive error).
    let v_add = v1.replace("B(i32) }", "B(i32), C }");
    let rep = db.set_file("mode.slime", &v_add);
    assert!(rep.reused_defs.contains(&"fn:open_match_a".to_owned()), "{rep:?}");
    assert!(rep.reused_defs.contains(&"fn:match_b".to_owned()), "{rep:?}");
    assert!(rep.rechecked_defs.contains(&"fn:exhaustive_match".to_owned()), "{rep:?}");
    let mut cold = SlimeDb::new();
    let cf = cold.set_file("mode.slime", &v_add).file;
    assert_eq!(db.diagnostics_json(f), cold.diagnostics_json(cf));

    // Changing variant `B`'s payload reuses `open_match_a`, rechecks `match_b` and `exhaustive_match`.
    db.set_file("mode.slime", v1);
    let v_b = v1.replace("B(i32)", "B(f32)");
    let rep_b = db.set_file("mode.slime", &v_b);
    assert!(rep_b.reused_defs.contains(&"fn:open_match_a".to_owned()), "{rep_b:?}");
    assert!(rep_b.rechecked_defs.contains(&"fn:match_b".to_owned()), "{rep_b:?}");
    assert!(rep_b.rechecked_defs.contains(&"fn:exhaustive_match".to_owned()), "{rep_b:?}");
    let mut cold_b = SlimeDb::new();
    let cfb = cold_b.set_file("mode.slime", &v_b).file;
    assert_eq!(db.diagnostics_json(f), cold_b.diagnostics_json(cfb));
}

#[test]
fn mir_specialization_gc_evicts_dead_monomorphizations_in_db() {
    let v1 = "\
fn id<T>(x: T) -> T { x }
fn a() -> i32 { id(41) }
fn b() -> bool { id(true) }
pub fn run() -> i32 { a() + 1 }
";
    let mut db = SlimeDb::new();
    let f = db.set_file("mono.slime", v1).file;
    assert!(db.diagnostics(f).is_empty(), "{}", db.diagnostics_human(f));
    assert_eq!(db.verified_mir(f).unwrap().specializations.len(), 2);

    // Body edit removes the last call to `id::<bool>` -> GC evicts it cleanly.
    let v2 = v1.replace("id(true)", "false");
    let r2 = db.set_file("mono.slime", &v2);
    assert_eq!(r2.mir_evicted_specializations, 1, "{r2:?}");
    let m2 = db.verified_mir(f).unwrap();
    assert_eq!(m2.specializations.len(), 1);
    let out = slime_vm::Vm::new(m2).call_by_name("run", vec![]).unwrap();
    assert!(matches!(out, slime_vm::Value::I32(42)));

    // Body edit removes the last call to `id::<i32>` -> zero specializations remain,
    // matching cold build exactly!
    let v3 = v2.replace("id(41)", "41");
    let r3 = db.set_file("mono.slime", &v3);
    assert_eq!(r3.mir_evicted_specializations, 1, "{r3:?}");
    let mut cold3 = SlimeDb::new();
    let cf3 = cold3.set_file("mono.slime", &v3).file;
    assert!(db.verified_mir(f).unwrap().specializations.is_empty());
    assert_eq!(
        db.verified_mir(f).unwrap().functions,
        cold3.verified_mir(cf3).unwrap().functions
    );

    // Re-introducing `id(41)` lowers cleanly and matches cold oracle.
    let r4 = db.set_file("mono.slime", &v2);
    let _ = r4;
    let mut cold4 = SlimeDb::new();
    let cf4 = cold4.set_file("mono.slime", &v2).file;
    assert_eq!(db.verified_mir(f).unwrap().specializations.len(), 1);
    assert_eq!(
        db.verified_mir(f).unwrap().specializations.len(),
        cold4.verified_mir(cf4).unwrap().specializations.len()
    );
    let out4 = slime_vm::Vm::new(db.verified_mir(f).unwrap())
        .call_by_name("run", vec![])
        .unwrap();
    assert!(matches!(out4, slime_vm::Value::I32(42)));
}

#[test]
fn mir_specialization_gc_collects_mutual_recursion_cycle() {
    let v1 = "\
fn even_g<T>(n: i32, tag: T) -> bool {
    if n == 0 { true } else { odd_g(n - 1, tag) }
}
fn odd_g<T>(n: i32, tag: T) -> bool {
    if n == 0 { false } else { even_g(n - 1, tag) }
}
fn entry() -> bool { even_g(4, 1i32) }
";
    let mut db = SlimeDb::new();
    let f = db.set_file("cyc.slime", v1).file;
    assert!(db.diagnostics(f).is_empty(), "{}", db.diagnostics_human(f));
    assert_eq!(db.verified_mir(f).unwrap().specializations.len(), 2);

    let v2 = v1.replace("even_g(4, 1i32)", "true");
    let r2 = db.set_file("cyc.slime", &v2);
    assert_eq!(r2.mir_evicted_specializations, 2, "{r2:?}");
    assert!(db.verified_mir(f).unwrap().specializations.is_empty());
    let mut cold = SlimeDb::new();
    let cf = cold.set_file("cyc.slime", &v2).file;
    assert_eq!(
        db.verified_mir(f).unwrap().functions,
        cold.verified_mir(cf).unwrap().functions
    );
}

#[test]
fn return_loan_contract_change_invalidates_callers() {
    let v1 = "\
fn pick(a: str, b: str) -> str from a { a }
fn use_pick(x: str, y: str) -> usize {
    let r = pick(x, y)
    r.len()
}
";
    let mut db = SlimeDb::new();
    let f = db.set_file("loans.slime", v1).file;
    assert!(db.diagnostics(f).is_empty(), "{}", db.diagnostics_human(f));

    let v2_clean = "\
fn x_flag() -> bool { true }
fn pick(a: str, b: str) -> str from a, b { if x_flag() { a } else { b } }
fn use_pick(x: str, y: str) -> usize {
    let r = pick(x, y)
    r.len()
}
";
    let r2 = db.set_file("loans.slime", v2_clean);
    assert!(
        r2.changed_sigs.iter().any(|s| s.contains("pick")),
        "expected pick sig change when `from` changes: {r2:?}"
    );
    assert!(
        r2.rechecked_defs.iter().any(|s| s.contains("use_pick")),
        "expected caller use_pick to be rechecked when `from` changes: {r2:?}"
    );

    // Changing only `from a` -> `from b` on identical body must also change sig hash.
    let v3 = "\
fn pick(a: str, b: str) -> str from a { \"ok\" }
fn caller(mut a: String, b: String) -> usize {
    let r = pick(a, b)
    a.len() + r.len()
}
";
    let mut db2 = SlimeDb::new();
    let f2 = db2.set_file("loans2.slime", v3).file;
    assert!(db2.diagnostics(f2).is_empty(), "{}", db2.diagnostics_human(f2));
    let v4 = v3.replace("-> str from a", "-> str from a, b");
    let r4 = db2.set_file("loans2.slime", &v4);
    assert!(
        r4.changed_sigs.iter().any(|s| s.contains("pick")),
        "expected pick sig hash to change on `from a` -> `from a, b`: {r4:?}"
    );
    assert!(
        r4.rechecked_defs.iter().any(|s| s.contains("caller")),
        "expected caller recheck on `from a` -> `from a, b`: {r4:?}"
    );
    assert!(db2.diagnostics(f2).is_empty(), "{}", db2.diagnostics_human(f2));
}

#[test]
fn incremental_mir_lowering_with_enums_matches_cold_build() {
    let v1 = "\
enum Color { Red, Green, Blue }
enum Msg { Move { dx: i32, dy: i32 }, Stop }
fn score(c: Color, m: Msg) -> i32 {
    let base = match c {
        Color.Red => 10,
        Color.Green => 20,
        Color.Blue => 30,
    }
    match m {
        Msg.Move { dx, dy } => base + dx + dy,
        Msg.Stop => base,
    }
}
fn run() -> i32 {
    score(Color.Green, Msg.Move { dx: 3, dy: 4 })
}
";
    let mut db = SlimeDb::new();
    let f = db.set_file("enums.slime", v1).file;
    assert!(db.diagnostics(f).is_empty(), "{}", db.diagnostics_human(f));
    let out1 = slime_vm::Vm::new(db.verified_mir(f).unwrap())
        .call_by_name("run", vec![])
        .unwrap();
    assert!(matches!(out1, slime_vm::Value::I32(27)), "{out1:?}");

    // Edit body of `score` inside module containing unit + struct-variant enums.
    let v2 = v1.replace("base + dx + dy", "base + dx * 2 + dy");
    let r2 = db.set_file("enums.slime", &v2);
    assert!(db.diagnostics(f).is_empty(), "rev2 diags: {}", db.diagnostics_human(f));
    assert!(db.verified_mir(f).is_some(), "rev2 mir missing");
    assert!(r2.mir_reused_functions >= 1, "expected in-place MIR reuse: {r2:?}");
    let out2 = slime_vm::Vm::new(db.verified_mir(f).unwrap())
        .call_by_name("run", vec![])
        .unwrap();
    assert!(matches!(out2, slime_vm::Value::I32(30)), "{out2:?}");

    let mut cold = SlimeDb::new();
    let cf = cold.set_file("enums.slime", &v2).file;
    assert_eq!(
        db.verified_mir(f).unwrap().functions,
        cold.verified_mir(cf).unwrap().functions
    );
}

#[test]
fn clock_fixture_edits_invalidate_only_the_affected_test() {
    let source = r#"test "sample" uses { Clock } replay "one" { assert Clock.delta_secs() >= 0.0 }
test "other" { assert true }
"#;
    let mut db = SlimeDb::new();
    let path = "fixture.slime";
    let file = db.set_file(path, source).file;
    assert!(db.diagnostics(file).is_empty());
    for next in [Some("two"), None, Some("restored")] {
        let clause = next.map(|s| format!(" replay \"{s}\"")).unwrap_or_default();
        let revision = source.replace(" replay \"one\"", &clause);
        let update = db.set_file(path, &revision);
        assert!(!update.cache_hit);
        assert_eq!(update.changed_bodies, ["test:sample"]);
        assert!(update.changed_sigs.is_empty());
        assert_eq!(update.affected_tests, ["sample"]);
        let fixtures = &db.verified_mir(file).expect("verified test module").provider_tests;
        assert_eq!(fixtures.get("__test_0_sample").map(String::as_str), next);
        assert!(db.set_file(path, &revision).cache_hit);
    }
}

#[test]
fn replay_fixtures_with_shared_labels_retain_independent_inputs() {
    let source = r#"test "time" uses { Clock } replay "a" { assert true }
test "time" uses { Clock } replay "b" { assert true }
"#;
    let mut db = SlimeDb::new();
    let path = "same-label.slime";
    let file = db.set_file(path, source).file;
    assert!(db.diagnostics(file).is_empty());
    let update = db.set_file(path, source.replace("\"a\"", "\"b\""));
    assert_eq!(update.affected_tests, ["time"]);
    let fixtures = &db.verified_mir(file).expect("verified tests").provider_tests;
    assert_eq!(fixtures["__test_0_time"], "b");
    assert_eq!(fixtures["__test_1_time"], "b");
}

#[test]
fn release_order_edits_invalidate_the_test_and_preserve_clock_inputs() {
    let source = r#"test "clock" uses { Clock } replay "one" releases "v1:3:t2,t3,t1" { assert true }
test "other" releases "v1:1:c1" { assert true }
"#;
    let mut db = SlimeDb::new();
    let path = "releases.slime";
    let file = db.set_file(path, source).file;
    assert!(db.diagnostics(file).is_empty());
    for next in [Some("v1:3:t3,t2,t1"), None, Some("v1:1:t1")] {
        let clause = next.map(|s| format!(" releases \"{s}\"")).unwrap_or_default();
        let revision = source.replace(" releases \"v1:3:t2,t3,t1\"", &clause);
        let update = db.set_file(path, &revision);
        assert!(!update.cache_hit);
        assert_eq!(update.changed_bodies, ["test:clock"]);
        assert!(update.changed_sigs.is_empty());
        assert_eq!(update.affected_tests, ["clock"]);
        let mir = db.verified_mir(file).expect("verified tests");
        assert_eq!(mir.release_tests.get("__test_0_clock").map(String::as_str), next);
        assert_eq!(mir.provider_tests["__test_0_clock"], "one");
        assert_eq!(mir.release_tests["__test_1_other"], "v1:1:c1");
        assert!(db.set_file(path, &revision).cache_hit);
    }
}

#[test]
fn release_fixtures_with_shared_labels_survive_relocation() {
    let mut db = SlimeDb::new();
    let path = "release-duplicates.slime";
    let original = r#"test "owners" releases "v1:1:t1" { assert true }
test "owners" releases "v1:1:c1" { assert true }
"#;
    let file = db.set_file(path, original).file;
    assert!(db.diagnostics(file).is_empty());
    for (left, right) in [("v1:3:t2,t3,t1", "v1:1:c1"), ("v1:3:t2,t3,t1", "v1:1:t1")] {
        let changed = original.replace("v1:1:t1", left).replace("v1:1:c1", right);
        assert_eq!(db.set_file(path, changed).affected_tests, ["owners"]);
        let mir = db.verified_mir(file).expect("verified tests");
        assert_eq!(mir.release_tests["__test_0_owners"], left);
        assert_eq!(mir.release_tests["__test_1_owners"], right);
    }
}

#[test]
fn view_reassignment_edits_match_fresh_diagnostics_and_verified_code() {
    let strings = [
        ("", "v = b.as_str()", "a.clear()", true),
        ("", "v = a.as_str()", "a.clear()", false),
        ("// café 🍵\r\n", "v = a.as_str()", "a.clear()", false),
        ("// café 🍵\r\n", "v = a.as_str()", "b.clear()", true),
        ("", "if flag { v = b.as_str() }", "b.clear()", false),
        (
            "",
            "if flag { v = b.as_str() } else { b.clear() }",
            "",
            true,
        ),
        (
            "",
            "if flag { let tmp = String.from(\"x\")\nv = tmp.as_str() }",
            "",
            false,
        ),
        ("", "v = b.as_str()", "a.clear()", true),
    ]
    .into_iter()
    .map(|(prefix, rebind, write, valid)| {
        let source = format!(
            r#"{prefix}fn unchanged() -> i32 {{ 7 }}
fn inspect(mut a: String, mut b: String, flag: bool) -> bool {{
    let mut v = a.as_str()
    {rebind}
    {write}
    v == "tea"
}}"#
        );
        (source, valid)
    });
    let slices = [
        ("", "v = b.as_slice()", "a.clear()", true),
        ("", "v = b.as_slice()", "b.clear()", false),
        ("// café 🍵\r\n", "v = b.as_slice()", "b.clear()", false),
        ("", "if flag { v = b.as_slice() }", "a.clear()", false),
        (
            "",
            "if flag { v = b.as_slice() } else { v = b[0..1] }",
            "a.clear()",
            true,
        ),
        (
            "",
            "if flag { let inner = [4, 5]\nv = inner.as_slice() }",
            "",
            false,
        ),
        ("", "v = b.as_slice()", "a.clear()", true),
    ]
    .into_iter()
    .map(|(prefix, rebind, write, valid)| {
        let source = format!(
            r#"{prefix}fn unchanged() -> i32 {{ 7 }}
fn inspect(mut a: Vec<i32>, mut b: Vec<i32>, flag: bool) -> i32 {{
    let mut v = a.as_slice()
    {rebind}
    {write}
    v[0]
}}"#
        );
        (source, valid)
    });
    let mut warm = SlimeDb::new();
    let mut reused = 0;
    for (source, valid) in strings.chain(slices) {
        let change = warm.set_file("loans.slime", &source);
        let mut cold = SlimeDb::new();
        let fresh = cold.set_file("loans.slime", &source);
        reused += usize::from(change.reused_defs.iter().any(|k| k == "fn:unchanged"));
        assert_eq!(
            warm.diagnostics_json(change.file),
            cold.diagnostics_json(fresh.file),
            "{source}"
        );
        assert_eq!(warm.verified_mir(change.file).is_some(), valid, "{source}");
        if valid {
            assert_eq!(
                warm.verified_mir(change.file).unwrap().functions,
                cold.verified_mir(fresh.file).unwrap().functions
            );
        } else {
            assert!(cold.verified_mir(fresh.file).is_none());
            assert!(warm.diagnostics_json(change.file).contains("E0409"));
        }
    }
    assert!(reused > 0, "the incremental path must run");
}

#[test]
fn task_edits_match_clean_capture_diagnostics_and_lowering() {
    let mut warm = SlimeDb::new();
    let mut reused = false;
    for (prefix, binding, source, write, payload, error) in [
        ("", "", "a", "b", "i32", None),
        ("", "let _ = ", "a", "b", "i32", None),
        ("", "let _ = ", "a", "a", "i32", Some("E0421")),
        (
            "// tâche 🍵\r\n",
            "let _ = ",
            "a",
            "a",
            "i32",
            Some("E0421"),
        ),
        ("", "let _ = ", "b", "a", "i32", None),
        ("", "let unit = ", "b", "a", "Option<str>", Some("E0425")),
        ("", "let unit = ", "b", "a", "i32", None),
        ("", "", "a", "b", "i32", None),
    ] {
        let text = format!(
            "{prefix}fn unchanged() -> i32 {{ 7 }}
fn observe() -> u64 {{
    let ch: Chan<{payload}> = Chan.bounded(2usize)
    let mut a = [1i32, 2i32]
    let mut b = [3i32, 4i32]
    let label = {source}.as_slice()
    let trace = AtomicU64.new(0u64)
    tasks {{
        {binding}spawn {{ trace.store(label[1].to_u64()) }}
        {write}[1] = 0
    }}
    trace.load()
}}"
        );
        let edit = warm.set_file("tasks.slime", &text);
        let mut clean = SlimeDb::new();
        let fresh = clean.set_file("tasks.slime", &text);
        reused |= edit.reused_defs.iter().any(|k| k == "fn:unchanged");
        let diagnostics = warm.diagnostics_json(edit.file);
        assert_eq!(diagnostics, clean.diagnostics_json(fresh.file), "{text}");
        let actual = warm.verified_mir(edit.file);
        let expected = clean.verified_mir(fresh.file);
        if let Some(code) = error {
            assert!(diagnostics.contains(code), "{text}: {diagnostics}");
            assert!(actual.is_none() && expected.is_none());
        } else {
            assert_eq!(
                actual.expect("incremental MIR").functions,
                expected.expect("fresh MIR").functions,
                "{text}"
            );
        }
    }
    assert!(reused, "the incremental path must run");
}

#[test]
fn generic_transfer_requirements_follow_body_edits_and_rekeyed_calls() {
    let mut db = SlimeDb::new();
    let mut reused = false;
    for (prefix, action, ty, invalid) in [
        ("", "", "str", false),
        ("", "let _ = ch.send(x)", "str", true),
        ("", "let _ = ch.send(x)", "i32", false),
        ("// déplacé 🍵\r\n", "let _ = ch.send(x)", "str", true),
        ("", "", "str", false),
        ("fn extra() -> i32 { 42 }\n", "", "str", false),
        ("fn extra() -> i32 { 42 }\n", "let _ = ch.recv()", "str", true),
        ("fn extra() -> i32 { 42 }\n", "", "str", false),
        ("", "let _ = ch.recv()", "str", true),
        ("", "", "str", false),
    ] {
        let src = format!("{prefix}fn stable() -> bool {{ true }}
fn publish<T>(ch: Chan<T>, x: T) {{ {action} }}
fn relay<U>(ch: Chan<U>, x: U) {{ publish(ch, x) }}
fn run(ch: Chan<{ty}>, value: {ty}) {{ relay(ch, value) }}");
        let edit = db.set_file("transfer.slime", &src);
        let mut fresh = SlimeDb::new();
        let cold = fresh.set_file("transfer.slime", &src);
        reused |= edit.reused_defs.iter().any(|name| name == "fn:relay");
        let diagnostics = db.diagnostics_json(edit.file);
        assert_eq!(diagnostics, fresh.diagnostics_json(cold.file), "{src}");
        assert_eq!(diagnostics.contains("E0425"), invalid, "{src}: {diagnostics}");
        let actual = db.verified_mir(edit.file);
        let expected = fresh.verified_mir(cold.file);
        if invalid {
            assert!(actual.is_none() && expected.is_none());
        } else {
            assert_eq!(actual.expect("warm").functions, expected.expect("cold").functions, "{src}");
        }
    }
    assert!(reused, "must exercise unchanged forwarding bodies");
}

#[test]
fn generic_callback_constraints_track_the_selected_body_after_edits() {
    use TargetKind::{Native, Web};

    let mut db = SlimeDb::new();
    let mut retained = false;
    let shifted = "// rappel 🍵\r\nfn added() -> i32 { 8 }\n";
    let send = "ch.send(x)";
    for (prefix, body, callback, ty, target, invalid) in [
        ("", "true", "publish", "str", Native, false),
        ("", send, "publish", "str", Native, true),
        ("", send, "ignore", "str", Native, false),
        ("", send, "publish", "i32", Native, false),
        (shifted, send, "publish", "i32", Native, false),
        (shifted, send, "publish", "str", Native, true),
        (shifted, "true", "publish", "str", Native, false),
        (shifted, send, "publish", "u64", Web, false),
        (shifted, send, "publish", "u64", Native, false),
        ("", send, "publish", "str", Web, true),
        ("", "true", "publish", "str", Native, false),
    ] {
        let src = format!("{prefix}fn publish<T>(ch: Chan<T>, x: T) -> bool {{ {body} }}
fn ignore<T>(ch: Chan<T>, x: T) -> bool {{ true }}
fn apply<U>(f: fn(Chan<U>, U) -> bool, ch: Chan<U>, x: U) -> bool {{ f(ch, x) }}
fn run(ch: Chan<{ty}>, x: {ty}) -> bool {{ apply({callback}, ch, x) }}");
        let edit = db.set_file_for_target("callback.slime", &src, target);
        let mut cold = SlimeDb::new();
        let fresh = cold.set_file_for_target("callback.slime", &src, target);
        retained |= edit.reused_defs.iter().any(|name| name == "fn:run");
        let diagnostics = db.diagnostics_json(edit.file);
        assert_eq!(diagnostics, cold.diagnostics_json(fresh.file), "{src}");
        let warm = db.check_result(edit.file).unwrap();
        let expected = cold.check_result(fresh.file).unwrap();
        assert_eq!(warm.call_type_args, expected.call_type_args, "{src}");
        assert_eq!(warm.expr_types, expected.expr_types, "{src}");
        let actual = db.verified_mir(edit.file);
        let reference = cold.verified_mir(fresh.file);
        if invalid {
            let errors = db.diagnostics(edit.file);
            assert_eq!(errors.len(), 1, "{diagnostics}");
            assert_eq!(errors[0].code.map(|c| c.as_str()), Some("E0425"));
            let span = errors[0].primary_span().unwrap();
            assert_eq!(&src[span.start as usize..span.end as usize], "publish");
            assert!(actual.is_none() && reference.is_none());
        } else {
            assert!(db.diagnostics(edit.file).is_empty(), "{diagnostics}");
            let actual = actual.expect("warm callback");
            let reference = reference.expect("fresh callback");
            assert_eq!(actual.functions, reference.functions, "{src}");
            assert_eq!(actual.entry_points, reference.entry_points);
        }
    }
    assert!(retained, "exercise a retained function-value expression");
}

#[test]
fn long_inference_matches_fresh_checks_after_edits_rekeying_and_target_switches() {
    use std::fmt::Write;
    use TargetKind::{Native, Web};

    let mut chain = String::new();
    for i in 0..257 {
        writeln!(chain, "let x{} = identity(x{i} + 0)", i + 1).unwrap();
    }
    let mut warm = SlimeDb::new();
    let mut revise = |prefix: &str, first: &str, target, valid| {
        let src = format!(
            "{prefix}fn identity<T>(x: T) -> T {{ x }}
pub fn total() -> usize {{
let x0 = identity({first})
{chain}x257
}}"
        );
        let edit = warm.set_file_for_target("chain.slime", &src, target);
        let mut cold = SlimeDb::new();
        let fresh = cold.set_file_for_target("chain.slime", &src, target);
        let diagnostics = warm.diagnostics_json(edit.file);
        assert_eq!(diagnostics, cold.diagnostics_json(fresh.file), "{edit:?}");
        let actual = warm.check_result(edit.file).unwrap();
        let expected = cold.check_result(fresh.file).unwrap();
        assert_eq!(actual.expr_types, expected.expr_types);
        assert_eq!(actual.call_type_args, expected.call_type_args);
        assert_eq!(actual.call_type_args.len(), 258);
        let incremental = warm.verified_mir(edit.file);
        let reference = cold.verified_mir(fresh.file);
        if valid {
            assert!(warm.diagnostics(edit.file).is_empty(), "{diagnostics}");
            let incremental = incremental.expect("incremental MIR");
            let reference = reference.expect("fresh MIR");
            assert_eq!(incremental.functions, reference.functions);
            assert_eq!(incremental.entry_points, reference.entry_points);
        } else {
            let errors = warm.diagnostics(edit.file);
            assert_eq!(errors.len(), 1, "{diagnostics}");
            assert_eq!(errors[0].code.map(|c| c.as_str()), Some("E0319"));
            let span = errors[0].primary_span().unwrap();
            assert_eq!(&src[span.start as usize..span.end as usize], first);
            assert!(incremental.is_none() && reference.is_none());
        }
        let total = warm.hir(edit.file).unwrap().defs.iter().find(|d| d.name == "total").unwrap().id;
        (edit, total)
    };

    let prefix = "// déplacé 🍵\r\nfn extra() -> bool { true }\n";
    let wide = "4294967296";
    revise("", "7", Native, true);
    let (body, original) = revise("", wide, Native, true);
    assert!(body.rechecked_defs.iter().any(|k| k == "fn:total"), "{body:?}");
    assert!(body.reused_defs.iter().any(|k| k == "fn:identity"), "{body:?}");
    let (moved, shifted) = revise(prefix, wide, Native, true);
    assert_ne!(original, shifted);
    assert!(moved.reused_defs.iter().any(|k| k == "fn:total"), "{moved:?}");
    let (web, _) = revise(prefix, wide, Web, false);
    assert!(web.target_changed);
    revise(prefix, "255", Web, true);
    revise(prefix, wide, Web, false);
    let (native, _) = revise(prefix, wide, Native, true);
    assert!(native.target_changed);
    let (restored, id) = revise("", wide, Native, true);
    assert_eq!(id, original);
    assert!(restored.reused_defs.iter().any(|k| k == "fn:total"), "{restored:?}");
}

#[test]
fn projected_view_edits_match_fresh_diagnostics_and_verified_mir() {
    let mut db = SlimeDb::new();
    let mut reused = false;
    let moved = "// mis à jour 🍵\r\nfn extra() -> i32 { 9 }\n";
    let swap = "p.labels.first = c.as_str()";
    let branch = "if flag { p.labels.first = c.as_str() }";
    let derived = "p.labels.first = p.labels.second.trim()";
    let repeated = "for i in 0usize..2usize { p.labels.first = p.labels.second\np.labels.second = c.as_str() }";
    let both = "if flag { p.labels.first = c.as_str() } else { p.labels.first = p.labels.second }";
    for (prefix, change, cleared, read, conflict) in [
        ("", "", "c", "first", false),
        ("", swap, "c", "first", true),
        ("", swap, "a", "first", false),
        ("", swap, "b", "first", false),
        ("", swap, "b", "second", true),
        ("", branch, "a", "first", true),
        ("", derived, "a", "first", false),
        ("", derived, "b", "first", true),
        ("", repeated, "c", "first", true),
        ("", repeated, "a", "second", false),
        ("", both, "a", "first", false),
        (moved, both, "a", "first", false),
        (moved, both, "b", "first", true),
        (moved, branch, "a", "second", false),
        (moved, "", "a", "first", true),
        ("", swap, "a", "first", false),
    ] {
        let src = format!(r#"{prefix}view struct Pair {{ first: str, second: str }}
view struct Packet {{ labels: Pair, count: i32 }}
fn stable() -> bool {{ true }}
pub fn inspect(flag: bool) -> bool {{
    let mut a = String.from("old")
    let mut b = String.from("peer")
    let mut c = String.from("tea")
    let mut p = Packet {{ labels: Pair {{ first: a.as_str(), second: b.as_str() }}, count: 7 }}
    {change}
    {cleared}.clear()
    p.labels.{read} == "tea"
}}"#);
        let edit = db.set_file("projected.slime", &src);
        let mut fresh = SlimeDb::new();
        let cold = fresh.set_file("projected.slime", &src);
        reused |= edit.reused_defs.iter().any(|k| k == "fn:stable");
        let diagnostics = db.diagnostics_json(edit.file);
        assert_eq!(diagnostics, fresh.diagnostics_json(cold.file), "{src}");
        let warm = db.verified_mir(edit.file);
        let reference = fresh.verified_mir(cold.file);
        if conflict {
            for code in ["E0404", "E0409"] {
                assert!(diagnostics.contains(code), "{src}: {diagnostics}");
            }
            assert!(warm.is_none() && reference.is_none(), "{src}");
        } else {
            assert!(db.diagnostics(edit.file).is_empty(), "{src}: {diagnostics}");
            assert!(warm.is_some() && reference.is_some(), "{src}: {diagnostics}");
            assert_eq!(warm.expect("warm").functions, reference.expect("cold").functions, "{src}");
        }
    }
    assert!(reused, "the incremental path must reuse unchanged functions");
}

#[test]
fn private_alias_capabilities_recheck_affected_callers_after_body_edits() {
    let mut db = SlimeDb::new();
    for (prefix, body, required) in [
        ("", "0.5", false),
        ("", "Clock.delta_secs()", true),
        ("", "1.5", false),
        ("fn extra() -> i32 { 1 }\n", "Clock.delta_secs()", true),
        ("fn extra() -> i32 { 1 }\n", "0.25", false),
    ] {
        let src = format!("{prefix}fn untouched() -> i32 {{ 12 }}
fn stable() -> i32 {{ untouched() }}
fn sample() -> f32 {{ {body} }}
fn relay() -> f32 {{ let read = sample\nread() }}
pub fn result() -> f32 {{ relay() }}");
        let edit = db.set_file("caps.slime", &src);
        let mut fresh = SlimeDb::new();
        let cold = fresh.set_file("caps.slime", &src);
        let diagnostics = db.diagnostics_json(edit.file);
        assert_eq!(diagnostics, fresh.diagnostics_json(cold.file), "{src}: {edit:?}");
        assert_eq!(diagnostics.contains("E0315"), required, "{src}: {diagnostics}");
        if required {
            assert!(edit.reused_defs.iter().any(|key| key == "fn:stable"), "{edit:?}");
            assert!(edit.rechecked_defs.iter().any(|key| key == "fn:result"), "{edit:?}");
        }
    }
}

#[test]
fn capability_edits_refresh_callback_types_and_tests_without_rechecking_stable_bodies() {
    for caller in [
        "fn apply(f: fn() -> f32) -> f32 { f() }\nfn use_it() -> f32 { apply(sample) }",
        "test \"alias\" { let read = sample\nlet _ = read() }",
        "pub fn granted() -> f32 uses { Clock } { let read = sample\nread() }",
    ] {
        let mut db = SlimeDb::new();
        for body in ["0.5", "Clock.delta_secs()", "0.75"] {
            let src = format!("fn keep() -> i32 {{ 42 }}\nfn sample() -> f32 {{ {body} }}\n{caller}");
            let edit = db.set_file("edits.slime", &src);
            let mut fresh = SlimeDb::new();
            let cold = fresh.set_file("edits.slime", &src);
            assert_eq!(db.diagnostics_json(edit.file), fresh.diagnostics_json(cold.file), "{src}: {edit:?}");
            let actual = db.check_result(edit.file).unwrap();
            let expected = fresh.check_result(cold.file).unwrap();
            assert_eq!(actual.inferred_caps, expected.inferred_caps, "{src}: {edit:?}");
            assert_eq!(actual.expr_types, expected.expr_types, "{src}: {edit:?}");
            assert_eq!(
                db.verified_mir(edit.file).map(|m| &m.functions),
                fresh.verified_mir(cold.file).map(|m| &m.functions),
                "{src}: {edit:?}"
            );
        }
    }
}
