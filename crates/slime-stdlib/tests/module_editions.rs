//! Every embedded standard-library module compiles under the edition it carries,
//! independent of any importing client edition.

use slime_check::check_module;
use slime_diagnostics::{render_diagnostics_human, RenderConfig, SourceMap};
use slime_hir::{lower_std_module, ModuleId};
use slime_stdlib::ALL_MODULES;
use slime_syntax::{parse_with_edition, Edition};

#[test]
fn every_std_module_compiles_under_its_own_edition() {
    for (index, module) in ALL_MODULES.iter().enumerate() {
        let mut sources = SourceMap::new();
        let file = sources.add_file(module.path, module.source());
        let parsed = parse_with_edition(file, module.source(), module.edition);
        assert!(
            parsed.diagnostics.is_empty(),
            "{} failed to parse under its own edition {}:\n{}",
            module.path,
            module.edition,
            render_diagnostics_human(parsed.diagnostics.as_slice(), &sources, RenderConfig::default())
        );
        assert_eq!(parsed.module.edition, module.edition);
        let hir = lower_std_module(ModuleId(index as u32), module.name, &parsed.module);
        assert_eq!(hir.edition, module.edition);
        let checked = check_module(&hir);
        let mut diagnostics = hir.diagnostics.into_vec();
        diagnostics.extend(checked.diagnostics.into_vec());
        let errors: Vec<_> = diagnostics
            .into_iter()
            .filter(|diagnostic| diagnostic.is_error())
            .collect();
        assert!(
            errors.is_empty(),
            "{} failed to check under its own edition {}:\n{}",
            module.path,
            module.edition,
            render_diagnostics_human(&errors, &sources, RenderConfig::default())
        );
    }
}

#[test]
fn http_and_serde_declare_their_required_editions() {
    let http = slime_stdlib::get_module("http").expect("http module");
    let serde = slime_stdlib::get_module("serde").expect("serde module");
    assert_eq!(http.edition, Edition::V05);
    assert_eq!(serde.edition, Edition::V04);
}
