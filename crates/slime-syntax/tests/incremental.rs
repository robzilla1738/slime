//! Incremental parsing must preserve the entire syntax tree, including spans.

use slime_diagnostics::FileId;
use slime_syntax::{parse, reparse_module};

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
