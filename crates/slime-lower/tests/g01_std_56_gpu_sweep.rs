//! Exhaustive GPU compatibility sweep across ALL 56 `std/*.slime` modules.
//!
//! For every module in `std/*.slime`:
//! 1. Attempts standalone `compile_source` + `lower_to_mir`.
//! 2. Runs `check_gpu_roots_for_target` (`GpuTargetProfile::portable_emulated_64()`)
//!    on every concrete user/library function in `mir.functions`.
//! 3. For every function that passes `check_gpu_roots_for_target`, attempts
//!    `lower_mir_fn_to_gpu` and `compile_gpu_module` (WGSL/SPIR-V/MSL/HLSL).
//! 4. Prints a full per-module table classifying GPU-eligible functions vs CPU-only
//!    refusal reasons (`missing_feature=...`), and asserts invariants (all 56 modules
//!    swept, zero silent skips, no unexpected build failures).

use std::collections::BTreeMap;
use std::path::PathBuf;

use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_hir::{std_module_edition, PointerWidth};
use slime_lower::{compile_std_source_for_target_with_edition, lower_mir_fn_to_gpu, lower_to_mir};
use slime_mir::passes::gpu::{check_gpu_roots_for_target, GpuTargetProfile};
use slime_mir::GpuStage;

fn std_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../std")
}

#[derive(Default)]
struct ModuleReport {
    stem: String,
    frontend_err: Option<String>,
    total_fns: usize,
    check_ok: usize,
    build_ok: usize,
    lower_errs: Vec<(String, String)>,
    naga_errs: Vec<(String, String)>,
    cpu_only_reasons: BTreeMap<String, usize>,
    check_ok_samples: Vec<String>,
}

