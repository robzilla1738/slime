//! Review local recovery at lexer boundaries used in ordinary editor updates.
use slime_diagnostics::FileId;
use slime_syntax::{parse_with_edition, reparse_module_recovering, Edition};

const FILE: FileId = FileId(16);

#[test]
fn line_comment_ends_at_every_lexer_line_ending() {
    for newline in ["\n", "\r\n", "\r"] {
        let before=format!("fn g() -> i32 {{ 4 }}\nfn f() -> i32 {{ // note{newline}g()\n}}\ntest \"tail\" {{ assert f() == 4 }}\n");
        let after = before.replace("g()\n", "g(\n");
        let parsed = parse_with_edition(FILE, &before, Edition::V04);
        assert!(parsed.diagnostics.is_empty());
        let mut module = parsed.module.clone();
        let outcome = reparse_module_recovering(&mut module, &before, &after);
        if let Some((_, diagnostics)) = outcome {
            let cold = parse_with_edition(FILE, &after, Edition::V04);
            panic!(
                "unclosed call after {newline:?} spliced {} items vs {} cold, same diagnostics={}",
                module.items.len(),
                cold.module.items.len(),
                diagnostics == cold.diagnostics.into_vec()
            );
        }
        assert_eq!(module, parsed.module);
    }
}

#[test]
fn balanced_deep_edit_stays_local_in_a_large_file() {
    let mut before = String::new();
    for id in 0..2000 {
        before.push_str(&format!("fn at{id}() -> i32 {{ {id} }}\n"));
    }
    let parsed = parse_with_edition(FILE, &before, Edition::V04);
    assert!(parsed.diagnostics.is_empty());
    let mut module = parsed.module;
    for k in 0..16 {
        let next = 7 + k;
        let left = "(".repeat(next);
        let right = ")".repeat(next);
        let prior = module.items[998].span;
        let start = module.items[999].span.start as usize;
        let end = module.items[999].span.end as usize;
        let mut after = before.clone();
        after.replace_range(
            start..end,
            &format!("fn at999() -> i32 {{ /* ( /* ] */ }} */ {left}42{right} }}"),
        );
        let (edit, diagnostics) =
            reparse_module_recovering(&mut module, &before, &after).expect("balanced local edit");
        assert_eq!(edit.old_items, 999..1000);
        assert_eq!(edit.new_item_count, 1);
        assert_eq!(module.items[998].span, prior);
        assert!(diagnostics.is_empty());
        before = after;
    }
    let cold = parse_with_edition(FILE, &before, Edition::V04);
    assert_eq!(module, cold.module);
}

#[test]
fn v05_interpolation_literal_does_not_introduce_an_open_index() {
    let before = r#"fn text() -> str { "hi {"abc"}" }
fn tail() -> str { "ok" }
"#;
    let after = before.replace("abc", "[");
    let mut prior = parse_with_edition(FILE, before, Edition::V05);
    let cold = parse_with_edition(FILE, &after, Edition::V05);
    assert!(
        prior.diagnostics.is_empty() && cold.diagnostics.is_empty(),
        "{:?} {:?}",
        prior.diagnostics,
        cold.diagnostics
    );
    let (edit, diagnostics) = reparse_module_recovering(&mut prior.module, before, &after)
        .expect("literal edit should stay local");
    assert_eq!(edit.old_items, 0..1);
    assert!(diagnostics.is_empty());
    assert_eq!(prior.module, cold.module);
}
