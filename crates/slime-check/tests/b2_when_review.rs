//! A dependency's target features govern its capability and real-time checks.

use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::{targets::TargetContext, Edition};

#[test]
fn nested_when_effects_follow_the_declaring_files_features() {
    let file = FileId(17);
    let parsed = slime_syntax::parse_with_edition(
        file,
        r#"
        fn read_tick() -> u64 uses { Clock } { Clock.sleep_until_ns(5u64) }
        fn sample() -> u64 {
            when feature("cached") {
                3u64
            } else {
                when feature("timed") { read_tick() } else { 4u64 }
            }
        }
        @real_time fn poll() -> u64 { sample() }
        fn log_tick() { println("tick") }
        pub fn report() {
            when feature("cached") {} else {
                when feature("timed") { log_tick() }
            }
        }
    "#,
        Edition::V05,
    );
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let mut hir = lower_module(ModuleId(1), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    let context = TargetContext::host_native()
        .with_declared_features(["cached".into(), "timed".into()].into(), Vec::new());
    for (enabled, active) in [
        (vec!["timed"], true),
        (vec!["cached", "timed"], false),
        (vec![], false),
    ] {
        // The importing package deliberately selects the opposite branch.
        let root = if active { vec![] } else { vec!["timed".into()] };
        hir.target_context = Some(context.clone().with_features(root));
        hir.file_target_contexts.insert(
            file,
            context
                .clone()
                .with_features(enabled.iter().copied().map(str::to_owned)),
        );
        let result = slime_check::check_module(&hir);
        for (function, cap) in [("sample", "Clock"), ("report", "Console")] {
            assert_eq!(
                result.inferred_caps[&hir.symbols[function]].contains(cap),
                active,
                "{function} with {enabled:?}"
            );
        }
        let errors: std::collections::BTreeSet<_> = result
            .diagnostics
            .as_slice()
            .iter()
            .filter(|d| d.is_error())
            .map(|d| d.code.as_ref().expect("error code").as_str())
            .collect();
        let expected = if active {
            ["E0315", "E_PARK_IN_REAL_TIME"].into()
        } else {
            Default::default()
        };
        assert_eq!(
            errors, expected,
            "features {enabled:?}, diagnostics {:?}",
            result.diagnostics
        );
    }
}
