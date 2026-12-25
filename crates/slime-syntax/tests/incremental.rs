//! Incremental parsing must preserve the entire syntax tree, including spans.

use slime_diagnostics::FileId;
use slime_syntax::{parse, reparse_module, reparse_module_recovering};

const FILE: FileId = FileId(17);

fn compare(previous: &str, next: &str) -> bool {
    let parsed = parse(FILE, previous);
    assert!(parsed.diagnostics.is_empty());
    let mut current = parsed.module.clone();
    let reused = reparse_module(&mut current, previous, next);
    if reused {
        let clean = parse(FILE, next);
        assert!(clean.diagnostics.is_empty(), "{next:?}");
        assert_eq!(current, clean.module, "{next:?}");
    } else {
        assert_eq!(current, parsed.module, "fallback must be atomic");
    }
    reused
}

#[test]
fn preserves_shifted_spans_and_docs_in_real_modules() {
    for example in [
        include_str!("../../../examples/02_particle_arena.slime"),
        include_str!("../../../examples/04_landing_flight.slime"),
    ] {
        let first = parse(FILE, example).module.items[0].span.start as usize;
        let (header, rest) = example.split_at(first);
        let before = format!("{header}fn before() {{}}\n{rest}");
        let after = format!("{header}fn before() {{ let icon = \"🌱\" }}\n{rest}");
        assert!(compare(&before, &after));
        assert!(compare(&after, &before));
    }
}

#[test]
fn lexical_boundary_damage_falls_back_to_full_diagnostics() {
    let source = "fn a() {}\nfn b() { 1 }\nfn c() { 2 }";
    for replacement in ["/*", "//", "r#\"", "\"", "{", "1 +", "😊"] {
        let edited = source.replace("1", replacement);
        assert!(!compare(source, &edited), "{edited:?}");
    }
    for replacement in [
        "/* } */ 1",
        "\"}\"",
        "r#\"}\"#",
        "{ 1 }",
        "1 } fn other() { 2",
    ] {
        assert!(compare(source, &source.replace("1", replacement)));
    }
}

#[test]
fn checks_all_character_boundaries_around_braces_comments_and_strings() {
    let source = "//! header\r\nfn a() { \"}\" }\n/* gap */\n/// docs\nfn b() { 20 }\nfn c() { 3 }";
    let mut changed = 0;
    for (at, ch) in source.char_indices() {
        for replacement in ["", "{", "}", "/*", "//", "\n", "🪴", "\""] {
            let mut text = source.to_string();
            text.replace_range(at..at + ch.len_utf8(), replacement);
            changed += usize::from(compare(source, &text));
        }
    }
    assert!(changed > 50);
}

#[test]
fn top_level_recovery_fence_and_incremental_recovering_match_full_parse() {
    let mut lines = String::new();
    for i in 0..200 {
        lines.push_str(&format!("fn f_{i}(x: i32) -> i32 {{ x + {i} }}\n"));
    }
    let clean = parse(FILE, &lines);
    assert!(clean.diagnostics.is_empty());

    // 1. Balanced item-local syntax error splices incrementally with identical AST & diagnostics.
    let broken = lines.replace("fn f_100(x: i32) -> i32 { x + 100 }", "fn f_100(x: i32) -> i32 { let y = }");
    let mut inc = clean.module.clone();
    let (edit, diags) = reparse_module_recovering(&mut inc, &lines, &broken)
        .expect("balanced syntax error must reparse incrementally");
    assert_eq!(edit.old_items, 100..101);
    assert!(!diags.is_empty());
    let full = parse(FILE, &broken);
    assert_eq!(inc, full.module);
    assert_eq!(diags, full.diagnostics.into_vec());

    // 2. Unbalanced brace / unclosed comment / string falls back atomically.
    for bad in [
        lines.replace("x + 100 }", "x + 100"),
        lines.replace("x + 100", "/* unterminated"),
        lines.replace("x + 100", "\"unterminated"),
    ] {
        let mut copy = clean.module.clone();
        assert!(reparse_module_recovering(&mut copy, &lines, &bad).is_none());
        assert_eq!(copy, clean.module);
    }

    // 3. Nested braces inside a malformed top-level item do not derail the fence before the next item.
    let fence_src = "bad_start { a { b } c } fn after_fn() -> i32 { 1 }\n\
struct AfterStruct { v: i32 }\n\
enum AfterEnum { A, B }\n\
capability AfterCap { fn op(); }\n\
trait AfterTrait { fn m(self); }\n\
type AfterType = i32\n\
const AFTER_CONST: i32 = 7\n\
test \"after\" { assert true }\n\
@copy struct AfterAttr { x: i32 }\n";
    let fp = parse(FILE, fence_src);
    assert!(fp.diagnostics.has_errors());
    assert!(fp.module.items.iter().any(|i| matches!(&i.kind, slime_syntax::ast::ItemKind::Fn(f) if f.name.name == "after_fn")));
    assert!(fp.module.items.iter().any(|i| matches!(&i.kind, slime_syntax::ast::ItemKind::Struct(s) if s.name.name == "AfterStruct")));
    assert!(fp.module.items.iter().any(|i| matches!(&i.kind, slime_syntax::ast::ItemKind::Enum(e) if e.name.name == "AfterEnum")));
    assert!(fp.module.items.iter().any(|i| matches!(&i.kind, slime_syntax::ast::ItemKind::Capability(c) if c.name.name == "AfterCap")));
    assert!(fp.module.items.iter().any(|i| matches!(&i.kind, slime_syntax::ast::ItemKind::Trait(t) if t.name.name == "AfterTrait")));
    assert!(fp.module.items.iter().any(|i| matches!(&i.kind, slime_syntax::ast::ItemKind::TypeAlias(t) if t.name.name == "AfterType")));
    assert!(fp.module.items.iter().any(|i| matches!(&i.kind, slime_syntax::ast::ItemKind::Const(c) if c.name.name == "AFTER_CONST")));
    assert!(fp.module.items.iter().any(|i| matches!(&i.kind, slime_syntax::ast::ItemKind::Test(_))));
    assert!(fp.module.items.iter().any(|i| matches!(&i.kind, slime_syntax::ast::ItemKind::Struct(s) if s.name.name == "AfterAttr")));
}
