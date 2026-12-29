#![allow(clippy::unwrap_used, missing_docs)]

//! Differential editor checks for R13: relocation, std-module isolation and
//! stale-query freedom under mixed move/delete/rename/paste edit scripts.

use slime_db::SlimeDb;
use slime_diagnostics::FileId;
use slime_pkg::TargetKind;
use slime_vm::{Value, Vm};

const PATH: &str = "editor_identity.slime";

fn compare_queries(warm: &SlimeDb, clean: &SlimeDb, id: FileId, text: &str) {
    for off in 0..=text.len() as u32 {
        assert_eq!(warm.hover(id, off), clean.hover(id, off), "hover at {off} in:\n{text}");
        assert_eq!(
            warm.goto_definition(id, off),
            clean.goto_definition(id, off),
            "definition at {off} in:\n{text}"
        );
        assert_eq!(
            warm.references(id, off),
            clean.references(id, off),
            "references at {off} in:\n{text}"
        );
        assert_eq!(
            warm.completions(id, off),
            clean.completions(id, off),
            "completions at {off} in:\n{text}"
        );
    }
}

fn compare_anchor_queries(warm: &SlimeDb, clean: &SlimeDb, id: FileId, text: &str) {
    let mut offsets = Vec::new();
    for needle in ["count", "rows", "row", "alpha", "beta", "Rgba", "pasted", "retain_mut", "{}"] {
        if let Some((i, _)) = text.match_indices(needle).next() {
            offsets.push(i as u32);
            offsets.push((i + needle.len().saturating_sub(1)) as u32);
        }
    }
    for off in (0..text.len() as u32).step_by(89) {
        offsets.push(off);
    }
    offsets.push(text.len() as u32);
    offsets.sort_unstable();
    offsets.dedup();
    for off in offsets {
        assert_eq!(warm.hover(id, off), clean.hover(id, off), "hover at {off}");
        assert_eq!(
            warm.goto_definition(id, off),
            clean.goto_definition(id, off),
            "definition at {off}"
        );
        assert_eq!(
            warm.references(id, off),
            clean.references(id, off),
            "references at {off}"
        );
        assert_eq!(warm.completions(id, off), clean.completions(id, off), "completions at {off}");
    }
}
fn compare_index(warm: &SlimeDb, clean: &SlimeDb, id: FileId, text: &str) {
    let a = warm.file_index(id).expect("warm index");
    let b = clean.file_index(id).expect("clean index");
    assert_eq!(a.symbols, b.symbols, "symbols in:\n{text}");
    assert_eq!(a.hovers, b.hovers, "hovers in:\n{text}");
    assert_eq!(a.occurrences, b.occurrences, "occurrences in:\n{text}");
    assert_eq!(a.scopes, b.scopes, "scopes in:\n{text}");
    assert_eq!(a.deps, b.deps, "deps in:\n{text}");
    assert_eq!(a.rev_deps, b.rev_deps, "rev_deps in:\n{text}");
    assert_eq!(a.proj_deps, b.proj_deps, "proj_deps in:\n{text}");
    assert_eq!(a.rev_proj_deps, b.rev_proj_deps, "rev_proj_deps in:\n{text}");
    assert_eq!(a.tests, b.tests, "tests in:\n{text}");
    assert_eq!(a.struct_fields, b.struct_fields, "struct_fields in:\n{text}");
    assert_eq!(a.type_methods, b.type_methods, "type_methods in:\n{text}");
}

