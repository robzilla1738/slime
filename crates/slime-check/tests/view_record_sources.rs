//! View parameters retain their field paths across shared reborrows.
use slime_check::{check_module_for_target, PointerWidth};
use slime_diagnostics::{Diagnostic, FileId};
use slime_hir::{lower_module_for_target, ModuleId};
use slime_syntax::{parse_with_edition, Edition};

fn check(src: &str) -> Vec<Diagnostic> {
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse errors:\n{src}\n{:?}",
        parsed.diagnostics.into_vec()
    );
    let hir = lower_module_for_target(ModuleId(0), &parsed.module, PointerWidth::W64);
    assert!(
        !hir.diagnostics.has_errors(),
        "unexpected hir errors:\n{src}\n{:?}",
        hir.diagnostics.into_vec()
    );
    check_module_for_target(&hir, PointerWidth::W64)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .collect()
}

fn codes(errs: &[Diagnostic]) -> Vec<&str> {
    errs.iter()
        .filter_map(|d| d.code.map(|c| c.as_str()))
        .collect()
}

fn reader(update: &str) -> Vec<Diagnostic> {
    check(&format!(
        r#"
view struct Reader {{ patch: [u8], at: usize }}
impl Reader {{
    fn next(mut self) -> u8 {{
        let d = self.patch
        let i = self.at
        {update}
        d[i]
    }}
}}"#
    ))
}

#[test]
fn sibling_cursor_can_advance() {
    let errors = reader("self.at += 1usize");
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn replacing_the_borrowed_field_stays_exclusive() {
    let errors = reader("self.patch = self.patch");
    assert!(codes(&errors).contains(&"E0404"), "{errors:?}");
}
