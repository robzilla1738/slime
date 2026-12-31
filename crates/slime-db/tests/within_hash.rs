//! `@within(ulps)` edits invalidate incremental function fingerprints even when bodies match.

use slime_db::compute_def_fingerprints;
use slime_diagnostics::SourceMap;
use slime_hir::{lower_module, DefHash, ModuleId};
use slime_syntax::parse;

fn fn_sig_hash(attr: &str) -> DefHash {
    let src = format!("{attr}\n@gpu(fragment) fn shade(@location(0) x: f32) -> @location(0) f32 {{ sin(x) }}");
    let file = SourceMap::new().add_file("shade.slime", &src);
    let parsed = parse(file, &src);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    compute_def_fingerprints(&hir).defs["fn:shade"].sig_hash
}

#[test]
fn within_attribute_changes_function_fingerprint() {
    let none = fn_sig_hash("");
    let zero = fn_sig_hash("@within(0)");
    let four = fn_sig_hash("@within(4)");
    let eight = fn_sig_hash("@within(8)");
    assert_ne!(none, zero);
    assert_ne!(none, four);
    assert_ne!(zero, four);
    assert_ne!(four, eight);
}