#[test]
fn sweep_all_56_std_modules_gpu_compatibility() {
    let dir = std_dir();
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("read std/")
        .filter_map(|e| e.ok().map(|d| d.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("slime"))
        .collect();
    files.sort();
    assert!(files.len() >= 56, "expected at least 56 std/*.slime modules, got {}", files.len());

    let profile = GpuTargetProfile::portable_emulated_64();
    let mut reports = Vec::with_capacity(files.len());
    let mut total_fns = 0usize;
    let mut total_check_ok = 0usize;
    let mut total_build_ok = 0usize;
    let mut total_frontend_errs = 0usize;
    let mut total_lower_errs = 0usize;
    let mut total_naga_errs = 0usize;

    for path in &files {
        let stem = path.file_stem().expect("file stem").to_string_lossy().into_owned();
        eprintln!("... scanning std/{stem}.slime");
        let src = std::fs::read_to_string(path).expect("read std file");
        let mut rep = ModuleReport {
            stem: stem.clone(),
            ..Default::default()
        };

        let edition = std_module_edition(&stem).unwrap_or(slime_hir::Edition::V05);
        let (hir, check) = match compile_std_source_for_target_with_edition(
            &stem,
            &src,
            PointerWidth::W64,
            edition,
        ) {
            Ok(pair) => pair,
            Err(diags) => {
                total_frontend_errs += 1;
                rep.frontend_err = Some(
                    diags
                        .iter()
                        .take(2)
                        .map(|d| {
                            let code = d.code.as_ref().map_or("ERR", |c| c.as_str());
                            format!("{code}: {}", d.message)
                        })
                        .collect::<Vec<_>>()
                        .join(" | "),
                );
                reports.push(rep);
                continue;
            }
        };

        let mir = match lower_to_mir(&stem, &hir, &check) {
            Ok(m) => m,
            Err(diags) => {
                total_frontend_errs += 1;
                rep.frontend_err = Some(
                    diags
                        .iter()
                        .take(2)
                        .map(|d| {
                            let code = d.code.as_ref().map_or("ERR", |c| c.as_str());
                            format!("MIR:{code}: {}", d.message)
                        })
                        .collect::<Vec<_>>()
                        .join(" | "),
                );
                reports.push(rep);
                continue;
            }
        };

        for f in &mir.functions {
            if f.extern_c.is_some()
                || f.intrinsic.is_some()
                || f.name.starts_with("__")
                || slime_mir::release::is_test_or_dev_fn(f)
            {
                continue;
            }
            rep.total_fns += 1;
            total_fns += 1;
            match check_gpu_roots_for_target(&mir, &[(f.id, GpuStage::Compute)], profile) {
                Err(diags) => {
                    let mut seen = std::collections::BTreeSet::new();
                    for d in &diags {
                        let key = d
                            .notes
                            .iter()
                            .find_map(|n| n.strip_prefix("missing_feature=").map(ToOwned::to_owned))
                            .unwrap_or_else(|| d.code.to_owned());
                        seen.insert(key);
                    }
                    for k in seen {
                        *rep.cpu_only_reasons.entry(k).or_insert(0) += 1;
                    }
                }
                Ok(_) => {
                    rep.check_ok += 1;
                    total_check_ok += 1;
                    if rep.check_ok_samples.len() < 4 {
                        rep.check_ok_samples.push(f.name.clone());
                    }
                    let label = format!("std_{stem}_{}", f.name);
                    match lower_mir_fn_to_gpu(&label, &mir, f.id, Some(&src), profile, 64) {
                        Err(errs) => {
                            total_lower_errs += 1;
                            let summary = errs
                                .iter()
                                .take(1)
                                .map(|e| {
                                    format!(
                                        "{}({}): {}",
                                        e.code,
                                        e.missing_feature.as_deref().unwrap_or("-"),
                                        e.message
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join("; ");
                            rep.lower_errs.push((f.name.clone(), summary));
                        }
                        Ok(kernel) => match compile_gpu_module(
                            &kernel.gpu_module,
                            &BackendLimits::default(),
                            &CompileOptions::default(),
                        ) {
                            Ok(_) => {
                                rep.build_ok += 1;
                                total_build_ok += 1;
                            }
                            Err(err) => {
                                total_naga_errs += 1;
                                rep.naga_errs.push((f.name.clone(), err.to_string()));
                            }
                        },
                    }
                }
            }
        }
        reports.push(rep);
    }

    eprintln!("=== STD 56-MODULE GPU SWEEP ({}) ===", profile.name);
    for r in &reports {
        if let Some(fe) = &r.frontend_err {
            eprintln!("STD {:<14} FRONTEND_ERR: {fe}", r.stem);
        } else {
            eprintln!(
                "STD {:<14} total={:>3} check_ok={:>3} build_ok={:>3} lower_err={:>2} naga_err={:>2} cpu_only={:?} ok_samples={:?}",
                r.stem,
                r.total_fns,
                r.check_ok,
                r.build_ok,
                r.lower_errs.len(),
                r.naga_errs.len(),
                r.cpu_only_reasons,
                r.check_ok_samples,
            );
            for (name, msg) in r.lower_errs.iter().take(3) {
                eprintln!("   LOWER_ERR {}.{name}: {msg}", r.stem);
            }
            for (name, msg) in &r.naga_errs {
                eprintln!("   NAGA_ERR  {}.{name}: {msg}", r.stem);
            }
        }
    }
    eprintln!(
        "=== SUMMARY: files={} frontend_err={} total_fns={} check_ok={} build_ok={} lower_err={} naga_err={} ===",
        files.len(),
        total_frontend_errs,
        total_fns,
        total_check_ok,
        total_build_ok,
        total_lower_errs,
        total_naga_errs,
    );

    assert_eq!(
        total_lower_errs, 0,
        "no function that passes check_gpu_roots_for_target may fail lower_mir_fn_to_gpu"
    );
    let non_hlsl_naga_errs: Vec<String> = reports
        .iter()
        .flat_map(|r| {
            r.naga_errs
                .iter()
                .filter(|(_, msg)| !msg.starts_with("[BackendEmit] hlsl: write_value_type Struct "))
                .map(move |(name, msg)| format!("{}.{name}: {msg}", r.stem))
        })
        .collect();
    assert!(
        non_hlsl_naga_errs.is_empty(),
        "unexpected non-Naga24-HLSL build failures ({}): {non_hlsl_naga_errs:#?}",
        non_hlsl_naga_errs.len()
    );
}
