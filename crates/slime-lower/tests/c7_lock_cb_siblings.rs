//! The lock's two call sites need different capabilities in the same parent.
use slime_check::{check_module_with_options, Edition, PointerWidth};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_lower::{lower_to_mir_with_embed_root, verify_mir, BuildProfile};
use slime_mir::MirIntrinsic;
use slime_syntax::parse_with_edition;

#[test]
fn sibling_callbacks_inherit_only_their_own_callees_needs() {
    let src = r#"
fn timed() -> i64 { if Clock.delta_secs() > 0.0f32 { 1i64 } else { 0i64 } }
pub fn run() -> i64 uses { Clock } {
    let lk = Lock.new(10i64)
    let amount = 4i64
    let a = lk.with(|mut x| { x = x + timed(); x })
    let b = lk.with(|mut y| { y = y + amount; y })
    a + b
}
"#;
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    let checked = check_module_with_options(&hir, PointerWidth::W64, Edition::V05, None, false);
    assert!(
        !checked.diagnostics.has_errors(),
        "{:?}",
        checked.diagnostics
    );
    let mut mir = lower_to_mir_with_embed_root("siblings", &hir, &checked, BuildProfile::Dev, None)
        .expect("lower sibling callbacks");
    verify_mir(&mut mir).expect("verify sibling callbacks");
    let mut needs = Vec::new();
    for stub in &mir.functions {
        if let Some(MirIntrinsic::LockWith { callback, .. }) = &stub.intrinsic {
            let cb = &mir.functions[callback.index()];
            assert_eq!(stub.needs, cb.needs);
            needs.push(cb.needs.contains("Clock"));
        }
    }
    assert_eq!(needs, [true, false]);
}
