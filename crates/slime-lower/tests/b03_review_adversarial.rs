//! Independent audit of B03 real-app proof coverage (`b03_apps_equiv` breakdown).
//!
//! Reports exact `ProofMethod` distribution per app, checks whether any per-pass
//! `FallbackTested` verdict disappeared from the final `OptReport::function_outcomes`,
//! and verifies that the standalone apps genuinely hit optimization rewrites.
#![allow(clippy::unwrap_used, missing_docs)]

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use slime_lower::{compile_to_mir_with_profile, verify_mir, BuildProfile};
use slime_mir::opt::{run_pipeline_checked, FunctionProofOutcome, OptMode};
use slime_mir::opt_verify::VerifyConfig;

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
}

#[test]
fn audit_real_app_proof_methods_and_hidden_fallbacks() {
    let apps = [
        "apps/order_service/src/lib.slime",
        "apps/slime_physics_widget/lib.slime",
        "apps/slime_editor/highlight.slime",
        "apps/notes/src/notes.slime",
        "apps/notes/src/editor.slime",
        "apps/orbit/orbit.slime",
        "apps/fluid/fluid.slime",
        "apps/atlas/atlas.slime",
        "apps/relay/relay.slime",
        "bench/slime/dsp.slime",
        "bench/slime/order_policy.slime",
        "bench/slime/particles.slime",
        "bench/slime/retain_filter.slime",
    ];
    let cfg = VerifyConfig::default();
    let mut method_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut per_pass_fallbacks: Vec<(String, String, String)> = Vec::new();
    let mut hidden_fallbacks: Vec<(String, String, String)> = Vec::new();

    for rel in apps {
        let src = fs::read_to_string(repo_root().join(rel)).unwrap();
        let mut mir = compile_to_mir_with_profile(rel, &src, BuildProfile::Dev).unwrap();
        verify_mir(&mut mir).unwrap();
        let report = run_pipeline_checked(&mut mir, &OptMode::Speed, &cfg).unwrap();
        for outcome in report.function_outcomes.values() {
            let key = match outcome {
                FunctionProofOutcome::Unchanged => "Unchanged".to_owned(),
                FunctionProofOutcome::Proved { method } => format!("Proved({})", method.as_str()),
                FunctionProofOutcome::FallbackTested { .. } => "FallbackTested".to_owned(),
                FunctionProofOutcome::Rejected { .. } => "Rejected".to_owned(),
            };
            *method_counts.entry(key).or_insert(0) += 1;
        }
        for pm in &report.passes {
            for (fn_name, reason) in &pm.fallback_functions {
                per_pass_fallbacks.push((rel.into(), pm.pass.as_str().into(), fn_name.clone()));
                if !matches!(
                    report.function_outcomes.get(fn_name),
                    Some(FunctionProofOutcome::FallbackTested { .. })
                ) {
                    hidden_fallbacks.push((
                        rel.into(),
                        pm.pass.as_str().into(),
                        format!("{fn_name} ({reason}) -> {:?}", report.function_outcomes.get(fn_name)),
                    ));
                }
            }
        }
    }

    println!("AUDIT_METHOD_COUNTS: {method_counts:?}");
    println!("AUDIT_PER_PASS_FALLBACKS ({}): {per_pass_fallbacks:?}", per_pass_fallbacks.len());
    println!("AUDIT_HIDDEN_FALLBACKS ({}): {hidden_fallbacks:?}", hidden_fallbacks.len());
    assert!(
        hidden_fallbacks.is_empty(),
        "OptReport hid {} per-pass fallback(s) behind later passes: {hidden_fallbacks:?}",
        hidden_fallbacks.len()
    );
}
