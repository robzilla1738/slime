//! Binding edits change the public shader contract even when the body is unchanged.
use slime_db::compute_def_fingerprints;
use slime_diagnostics::SourceMap;
use slime_hir::{lower_module, DefHash, ModuleId};
use slime_syntax::parse;

#[test]
fn shader_signature_tracks_type_group_and_binding() {
    let signature = |param: &str| -> DefHash {
        let src = format!("@gpu(fragment) fn shade({param}) {{}}");
        let file = SourceMap::new().add_file("shade.slime", &src);
        let parsed = parse(file, &src);
        assert!(parsed.diagnostics.is_empty());
        let hir = lower_module(ModuleId(0), &parsed.module);
        assert!(hir.diagnostics.is_empty());
        compute_def_fingerprints(&hir).defs["fn:shade"].sig_hash
    };
    let base = signature("@binding(0, 1) s: sampler");
    assert_eq!(base, signature("@binding(0,1) s:sampler"));
    for edit in [
        "@binding(1, 1) s: sampler",
        "@binding(0, 2) s: sampler",
        "@binding(0, 1) s: comparison_sampler",
    ] {
        assert_ne!(base, signature(edit));
    }
}