fn compare_result(db: &SlimeDb, id: FileId) -> Option<i64> {
    let module = db.verified_mir(id)?;
    match Vm::new(module).call_by_name("count", vec![]).ok()? {
        Value::U64(v) => Some(v as i64),
        Value::U32(v) => Some(v as i64),
        Value::I64(v) => Some(v),
        Value::I32(v) => Some(i64::from(v)),
        _ => None,
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

const BLOCKS: &[&str] = &[
    "use std.color.{Rgba}\n",
    "@copy pub struct Row { pub n: u32 }\n",
    "fn alpha() -> u32 { 7u32 }\n",
    "fn beta() -> u32 { 3u32 }\n",
    "fn count() -> usize {\n    let mut rows = table.<Row>.with_capacity(2u32)\n    let _ = rows.insert(Row { n: 1u32 })\n    rows.retain_mut(|mut row| row.n > 0u32)\n    rows.len()\n}\n",
    "test \"counts\" { assert count() == 1usize }\n",
    "// moved pasted declaration café 🍵\nfn pasted(x: u32) -> u32 { x + alpha() + beta() }\n",
];

fn render(blocks: &[String]) -> String {
    blocks.concat()
}

fn run_trial(edits: usize, seed: u64, query_every: usize) {
    let mut rng = Rng(seed);
    let mut blocks: Vec<String> = BLOCKS.iter().map(|s| (*s).to_owned()).collect();
    let mut warm = SlimeDb::new();
    let mut text = render(&blocks);
    let mut target = TargetKind::Native;
    let first = warm.set_file_for_target(PATH, &text, target);
    let id = first.file;
    for step in 0..edits {
        let before = text.clone();
        let kind = step % 11;
        match kind {
            0 | 1 => {
                if blocks.len() > 1 {
                    let from = rng.below(blocks.len());
                    let item = blocks.remove(from);
                    let to = rng.below(blocks.len() + 1);
                    blocks.insert(to, item);
                }
            }
            2 => {
                if blocks.len() > 1 {
                    let at = rng.below(blocks.len());
                    blocks.remove(at);
                }
            }
            3 => {
                let from = rng.below(BLOCKS.len());
                let to = rng.below(blocks.len() + 1);
                blocks.insert(to, BLOCKS[from].to_owned());
            }
            4 => {
                let at = rng.below(blocks.len());
                if let Some(block) = blocks.get_mut(at) {
                    let names = ["alpha", "beta", "Row", "count", "row", "rows", "pasted", "n"];
                    let from = names[rng.below(names.len())];
                    let to = names[rng.below(names.len())];
                    if block.contains(from) {
                        *block = block.replacen(from, to, 1);
                    }
                }
            }
            5 => {
                let fragments = [
                    "fn broken( {",
                    "/* comment spanning declarations",
                    "}",
                    "let = ;",
                    "fn pasted2() -> i32 { 1 }",
                    "// 🍃 paste\n",
                ];
                let frag = fragments[rng.below(fragments.len())];
                let at = rng.below(blocks.len());
                if let Some(block) = blocks.get_mut(at) {
                    let at = block.find('\n').map_or(block.len(), |n| n + 1);
                    block.insert_str(at, frag);
                }
            }
            6 => {
                let at = rng.below(blocks.len());
                if let Some(block) = blocks.get_mut(at) {
                    *block = block.replace("1u32", "2u32").replace("2u32", "1u32");
                    if *block == before && step % 2 == 0 {
                        block.push_str("// note\n");
                    }
                }
            }
            7 => {
                let missing = BLOCKS[rng.below(BLOCKS.len())].to_owned();
                if !blocks.contains(&missing) {
                    blocks.push(missing);
                } else {
                    let at = rng.below(blocks.len());
                    blocks.remove(at);
                }
            }
            8 => {
                let at = rng.below(blocks.len());
                blocks[at] = blocks[at].replace("> 0u32", ">= 0u32");
            }
            9 => {
                let at = rng.below(blocks.len());
                blocks[at] = BLOCKS[rng.below(BLOCKS.len())].to_owned();
            }
            _ => {
                let len = blocks.len();
                if rng.below(2) == 0 && len > 2 {
                    let at = rng.below(len);
                    blocks.swap(0, at);
                } else {
                    let at = rng.below(len);
                    if let Some(block) = blocks.get_mut(at) {
                        *block = block.replacen("fn ", "fn  ", 1);
                    }
                }
            }
        }
        text = render(&blocks);
        if text == before {
            let at = rng.below(blocks.len());
            blocks[at].push_str(&format!("// step {step}\n"));
            text = render(&blocks);
        }
        if step % 211 == 210 {
            target = match target {
                TargetKind::Native => TargetKind::Web,
                TargetKind::Web => TargetKind::Native,
            };
        }
        let report = warm.set_file_for_target(PATH, &text, target);
        let mut clean = SlimeDb::new();
        let cold_report = clean.set_file_for_target(PATH, &text, target);
        assert_eq!(
            warm.diagnostics_json(id),
            clean.diagnostics_json(cold_report.file),
            "step {step} (kind {kind}) diagnostics:\n{text}"
        );
        assert_eq!(
            warm.diagnostics(id),
            clean.diagnostics(cold_report.file),
            "step {step} (kind {kind}) diagnostics list"
        );
        compare_index(&warm, &clean, id, &text);
        assert_eq!(
            warm.verified_mir(id).map(|m| &m.functions),
            clean.verified_mir(cold_report.file).map(|m| &m.functions),
            "step {step} (kind {kind}) MIR"
        );
        assert_eq!(
            compare_result(&warm, id),
            compare_result(&clean, cold_report.file),
            "step {step} (kind {kind}) output"
        );
        if step % query_every == 0 {
            compare_queries(&warm, &clean, id, &text);
        } else {
            compare_anchor_queries(&warm, &clean, id, &text);
        }
        assert!(report.revision > 0);
    }
}

#[test]
fn mixed_edits_match_clean_database() {
    run_trial(120, 0x9e37_79b9_7f4a_7c15, 8);
}

#[test]
fn std_module_declarations_do_not_shadow_user_navigation() {
    let source = "use std.color.{Rgba}\n\
@copy pub struct Boxed { pub n: u32 }\n\
fn read(b: Boxed) -> u32 { b.n }\n\
fn tint(c: Rgba) -> f32 { c.r }\n\
fn shade(c: Rgba) -> Rgba { Rgba { r: c.r, g: c.g, b: c.b, a: c.a } }\n";
    let mut warm = SlimeDb::new();
    let id = warm.set_file("std_isolation.slime", source).file;
    let mut clean = SlimeDb::new();
    let expected = clean.set_file("std_isolation.slime", source).file;
    assert_eq!(warm.diagnostics_json(id), clean.diagnostics_json(expected));
    compare_index(&warm, &clean, id, source);
    let idx = warm.file_index(id).unwrap();
    let names: Vec<&str> = idx.symbols.iter().map(|s| s.name.as_str()).collect();
    assert!(names.contains(&"Boxed") && names.contains(&"tint"));
    assert!(!names.iter().any(|n| *n == "Rgba" || *n == "Hsva" || n.starts_with("std__")));
    assert!(idx.hovers.iter().all(|h| h.span.end as usize <= source.len()));
    assert!(idx.occurrences.iter().all(|o| o.span.end as usize <= source.len()));
    let field_dot = (source.find("b.n").unwrap() + 2) as u32;
    let comps = warm.completions(id, field_dot);
    assert!(comps.iter().any(|c| c.label == "n"), "{comps:?}");
    let mut cold = SlimeDb::new();
    let cold_id = cold.set_file("std_isolation.slime", source).file;
    assert_eq!(comps, cold.completions(cold_id, field_dot));
    assert!(comps.iter().any(|c| c.label == "n"));
}

#[test]
fn std_source_file_indexes_as_user_code_when_edited() {
    let base = include_str!("../../../std/utf8.slime");
    let mut warm = SlimeDb::new();
    let id = warm.set_file("std/utf8.slime", base).file;
    assert!(warm.document_symbols(id).iter().any(|s| s.name == "Utf8Policy"));
    assert!(!warm.file_index(id).unwrap().occurrences.is_empty());
    let moved = format!("// 🍃 moved\n{base}");
    let swapped = {
        let mut lines: Vec<&str> = base.lines().collect();
        let last = lines.len() - 1;
        lines.swap(0, last);
        lines.join("\n")
    };
    for (step, source) in [moved, swapped].iter().enumerate() {
        let report = warm.set_file("std/utf8.slime", source);
        let mut clean = SlimeDb::new();
        let cold = clean.set_file("std/utf8.slime", source);
        assert_eq!(warm.diagnostics_json(id), clean.diagnostics_json(cold.file), "step {step}");
        compare_index(&warm, &clean, id, source);
        assert_eq!(
            warm.verified_mir(id).map(|m| &m.functions),
            clean.verified_mir(cold.file).map(|m| &m.functions),
            "step {step} MIR"
        );
        assert!(warm.document_symbols(id).iter().any(|s| s.name == "Utf8Policy"));
        let _ = report;
    }
}

#[test]
fn same_length_comment_edits_with_existing_diagnostics_match_clean_build() {
    let duplicate = "// one\nfn a(x: u8) -> u8 { x }\n// expect 2\nfn a(x: u8) -> u8 { x }\nfn b() -> u8 { a(1u8) }\n";
    let merged = duplicate.replace("2\nfn a", "/*fn a");
    let mut db = SlimeDb::new();
    let id = db.set_file("diag_move.slime", duplicate).file;
    let report = db.set_file("diag_move.slime", &merged);
    let mut clean = SlimeDb::new();
    let cold = clean.set_file("diag_move.slime", &merged);
    assert_eq!(db.diagnostics_json(id), clean.diagnostics_json(cold.file));
    assert_eq!(db.diagnostics(id), clean.diagnostics(cold.file));
    compare_index(&db, &clean, id, &merged);
    assert_eq!(
        db.verified_mir(id).map(|m| &m.functions),
        clean.verified_mir(cold.file).map(|m| &m.functions)
    );

    let invalid = "fn f() -> f32 { let a = 1.0\n a.tru1u32i32() }\n";
    let moved = format!("// 🍃 step\n{invalid}");
    let mut err_db = SlimeDb::new();
    let eid = err_db.set_file("diag_error.slime", invalid).file;
    let er = err_db.set_file("diag_error.slime", &moved);
    let mut err_clean = SlimeDb::new();
    let ecold = err_clean.set_file("diag_error.slime", &moved);
    assert_eq!(err_db.diagnostics_json(eid), err_clean.diagnostics_json(ecold.file));
    assert!(err_db.diagnostics_json(eid).contains("E0310"));
    assert!(!err_db.diagnostics_json(eid).contains("E0323"));
    let _ = (report, er);
}

#[test]
fn added_block_function_matches_fresh_hir_and_navigation() {
    let before = "fn f(i: u32) -> u32 { let mut v = i\n v }\n";
    let after = "fn f(i: u32) -> u32 { let mut v = i\n fn probe_a(x: u32) -> u32 { x + 1u32 }\n v }\n";
    let mut warm = SlimeDb::new();
    let id = warm.set_file("block_item.slime", before).file;
    let report = warm.set_file("block_item.slime", after);
    let mut clean = SlimeDb::new();
    let cold = clean.set_file("block_item.slime", after);
    assert_eq!(warm.diagnostics_json(id), clean.diagnostics_json(cold.file));
    compare_index(&warm, &clean, id, after);
    assert_eq!(
        warm.verified_mir(id).map(|m| &m.functions),
        clean.verified_mir(cold.file).map(|m| &m.functions)
    );
    assert!(warm.document_symbols(id).iter().any(|s| s.name == "__slime_local_1_probe_a"));
    let _ = report;
}

#[test]
fn user_declaration_copied_at_std_module_offsets_is_still_indexed() {
    let std_color = include_str!("../../../std/color.slime");
    let prefix_end = std_color.find("\n@copy\npub struct Hsva").unwrap();
    let prefix = &std_color[..prefix_end];
    let source = format!(
        "{prefix}use std.color.{{palette_neon}}\nfn main() {{ let c = palette_neon(0u32)\n let _ = c.r }}\n"
    );
    let mut db = SlimeDb::new();
    let id = db.set_file("copied_color.slime", &source).file;
    let mut clean = SlimeDb::new();
    let cold = clean.set_file("copied_color.slime", &source);
    assert_eq!(db.diagnostics_json(id), clean.diagnostics_json(cold.file));
    compare_index(&db, &clean, id, &source);
    let symbols = db.document_symbols(id);
    assert!(
        symbols.iter().any(|s| s.name == "Rgba"),
        "user Rgba declaration disappeared: {symbols:?}"
    );
    assert!(
        db.file_index(id).unwrap().symbols.iter().any(|s| s.name == "Rgba"),
        "user Rgba is missing from the file index"
    );
    let rgba = source.find("pub struct Rgba").unwrap() as u32 + "pub struct ".len() as u32;
    assert!(db.hover(id, rgba).is_some(), "user Rgba hover missing");
    assert!(db.goto_definition(id, rgba).is_some(), "user Rgba definition missing");
    assert!(!db.references(id, rgba).is_empty(), "user Rgba references missing");
    let field = source.rfind("c.r").unwrap() as u32 + 2;
    assert!(db.hover(id, field).is_some(), "c.r field hover missing");
}

#[test]
fn moving_function_with_nested_block_fn_keeps_tail_navigation() {
    let before = "fn outer(i: u32) -> u32 { let mut v = i\n fn probe_a(x: u32) -> u32 { x + 1u32 }\n probe_a(v) }\nfn other() -> u32 { 4u32 }\n";
    let after = "fn other() -> u32 { 4u32 }\nfn outer(i: u32) -> u32 { let mut v = i\n fn probe_a(x: u32) -> u32 { x + 1u32 }\n probe_a(v) }\n";
    let mut warm = SlimeDb::new();
    let id = warm.set_file("nested_move.slime", before).file;
    let report = warm.set_file("nested_move.slime", after);
    let mut clean = SlimeDb::new();
    let cold = clean.set_file("nested_move.slime", after);
    assert_eq!(warm.diagnostics_json(id), clean.diagnostics_json(cold.file));
    compare_index(&warm, &clean, id, after);
    compare_queries(&warm, &clean, id, after);
    assert_eq!(
        warm.verified_mir(id).map(|m| &m.functions),
        clean.verified_mir(cold.file).map(|m| &m.functions)
    );
    let hovers = &warm.file_index(id).unwrap().hovers;
    assert!(
        hovers
            .iter()
            .any(|h| h.span.start == 108 && h.span.end == 118 && h.label == "expr"),
        "tail expr hover missing: {hovers:?}"
    );
    assert!(
        hovers
            .iter()
            .any(|h| h.span.start == 116 && h.span.end == 117 && h.label == "v"),
        "tail local hover missing: {hovers:?}"
    );
    let _ = report;
}

#[test]
fn moved_generated_callback_queries_match_fresh_and_keep_table_completion() {
    let prefix = "@copy pub struct Row { pub n: u32 }\n";
    let tail = "fn count() -> usize { let mut rows = table.<Row>.with_capacity(2u32)\n\
let _ = rows.insert(Row { n: 1u32 })\n\
rows.retain_mut(|mut row| row.n > 0u32)\n\
rows.len() }\n";
    let moves = [
        format!("{prefix}fn alpha() -> u32 {{ 7u32 }}\nfn beta() -> u32 {{ 3u32 }}\n{tail}"),
        format!("{prefix}fn beta() -> u32 {{ 3u32 }}\nfn alpha() -> u32 {{ 7u32 }}\n{tail}"),
        format!("fn alpha() -> u32 {{ 7u32 }}\n{tail}{prefix}fn beta() -> u32 {{ 3u32 }}\n"),
        format!("{tail}{prefix}fn alpha() -> u32 {{ 7u32 }}\nfn beta() -> u32 {{ 3u32 }}\n"),
        format!("{prefix}fn beta() -> u32 {{ 3u32 }}\nfn alpha() -> u32 {{ 7u32 }}\n{tail}"),
    ];
    let mut warm = SlimeDb::new();
    for (step, source) in moves.iter().enumerate() {
        let report = warm.set_file("callback_move.slime", source);
        let mut clean = SlimeDb::new();
        let cold = clean.set_file("callback_move.slime", source);
        assert_eq!(report.file, cold.file);
        assert_eq!(warm.diagnostics_json(report.file), clean.diagnostics_json(cold.file), "step {step}");
        compare_index(&warm, &clean, report.file, source);
        compare_queries(&warm, &clean, report.file, source);
        let warm_mir = warm.verified_mir(report.file).unwrap();
        let cold_mir = clean.verified_mir(cold.file).unwrap();
        assert_eq!(warm_mir.functions, cold_mir.functions, "step {step} MIR");
        let run = |module| Vm::new(module).call_by_name("count", vec![]).unwrap();
        assert_eq!(run(warm_mir), run(cold_mir));
        for needle in ["rows.retain_mut", "row.n > 0u32", "rows.insert"] {
            let off = source.rfind(needle).unwrap() as u32 + 1;
            assert_eq!(warm.goto_definition(report.file, off), clean.goto_definition(cold.file, off));
            assert_eq!(warm.hover(report.file, off), clean.hover(cold.file, off));
            assert_eq!(warm.references(report.file, off), clean.references(cold.file, off));
        }
        // Query table member completions on a dotted copy after the move.
        let dotted = source.replacen("rows.len()", "rows..len()", 1);
        let dot_off = dotted.find("rows..len()").unwrap() as u32 + "rows".len() as u32 + 1;
        let dotted_warm = warm.set_file("callback_dot.slime", &dotted).file;
        let dotted_clean = clean.set_file("callback_dot.slime", &dotted).file;
        let completions = warm.completions(dotted_warm, dot_off);
        assert_eq!(completions, clean.completions(dotted_clean, dot_off), "step {step}");
        assert!(completions.iter().any(|c| c.label == "retain_mut"), "{completions:?}");
    }
}

#[test]
fn warning_diagnostics_track_trivia_and_moves_like_clean_build() {
    let base = "struct Row { n: u32 }\nfn show(line: i32) { println(\"{line}\") }\nfn main() { show(1) }\n";
    let mut warm = SlimeDb::new();
    let id = warm.set_file("warnings.slime", base).file;
    let variants = [
        format!("// 🍃 first\n{base}"),
        format!("// plain\n// 🍃 first\n{base}"),
        base.replace("struct Row { n: u32 }\nfn show(line: i32) { println(\"{line}\") }\nfn main() { show(1) }\n",
            "fn show(line: i32) { println(\"{line}\") }\nstruct Row { n: u32 }\nfn main() { show(1) }\n"),
        format!("// trailing\n{}", base.replace("show(1)", "show(2)")),
    ];
    for (step, source) in variants.iter().enumerate() {
        let report = warm.set_file("warnings.slime", source);
        let mut clean = SlimeDb::new();
        let cold = clean.set_file("warnings.slime", source);
        assert_eq!(warm.diagnostics_json(id), clean.diagnostics_json(cold.file), "step {step}");
        assert_eq!(warm.diagnostics(id), clean.diagnostics(cold.file), "step {step} list");
        compare_index(&warm, &clean, id, source);
        assert_eq!(
            warm.verified_mir(id).map(|m| &m.functions),
            clean.verified_mir(cold.file).map(|m| &m.functions),
            "step {step} MIR"
        );
        let _ = report;
    }
}

#[test]
fn pure_test_trivia_shift_keeps_hover_lookup_in_sync() {
    let base = "test \"t\" {\n    assert missing_call() == 2\n}\n";
    let mut warm = SlimeDb::new();
    let id = warm.set_file("pure_test.slime", base).file;
    for step in 0..4 {
        let next = format!("// 🍃 {step}\n{}", warm.source(id).unwrap());
        let report = warm.set_file("pure_test.slime", &next);
        let mut clean = SlimeDb::new();
        let cold = clean.set_file("pure_test.slime", &next);
        assert_eq!(report.file, cold.file);
        assert_eq!(warm.diagnostics_json(id), clean.diagnostics_json(cold.file));
        compare_index(&warm, &clean, id, &next);
        compare_queries(&warm, &clean, id, &next);
    }
}

#[test]
fn mixed_edits_10k() {
    run_trial(10_000, 0x1234_5678_9abc_def0, 500);
}

#[test]
fn adjacent_callbacks_keep_their_own_local_bindings_after_swaps() {
    let header = "use std.color.{Rgba}\n@copy pub struct Row { pub n: u32 }\n";
    let first = BLOCKS[4];
    let second = first.replace("count()", "tally()").replace("0u32", "1u32");
    let between = "// 🍃 café\nfn tint(c: Rgba) -> f32 { c.r }\n";
    let mut warm = SlimeDb::new();
    for text in [
        format!("{header}{first}{between}{second}"),
        format!("{header}{second}{between}{first}"),
        format!("{header}{second}/// ç\n{first}{between}"),
        format!("{header}{first}{between}{second}"),
    ] {
        let id = warm.set_file(PATH, &text).file;
        let mut clean = SlimeDb::new();
        let cold = clean.set_file(PATH, &text).file;
        assert_eq!(warm.diagnostics(id), clean.diagnostics(cold));
        assert_eq!(compare_result(&clean, cold), Some(1), "{}", clean.diagnostics_human(cold));
        assert_eq!(compare_result(&warm, id), Some(1));
        compare_index(&warm, &clean, id, &text);
        compare_queries(&warm, &clean, id, &text);
    }
}

#[test]
fn mixed_imports_survive_prefix_edits_in_both_editions() {
    use slime_syntax::Edition;
    let body = "use std.http.{default_client_options}\n\
        pub fn main() {\n\
            let _opts = default_client_options()\n\
            let mut xs: Vec<i32> = Vec.new()\n\
            xs.reverse()\n\
        }\n";
    for edition in [Edition::V04, Edition::V05] {
        let mut warm = SlimeDb::new();
        for prefix in ["", "// relocated\n", "// 🍃\n", ""] {
            let src = format!("{prefix}{body}");
            let mut clean = SlimeDb::new();
            let id = warm.set_file_with_edition(PATH, &src, TargetKind::Native, edition).file;
            let fresh = clean.set_file_with_edition(PATH, &src, TargetKind::Native, edition).file;
            assert_eq!(warm.diagnostics(id), clean.diagnostics(fresh));
            compare_index(&warm, &clean, id, &src);
            compare_queries(&warm, &clean, id, &src);
        }
    }
}

#[test]
fn removed_field_invalidates_existing_method_and_nested_field_reads() {
    let original = include_str!("../../../std/utf8.slime");
    let renamed = original.replacen("has_pending: bool", "has_pen: bool", 1);
    assert_ne!(renamed, original);
    let mut warm = SlimeDb::new();
    for text in [original, &renamed, original] {
        let mut cold = SlimeDb::new();
        let id = warm.set_file("std/utf8.slime", text).file;
        let fresh = cold.set_file("std/utf8.slime", text).file;
        assert_eq!(cold.diagnostics(fresh).is_empty(), text == original);
        assert_eq!(warm.diagnostics_json(id), cold.diagnostics_json(fresh));
        compare_index(&warm, &cold, id, text);
    }
}

#[test]
fn a_removed_string_qualifier_is_not_a_valid_set_key() {
    let valid = "pub fn main() {\n    let mut seen: Set<String> = Set.new()\n    seen.insert(String.from(\"tag\"))\n}\n";
    let invalid = valid.replace("String.from", "\n.from");
    let mut warm = SlimeDb::new();
    for text in [valid, &invalid, valid] {
        let mut cold = SlimeDb::new();
        let id = warm.set_file(PATH, text).file;
        let fresh = cold.set_file(PATH, text).file;
        assert_eq!(warm.diagnostics_json(id), cold.diagnostics_json(fresh));
        assert_eq!(warm.diagnostics(id).is_empty(), text == valid);
        assert_eq!(warm.verified_mir(id).is_some(), text == valid);
    }
}

#[test]
fn moving_a_callback_out_of_an_error_and_back_preserves_navigation() {
    let header = "@copy pub struct Row { pub n: u32 }\n";
    let callback = BLOCKS[4];
    let mut db = SlimeDb::new();
    let prefix = "// 🍃\r\nfn before(row: u32) -> u32 { let rows = row\n rows }\r\n";
    let broken = callback.replace("row.n", "row.m");
    for (before, body, after, valid) in [
        (prefix, callback, "", true),
        ("", broken.as_str(), prefix, false),
        ("", callback, prefix, true),
        (prefix, broken.as_str(), "", false),
        (prefix, callback, "", true),
    ] {
        let text = format!("{header}{before}{body}{after}");
        let id = db.set_file(PATH, &text).file;
        let mut fresh = SlimeDb::new();
        let fresh_id = fresh.set_file(PATH, &text).file;
        assert_eq!(fresh.diagnostics(fresh_id).is_empty(), valid);
        assert_eq!(db.diagnostics(id), fresh.diagnostics(fresh_id));
        compare_queries(&db, &fresh, id, &text);
        compare_index(&db, &fresh, id, &text);
        if valid {
            assert_eq!(compare_result(&db, id), Some(1));
            assert_eq!(compare_result(&fresh, fresh_id), Some(1));
        }
    }
}

#[test]
fn moving_module_trust_rechecks_foreign_declarations() {
    let trusted = include_str!("../../../apps/slimegrep/native.slime");
    let body = trusted.strip_prefix("@!trusted\n").unwrap();
    let (header, funcs) = body.split_once("fn copy_name").unwrap();
    let (copy, funcs) = funcs.split_once("fn send").unwrap();
    let (send, fail) = funcs.split_once("fn fail").unwrap();
    let rotated = format!("{body}@!trusted\n");
    let middle = format!("{header}fn fail{fail}@!trusted\nfn send{send}fn copy_name{copy}");
    let removed = format!("{header}fn fail{fail}fn copy_name{copy}");
    let mut warm = SlimeDb::new();
    for text in [trusted, &rotated, &middle, &removed, trusted, body] {
        let mut clean = SlimeDb::new();
        let id = warm.set_file(PATH, text).file;
        let fresh = clean.set_file(PATH, text).file;
        let expected = clean.diagnostics_json(fresh);
        if text == removed {
            assert_eq!(expected.matches("E0221").count(), 18);
        } else if text == body {
            // Restoring send adds two calls to untrusted foreign functions.
            assert_eq!(expected.matches("E0221").count(), 20);
        }
        assert_eq!(warm.diagnostics_json(id), expected);
        compare_index(&warm, &clean, id, text);
    }
}

#[test]
fn switching_trust_in_equal_length_headers_rechecks_the_same_extern() {
    let mut db = SlimeDb::new();
    for header in ["@!trusted", "//trusted", "@!trusted", "//trusted"] {
        let text = format!("{header}\nextern \"c\" fn probe(n: u32) -> u32\n");
        let id = db.set_file(PATH, &text).file;
        let mut fresh = SlimeDb::new();
        let other = fresh.set_file(PATH, &text).file;
        let diagnostics = db.diagnostics_json(id);
        assert_eq!(diagnostics, fresh.diagnostics_json(other));
        assert_eq!(diagnostics.contains("E0221"), header.starts_with("//"));
        compare_index(&db, &fresh, id, &text);
    }
}

#[test]
fn removed_geometry_helper_preserves_the_context_of_none() {
    let source = include_str!("../../../packages/geom_3d/src/lib.slime");
    let prefixed = format!("// edit 75144\n{source}");
    let start = prefixed.find("@no_alloc\nfn slab_axis(").unwrap();
    let end = prefixed.find("@no_alloc\npub fn ray_aabb(").unwrap();
    let mut removed = prefixed.clone();
    removed.replace_range(start..end, "");
    let mut warm = SlimeDb::new();
    for text in [source, &prefixed, &removed, source] {
        let mut cold = SlimeDb::new();
        let id = warm.set_file(PATH, text).file;
        let fresh = cold.set_file(PATH, text).file;
        assert_eq!(warm.diagnostics_json(id), cold.diagnostics_json(fresh));
        let offset = text.rfind("None\n").unwrap() as u32;
        let hover = warm.hover(id, offset).unwrap();
        assert_eq!(hover, cold.hover(fresh, offset).unwrap());
        assert_eq!(hover.type_str, "Option<f32>");
        compare_index(&warm, &cold, id, text);
    }
}
