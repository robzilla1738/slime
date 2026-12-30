//! G11 proof-first test verifying `@realtime` parses as an alias of `@real_time`
//! and conflicts with `@may_park` / `@worker_blocking`.

use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

#[test]
fn realtime_attr_sets_real_time_and_no_alloc() {
    let parsed = parse(
        FileId(0),
        "@realtime\npub fn audio_cb(x: f32) -> f32 { x * 0.5 }\n",
    );
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    let warnings_or_errs: Vec<_> = hir.diagnostics.as_slice().iter().collect();
    assert!(
        warnings_or_errs.is_empty(),
        "unexpected diagnostics for @realtime: {warnings_or_errs:?}"
    );
    let f = hir.fns.values().find(|f| f.name == "audio_cb").expect("audio_cb");
    assert!(f.attrs.is_real_time, "@realtime must set attrs.is_real_time");
    assert!(f.attrs.is_no_alloc, "@realtime must imply attrs.is_no_alloc");
}

#[test]
fn realtime_attr_conflicts_with_may_park_and_worker_blocking() {
    for other in ["@may_park", "@worker_blocking"] {
        let src = format!("@realtime\n{other}\npub fn bad() {{}}\n");
        let parsed = parse(FileId(0), &src);
        let hir = lower_module(ModuleId(0), &parsed.module);
        assert!(
            hir.diagnostics.has_errors(),
            "@realtime combined with {other} must fail"
        );
    }
}
