//! Wave 2E V03 end-to-end `@lanes` wiring tests (syntax -> HIR -> check -> lower -> MIR).

use slime_diagnostics::FileId;
use slime_syntax::Edition;

fn compile_mir(src: &str) -> Result<slime_mir::Module, String> {
    let parsed = slime_syntax::parse_with_edition(FileId(0), src, Edition::V05);
    if parsed.diagnostics.has_errors() {
        return Err(format!("parse: {:?}", parsed.diagnostics));
    }
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    if hir.diagnostics.has_errors() {
        return Err(format!("hir: {:?}", hir.diagnostics));
    }
    let check = slime_check::check_module(&hir);
    if check.diagnostics.has_errors() {
        return Err(format!("check: {:?}", check.diagnostics));
    }
    slime_lower::lower_to_mir("v03_lanes", &hir, &check).map_err(|d| format!("lower: {d:?}"))
}

#[test]
fn lanes_metadata_lowers_and_validates_on_pure_scalar_fn() {
    let src = r#"
@lanes(width = 128, lanes = 4)
pub fn shade(depth: f32, light: f32) -> f32 {
    if depth > 1.0f32 { 0.0f32 } else { light * (1.0f32 - depth) }
}

@lanes
pub fn add_i32(a: i32, b: i32) -> i32 {
    a + b
}
"#;
    let mir = compile_mir(src).expect("valid @lanes functions must lower cleanly");
    let shade = mir.func_by_name("shade").expect("shade fn").id;
    let meta = slime_mir::lanes_metadata_for(&mir, shade).expect("shade lanes metadata");
    assert_eq!(meta.width_bits, Some(128));
    assert_eq!(meta.lanes, Some(4));
    assert_eq!(meta.elem_bits, vec![32]);
    slime_mir::validate_lanes_metadata(&mir.functions[shade.index()], meta)
        .expect("shade metadata must validate");

    let add = mir.func_by_name("add_i32").expect("add_i32 fn").id;
    let add_meta = slime_mir::lanes_metadata_for(&mir, add).expect("add_i32 lanes metadata");
    assert_eq!(add_meta.width_bits, None);
    assert_eq!(add_meta.lanes, None);
    assert_eq!(add_meta.elem_bits, vec![32]);
}

#[test]
fn lanes_rejects_invalid_attrs_effects_and_non_scalar_targets() {
    let cases = [
        (
            "bad width",
            "@lanes(width = 999)\npub fn k(x: f32) -> f32 { x }\n",
            "E0216",
        ),
        (
            "mismatched width/lanes",
            "@lanes(width = 128, lanes = 8)\npub fn k(x: f32) -> f32 { x }\n",
            "E0216",
        ),
        (
            "duplicate lanes",
            "@lanes\n@lanes(width = 128)\npub fn k(x: f32) -> f32 { x }\n",
            "E0216",
        ),
        (
            "uses clause",
            "@lanes\npub fn k(x: f32) -> f32 uses { Console } { x }\n",
            "E0216",
        ),
        (
            "host effect call",
            "fn log_val(x: f32) { println(\"{x}\") }\n@lanes\npub fn k(x: f32) -> f32 { log_val(x); x }\n",
            "E0216",
        ),
        (
            "non-scalar param via alias",
            "@copy\nstruct Pair { a: f32, b: f32 }\ntype P = Pair\n@lanes\npub fn k(p: P) -> f32 { p.a }\n",
            "E0216",
        ),
        (
            "non-fn item",
            "@lanes\nstruct S { x: f32 }\n",
            "E0216",
        ),
    ];
    for (label, src, code) in cases {
        let err = compile_mir(src).expect_err(&format!("{label} must be rejected"));
        assert!(err.contains(code), "{label}: expected {code}, got: {err}");
    }
}
