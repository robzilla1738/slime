//! R03: typed storage and transfer tracking for borrowed text.
//! Every unsafe stored-view case has a valid twin that must still check.

use slime_check::check_module;
use slime_diagnostics::SourceMap;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

const DECLS: &str = r#"
struct R { name: String }
view struct Holder { text: str }
view struct Pair { first: str, second: str }
fn consume(take value: String) {}
"#;

fn check_errors(src: &str) -> Vec<(Option<&'static str>, String)> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("borrowed.slime", src);
    let parsed = parse(file, src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse errors:\n{src}\n{:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        !hir.diagnostics.has_errors(),
        "unexpected HIR errors:\n{src}\n{:?}",
        hir.diagnostics
    );
    check_module(&hir)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| (d.code.map(|c| c.as_str()), d.message))
        .collect()
}

fn assert_rejected(label: &str, src: &str) {
    let errs = check_errors(src);
    assert!(
        !errs.is_empty(),
        "R03 unsafe case `{label}` was accepted:\n{src}"
    );
    assert!(
        errs.iter().any(|(code, message)| {
            matches!(*code, Some("E0404" | "E0421" | "E_ALIAS_CONFLICT"))
                || (label == "escaping_closure_view"
                    && matches!(*code, Some("E0409"))
                    && message.contains("cannot escape"))
        }),
        "R03 unsafe case `{label}` failed without a conflict diagnostic: {errs:?}\n{src}"
    );
}

fn assert_clean(label: &str, src: &str) {
    let errs = check_errors(src);
    assert!(
        errs.is_empty(),
        "R03 valid twin `{label}` was rejected: {errs:?}\n{src}"
    );
}


mod part1;
mod part2;
mod part3;
mod part4;
