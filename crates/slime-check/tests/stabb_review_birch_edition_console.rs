//! Blind review tests for PR #600 (Stabilization Batch B):
//! verifies Edition::V05 still enforces `E0315` for `print`/`println`/`dbg`
//! (directly and through private helpers), while Edition::V04 keeps implicit Console.

use slime_check::check_module_with_edition;
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::{parse_with_edition, Edition};

fn check_codes(src: &str, parse_ed: Edition, check_ed: Edition) -> Vec<String> {
    let parsed = parse_with_edition(FileId(0), src, parse_ed);
    assert!(
        !parsed.diagnostics.has_errors(),
        "parse failed unexpectedly for {src}: {:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    let checked = check_module_with_edition(&hir, check_ed);
    checked
        .diagnostics
        .as_slice()
        .iter()
        .filter_map(|d| d.code.as_ref().map(|c| c.0.to_string()))
        .collect()
}

#[test]
fn v05_enforces_e0315_for_print_println_dbg_and_private_helpers() {
    for call in ["print(\"a\")", "println(\"a\")", "dbg(1)"] {
        let src = format!("pub fn f() {{\n    {call}\n}}\n");
        let codes = check_codes(&src, Edition::V05, Edition::V05);
        assert!(
            codes.iter().any(|c| c == "E0315"),
            "expected E0315 in V05 for `{call}`, got {codes:?}"
        );

        let src_ok = format!("pub fn f() uses {{ Console }} {{\n    {call}\n}}\n");
        let codes_ok = check_codes(&src_ok, Edition::V05, Edition::V05);
        assert!(
            !codes_ok.iter().any(|c| c == "E0315"),
            "unexpected E0315 in V05 with uses {{ Console }} for `{call}`, got {codes_ok:?}"
        );

        let src_helper = format!(
            "fn helper() {{\n    {call}\n}}\npub fn outer() {{\n    helper()\n}}\n"
        );
        let codes_h = check_codes(&src_helper, Edition::V05, Edition::V05);
        assert!(
            codes_h.iter().any(|c| c == "E0315"),
            "expected transitive E0315 in V05 via private helper for `{call}`, got {codes_h:?}"
        );
    }
}

#[test]
fn v04_keeps_implicit_console_for_print_println_dbg_and_private_helpers() {
    for call in ["print(\"a\")", "println(\"a\")", "dbg(1)"] {
        let src = format!(
            "fn helper() {{\n    {call}\n}}\npub fn outer() {{\n    helper()\n}}\n"
        );
        let codes = check_codes(&src, Edition::V04, Edition::V04);
        assert!(
            !codes.iter().any(|c| c == "E0315"),
            "unexpected E0315 in V04 for `{call}`, got {codes:?}"
        );
    }
}

#[test]
fn mixed_edition_source_editions_map_enforces_console_for_v05_caller_calling_v04_helper() {
    // Parse a V04 helper file and check in a module with `source_editions[FileId(0)] = V04`
    // while `check_ed = V05`.
    let src = "fn helper() {\n    println(\"from_v04\")\n}\npub fn outer() {\n    helper()\n}\n";
    let parsed = parse_with_edition(FileId(0), src, Edition::V04);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let mut hir = lower_module(ModuleId(0), &parsed.module);
    hir.edition = Edition::V05;
    hir.source_editions.insert(FileId(0), Edition::V04);
    let checked = check_module_with_edition(&hir, Edition::V05);
    let codes: Vec<String> = checked
        .diagnostics
        .as_slice()
        .iter()
        .filter_map(|d| d.code.as_ref().map(|c| c.0.to_string()))
        .collect();
    assert!(
        codes.iter().any(|c| c == "E0315"),
        "expected V05 checker to report E0315 when calling V04 println helper, got {codes:?}"
    );
}
