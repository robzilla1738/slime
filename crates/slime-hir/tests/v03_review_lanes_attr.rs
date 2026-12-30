//! Blind adversarial review test verifying `@lanes` lowers through `slime-hir`
//! with zero `E0209` warnings on the proposed `shade` syntax and rejects invalid options.

use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

#[test]
fn review_lanes_attr_proposed_shade_syntax_and_invalid_option() {
    let src = r#"
@lanes
fn shade(depth: f32, light: f32) -> f32 {
    if depth > 1.0f32 { 0.0f32 } else { light * (1.0f32 - depth) }
}
"#;
    let parsed = parse(FileId(0), src);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        hir.diagnostics.as_slice().is_empty(),
        "unexpected diagnostics for @lanes shade: {:?}",
        hir.diagnostics.as_slice()
    );
    let f = hir.fns.values().find(|f| f.name == "shade").expect("shade");
    assert!(f.attrs.is_lanes, "@lanes must set attrs.is_lanes");

    let bad = parse(FileId(1), "@lanes(width = 192)\nfn k(x: f32) -> f32 { x }\n");
    let bad_hir = lower_module(ModuleId(1), &bad.module);
    assert!(
        bad_hir.diagnostics.has_errors(),
        "expected E0216 error for @lanes(width = 192)"
    );
}
