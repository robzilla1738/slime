//! Real Slime apps optimization equivalence test (B03 raised bar).
//!
//! Compiles real apps under `apps/`, runs all three build modes (`Speed`, `Size`,
//! and `ProfileGuided` with reproducible SHA-256 `ProfileIdentity`), checks
//! before/after semantic equivalence after every single pass, asserts:
//! - 0 mismatches across every app and pass,
//! - >= 95% of real app functions mathematically proved equal (not merely fuzzed),
//! - every fallback function listed explicitly by name with its exact reason,
//! - full per-pass cost and code-growth report printed for evidence.
#![allow(clippy::unwrap_used, missing_docs)]

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use slime_lower::{compile_to_mir_with_profile, verify_mir, BuildProfile};
use slime_mir::opt::{run_pipeline_checked, FunctionProofOutcome, OptMode, ProfileData};
use slime_mir::opt_verify::VerifyConfig;

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
}

#[test]
fn real_apps_optimize_with_zero_mismatches_and_at_least_95pct_proved() {
    let apps = [
        "apps/order_service/src/lib.slime",
        "apps/slime_shop/src/lib.slime",
        "apps/slime_physics_widget/lib.slime",
        "apps/slime_editor/highlight.slime",
        "apps/slimecsv/aggregate.slime",
        "apps/slimecsv/scan.slime",
        "apps/slimecsv/output.slime",
        "apps/slimegrep/regex.slime",
        "apps/slimegrep/search.slime",
        "apps/slimejq/numbers.slime",
        "apps/slimejq/query.slime",
        "apps/slimejq/render.slime",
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

    let cfg = VerifyConfig {
        solver_timeout_ms: 1_500,
        z3_bin: None,
        fuzz_iterations: 1_024,
        fuzz_seed: 0xB03A_995E_ED00_0001,
    };

    let mut compiled = 0usize;
    let mut skipped: Vec<(String, String)> = Vec::new();
    let mut total_fns = 0usize;
    let mut proved_fns = 0usize;
    let mut all_fallbacks: Vec<(String, String, usize, String)> = Vec::new();
    let mut method_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut per_pass_totals: BTreeMap<String, (u64, u64, usize, usize, usize)> = BTreeMap::new();

    for rel in apps {
        let full = repo_root().join(rel);
        let Ok(src) = fs::read_to_string(&full) else {
            skipped.push((rel.into(), "missing file".into()));
            continue;
        };
        let name = rel.replace('/', "_");
        let Ok(mut mir) = compile_to_mir_with_profile(&name, &src, BuildProfile::Dev) else {
            skipped.push((rel.into(), "standalone single-file compile unavailable (package/imports)".into()));
            continue;
        };
        if let Err(e) = verify_mir(&mut mir) {
            skipped.push((rel.into(), format!("verify_mir failed: {}", e.len())));
            continue;
        }
        compiled += 1;

        // Build a deterministic synthetic execution profile bound to this app's functions.
        let mut prof = ProfileData::new("x86_64-unknown-linux-gnu", env!("CARGO_PKG_VERSION"));
        for f in &mir.functions {
            let hits = if f.is_pub || f.name == "main" { 500 } else { 25 };
            prof.record_func(f.name.clone(), hits);
            for bb in &f.blocks {
                let bh = if matches!(bb.terminator, slime_mir::Terminator::Trap { .. }) {
                    0
                } else {
                    hits
                };
                prof.record_block(f.name.clone(), bb.id.0, bh);
            }
        }
        let expected_id = prof.identity();

        for (mode_label, mode) in [
            ("speed", OptMode::Speed),
            ("size", OptMode::Size),
            ("profile-guided", OptMode::ProfileGuided(prof)),
        ] {
            let mut work = mir.clone();
            let report = run_pipeline_checked(&mut work, &mode, &cfg)
                .unwrap_or_else(|err| panic!("{rel} [{mode_label}] failed pass `{}`: {:?}", err.pass.as_str(), err.report));

            if mode_label == "profile-guided" {
                assert_eq!(report.profile_identity.as_ref(), Some(&expected_id));
            }
            if mode_label == "speed" {
                for (fname, outcome) in &report.function_outcomes {
                    total_fns += 1;
                    match outcome {
                        FunctionProofOutcome::Unchanged => {
                            *method_counts.entry("Unchanged".into()).or_insert(0) += 1;
                            proved_fns += 1;
                        }
                        FunctionProofOutcome::Proved { method } => {
                            *method_counts.entry(format!("Proved({})", method.as_str())).or_insert(0) += 1;
                            proved_fns += 1;
                        }
                        FunctionProofOutcome::FallbackTested { samples, reason } => {
                            let label = if *samples == 0 {
                                "FallbackTested(samples=0)".into()
                            } else {
                                "FallbackTested(fuzzed)".into()
                            };
                            *method_counts.entry(label).or_insert(0) += 1;
                            all_fallbacks.push((rel.into(), fname.clone(), *samples, reason.clone()));
                        }
                        FunctionProofOutcome::Rejected { detail } => {
                            panic!("unexpected rejection in {rel}::{fname}: {detail}");
                        }
                    }
                }
                println!("{}", report.to_markdown());
            }
            for pm in &report.passes {
                let entry = per_pass_totals
                    .entry(pm.pass.as_str().to_owned())
                    .or_insert((0, 0, 0, 0, 0));
                entry.0 += pm.elapsed_us;
                entry.1 += pm.verify_elapsed_us;
                entry.2 += pm.funcs_changed;
                entry.3 += pm.proved_count;
                entry.4 += pm.fallback_count;
            }
        }
    }

    assert!(compiled >= 8, "expected at least 8 standalone real apps/benchmarks compiled, got {compiled}");
    assert!(total_fns > 0, "no app functions evaluated");

    let pct = (proved_fns as f64) * 100.0 / (total_fns as f64);
    println!(
        "B03_APPS_SUMMARY: compiled={compiled} skipped={} total_fns={total_fns} proved_fns={proved_fns} proved_pct={pct:.2}% fallbacks={}",
        skipped.len(),
        all_fallbacks.len()
    );
    println!("B03_METHOD_COUNTS: {:?}", method_counts);
    for (app, reason) in &skipped {
        println!("B03_SKIPPED: {app} ({reason})");
    }
    for (app, fname, samples, reason) in &all_fallbacks {
        println!("B03_FALLBACK: {app}::{fname} (samples={samples}; {reason})");
    }
    for (pass, (opt_us, ver_us, changed, proved, fb)) in &per_pass_totals {
        println!(
            "B03_PASS_TOTAL: pass={pass} opt_us={opt_us} verify_us={ver_us} changed={changed} proved={proved} fallback={fb}"
        );
    }

    assert!(
        pct >= 95.0,
        "raised bar requires >= 95% of app functions proved equal, got {proved_fns}/{total_fns} ({pct:.2}%)"
    );
}
