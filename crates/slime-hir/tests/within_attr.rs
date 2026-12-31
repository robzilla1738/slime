//! Regression tests for `@within(ulps)` argument validation and site restrictions.

use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn lower(src: &str) -> slime_hir::HirModule {
    let parsed = parse(FileId(0), src);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    lower_module(ModuleId(0), &parsed.module)
}

#[test]
fn accepts_valid_within_on_functions() {
    let hir = lower(
        r#"
@within(0)
fn exact_fn(x: f32) -> f32 { x }

@within(4)
@gpu(fragment)
pub fn frag(@location(0) x: f32) -> @location(0) vec4 { vec4(x, x, x, 1.0) }

@within(16u32)
fn helper(x: f32) -> f32 { x }
"#,
    );
    assert!(
        hir.diagnostics.as_slice().is_empty(),
        "unexpected diagnostics: {:?}",
        hir.diagnostics.as_slice()
    );
    let get = |name: &str| hir.fns.values().find(|f| f.name == name).map(|f| f.attrs.within_ulps);
    assert_eq!(get("exact_fn"), Some(Some(0)));
    assert_eq!(get("frag"), Some(Some(4)));
    assert_eq!(get("helper"), Some(Some(16)));
}

#[test]
fn rejects_invalid_within_arguments_with_e0201() {
    let parse_rejected = ["@within(+4)\nfn f(x: f32) -> f32 { x }\n"];
    for src in parse_rejected {
        let parsed = parse(FileId(0), src);
        assert!(parsed.diagnostics.has_errors(), "expected parse error for:\n{src}");
    }
    let cases = [
        "@within(-1)\nfn f(x: f32) -> f32 { x }\n",
        "@within(4, 2)\nfn f(x: f32) -> f32 { x }\n",
        "@within(4.0)\nfn f(x: f32) -> f32 { x }\n",
        "@within(4294967296)\nfn f(x: f32) -> f32 { x }\n",
        "@within(foo = 4)\nfn f(x: f32) -> f32 { x }\n",
        "@within(ulps <= 4)\nfn f(x: f32) -> f32 { x }\n",
        "@within(4i32)\nfn f(x: f32) -> f32 { x }\n",
        "@within(0x4)\nfn f(x: f32) -> f32 { x }\n",
        "@within(1_0)\nfn f(x: f32) -> f32 { x }\n",
        "@within(4)\n@within(4)\nfn f(x: f32) -> f32 { x }\n",
    ];
    for src in cases {
        let hir = lower(src);
        assert!(
            hir.diagnostics
                .as_slice()
                .iter()
                .any(|d| d.code.map(|c| c.0) == Some("E0201") && d.message.contains("`@within`")),
            "expected E0201 for:\n{src}\ngot: {:?}",
            hir.diagnostics.as_slice()
        );
    }
}

#[test]
fn rejects_within_on_non_function_sites_with_e0201() {
    let cases = [
        "@!within(4)\nfn f(x: f32) -> f32 { x }\n",
        "@within(4)\nstruct S { x: f32 }\n",
        "struct S { @within(4) x: f32 }\n",
        "@within(4)\nenum E { A }\n",
        "enum E { @within(4) A }\n",
        "@within(4)\ntest \"t\" { assert true }\n",
        "@gpu(fragment) @within(4)\npub fn f(@within(0) @location(0) x: f32) -> @location(0) f32 { x }\n",
        "@gpu(fragment) @within(4)\npub fn f(@location(0) x: f32) -> @within(0) @location(0) f32 { x }\n",
        "fn h(@within(4) x: f32) -> f32 { x }\n",
    ];
    for src in cases {
        let hir = lower(src);
        assert!(
            hir.diagnostics
                .as_slice()
                .iter()
                .any(|d| d.code.map(|c| c.0) == Some("E0201") && d.message.contains("`@within`")),
            "expected E0201 for non-fn site:\n{src}\ngot: {:?}",
            hir.diagnostics.as_slice()
        );
    }
}
