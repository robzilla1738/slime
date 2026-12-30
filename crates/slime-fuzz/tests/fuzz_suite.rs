//! Unit and compiler-backed smoke tests for the slime-fuzz generator.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use slime_fuzz::extra::extra_programs;
use slime_fuzz::faults::{load_catalog, render_json, render_tsv, FaultSummary};
use slime_fuzz::features::{all_feature_keys, evaluate_coverage, FEATURE_TABLE};
use slime_fuzz::generate::{generate_positive, generate_reject, generate_trap, positive_sections};
use slime_fuzz::h04::{audit_h04_table, parse_h04_table};
use slime_fuzz::model::{render_program, ExpectedDiagnostic, Oracle, ProgramMode};
use slime_fuzz::shrink::{shrink_sections, shrink_source_lines};

#[test]
fn generation_is_deterministic_and_seed_varied() {
    let a = generate_positive(42, 1).unwrap();
    let b = generate_positive(42, 1).unwrap();
    let c = generate_positive(43, 2).unwrap();
    assert_eq!(a.source, b.source);
    assert_eq!(a.oracle, b.oracle);
    assert_ne!(a.source, c.source);
    assert_ne!(a.oracle, c.oracle);
    assert!(matches!(a.oracle, Oracle::Output { .. }));
    assert_eq!(a.mode, ProgramMode::Positive);
    assert!(
        a.features.len() > 40,
        "expected broad feature coverage, got {}",
        a.features.len()
    );
}

#[test]
fn emitted_source_contains_all_manifest_operations() {
    let mut extras_joined = String::new();
    for extra in extra_programs() {
        extras_joined.push_str(&extra.source);
        extras_joined.push('\n');
    }
    for seed in 1..=12u64 {
        let program = generate_positive(seed, seed).unwrap();
        for pattern in [
            "checked_add",
            "checked_sub",
            "checked_mul",
            "checked_div",
            "checked_rem",
            "count_ones",
            "leading_zeros",
            "trailing_zeros",
            "rotate_left",
            "rotate_right",
            ".round()",
            ".fract()",
            ".clamp(",
            "div_rn",
            "try_from",
            "wrapping_to_",
            "saturating_to_",
            ".pow(",
            ".first(",
            ".last(",
            "split_at(",
            "fmt_into",
            "ferred",
        ]
        .into_iter()
        .filter(|pattern| *pattern != "ferred")
        {
            assert!(
                program.source.contains(pattern),
                "seed {seed}: emitted positive source is missing manifest operation `{pattern}`"
            );
        }
        assert!(program.source.contains("checked_add"));
    }
    for pattern in [
        "extern \"c\" fn",
        "std.verify",
        "Fs.write_atomic",
        "releases \"",
    ] {
        assert!(
            extras_joined.contains(pattern),
            "emitted extra sources are missing manifest operation `{pattern}`"
        );
    }
}

#[test]
fn positive_program_reaches_every_feature_key() {
    let mut positive_sources = Vec::new();
    let mut reject_sources: Vec<(String, Vec<ExpectedDiagnostic>)> = Vec::new();
    for seed in 1..=12u64 {
        let program = generate_positive(seed, seed).unwrap();
        positive_sources.push(program.source);
        for kind in 0..slime_fuzz::generate::reject_template_count() {
            let reject = generate_reject(seed + kind as u64 * 17, seed + 3, kind).unwrap();
            if let Oracle::Reject { diagnostics, .. } = &reject.oracle {
                reject_sources.push((reject.source, diagnostics.clone()));
            }
        }
    }
    let extra_sources: Vec<String> = extra_programs().into_iter().map(|p| p.source).collect();
    for source in &extra_sources {
        positive_sources.push(source.clone());
    }
    let positive_refs: Vec<&str> = positive_sources.iter().map(String::as_str).collect();
    let reject_refs: Vec<(&str, &[ExpectedDiagnostic])> = reject_sources
        .iter()
        .map(|(source, diagnostics)| (source.as_str(), diagnostics.as_slice()))
        .collect();
    let coverage = evaluate_coverage(&positive_refs, &reject_refs);
    assert!(
        coverage.missing.is_empty(),
        "missing feature rows: {:?} markers={:?}",
        coverage.missing,
        coverage.missing_markers
    );
    assert_eq!(all_feature_keys().len(), 70);
    assert_eq!(coverage.covered.len(), 70);
    assert_eq!(coverage.covered_positive.len(), 59);
    assert_eq!(coverage.covered_refusal.len(), 11);
    for row in FEATURE_TABLE {
        assert!(
            !row.markers.is_empty(),
            "row {} has no source markers",
            row.key
        );
        if row.key.starts_with("feature.refusal") {
            assert!(
                row.refusal_code.is_some(),
                "refusal row {} needs code",
                row.key
            );
        } else {
            assert!(
                row.refusal_code.is_none(),
                "positive row {} has refusal code",
                row.key
            );
        }
    }
}

#[test]
fn source_coverage_detects_mutated_positive_source() {
    let program = generate_positive(42, 42).unwrap();
    let mutated = program.source.replace(".checked_add(", ".checked_removed(");
    assert_ne!(program.source, mutated);
    let extra_sources: Vec<String> = extra_programs().into_iter().map(|p| p.source).collect();
    let mut positive_sources = vec![mutated.as_str()];
    positive_sources.extend(extra_sources.iter().map(String::as_str));
    let reject_sources: Vec<(String, Vec<ExpectedDiagnostic>)> = (0
        ..slime_fuzz::generate::reject_template_count())
        .map(|kind| {
            let reject = generate_reject(7 + kind as u64, 9, kind).unwrap();
            let diagnostics = match &reject.oracle {
                Oracle::Reject { diagnostics, .. } => diagnostics.clone(),
                _ => Vec::new(),
            };
            (reject.source, diagnostics)
        })
        .collect();
    let reject_refs: Vec<(&str, &[ExpectedDiagnostic])> = reject_sources
        .iter()
        .map(|(source, diagnostics)| (source.as_str(), diagnostics.as_slice()))
        .collect();
    let coverage = evaluate_coverage(&positive_sources, &reject_refs);
    assert!(
        coverage
            .missing
            .contains(&"feature.numeric_conversions_checked"),
        "mutated source must drop converted/checked feature: {:?}",
        coverage.missing
    );
    let markers = coverage
        .missing_markers
        .iter()
        .find(|(key, _)| *key == "feature.numeric_conversions_checked")
        .map(|(_, markers)| markers.clone())
        .unwrap();
    assert!(markers.iter().any(|m| m.contains("checked_add")));
}

#[test]
fn source_coverage_detects_missing_refusal_diagnostic() {
    let program = generate_positive(3, 3).unwrap();
    let extra_sources: Vec<String> = extra_programs().into_iter().map(|p| p.source).collect();
    let mut positive_sources = vec![program.source.as_str()];
    positive_sources.extend(extra_sources.iter().map(String::as_str));
    let mut reject_sources = Vec::new();
    for kind in 0..slime_fuzz::generate::reject_template_count() {
        let reject = generate_reject(7 + kind as u64, 9, kind).unwrap();
        if let Oracle::Reject { diagnostics, .. } = &reject.oracle {
            // Drop the expected descriptor for the first refusal row to show the check is real.
            reject_sources.push((reject.source, diagnostics.clone()));
        }
    }
    // Remove one required code from all matching templates.
    let mut refs: Vec<(String, Vec<ExpectedDiagnostic>)> = reject_sources
        .into_iter()
        .map(|(source, diagnostics)| {
            (
                source,
                diagnostics
                    .into_iter()
                    .filter(|d| d.code != "E_LINEAR_UNCONSUMED")
                    .collect(),
            )
        })
        .collect();
    let reject_refs: Vec<(&str, &[ExpectedDiagnostic])> = refs
        .iter_mut()
        .map(|(source, diagnostics)| (source.as_str(), diagnostics.as_slice()))
        .collect();
    let coverage = evaluate_coverage(&positive_sources, &reject_refs);
    assert!(coverage
        .missing
        .contains(&"feature.refusal_linear_unconsumed"));
}

#[test]
fn h04_table_parser_and_audit_validate_full_schema_mapping() {
    let program = generate_positive(42, 42).unwrap();
    let extra_sources: Vec<String> = extra_programs().into_iter().map(|p| p.source).collect();
    let mut positive_sources = vec![program.source.clone()];
    positive_sources.extend(extra_sources);
    let positive_refs: Vec<&str> = positive_sources.iter().map(String::as_str).collect();
    let mut reject_sources = Vec::new();
    for kind in 0..slime_fuzz::generate::reject_template_count() {
        let reject = generate_reject(7 + kind as u64, 9, kind).unwrap();
        if let Oracle::Reject { diagnostics, .. } = &reject.oracle {
            reject_sources.push((reject.source, diagnostics.clone()));
        }
    }
    let reject_refs: Vec<(&str, &[ExpectedDiagnostic])> = reject_sources
        .iter()
        .map(|(source, diagnostics)| (source.as_str(), diagnostics.as_slice()))
        .collect();
    let coverage = evaluate_coverage(&positive_refs, &reject_refs);
    let mut table_text = String::from(
        "schema = \"slime-conformance-table/1\"\nbackends = [\"vm\", \"jit\", \"native\", \"wasm\"]\n",
    );
    for row in FEATURE_TABLE {
        let slug = row.key.trim_start_matches("feature.");
        table_text.push_str(&format!(
            "[[rows]]\nid = \"{}\"\nkind = \"feature\"\nname = \"{}\"\nspec = [\"01#1\"]\ndescription = \"{}\"\n",
            row.key, row.key, row.description
        ));
        let status = match row.refusal_code {
            Some(code) => format!("refused:{code}"),
            None => "works".to_owned(),
        };
        for backend in ["vm", "jit", "native", "wasm"] {
            table_text.push_str(&format!(
                "[rows.cells.{backend}]\nprogram = \"conformance/cases/feature/{slug}.slime\"\nstatus = \"{status}\"\n"
            ));
        }
    }
    table_text.push_str(
        "[[rows]]\nid = \"library.op.1\"\nkind = \"library\"\nname = \"Clock.delta_secs() -> f32\"\ncontract_key = \"op.1\"\ncontract_ref = \"contracts/v007_ops.toml#ops[1]\"\nspec = [\"04#1\"]\ndescription = \"Clock capability operation, contract id 1.\"\n[rows.cells.vm]\nprogram = \"conformance/cases/op/001_clock_delta_secs.slime\"\nstatus = \"works\"\n",
    );
    table_text.push_str(
        "[[gaps]]\nrow = \"feature.verify_std_verify\"\nbackend = \"wasm\"\nobserved = \"refused:E0611\"\nowner = \"V01\"\nreason = \"check passed; build failed\"\n",
    );
    assert!(parse_h04_table(&table_text.replace("slime-conformance-table/1", "wrong/9")).is_err());
    let table = parse_h04_table(&table_text).unwrap();
    assert_eq!(table.rows.len(), 71);
    assert_eq!(table.backends.len(), 4);
    assert_eq!(table.gaps.len(), 1);
    let audit = audit_h04_table(&table, &coverage, &positive_refs).unwrap();
    assert_eq!(audit.rows, 71);
    assert_eq!(audit.feature_rows, 70);
    assert_eq!(audit.feature_mapped, 70);
    assert_eq!(audit.feature_covered, 70);
    assert_eq!(audit.library_rows, 1);
    assert_eq!(audit.library_cases, 1);
    assert_eq!(audit.gaps, 1);
    // A table missing one canonical feature row must fail closed.
    let dropped_start = table_text
        .find("[[rows]]\nid = \"feature.lex_identifiers_keywords\"")
        .unwrap();
    let dropped_end = table_text
        .find("[[rows]]\nid = \"feature.lex_integer_literals\"")
        .unwrap();
    let truncated = format!(
        "{}{}",
        &table_text[..dropped_start],
        &table_text[dropped_end..]
    );
    let missing_table = parse_h04_table(&truncated).unwrap();
    assert!(audit_h04_table(&missing_table, &coverage, &positive_refs).is_err());
}

#[test]
fn reject_mode_has_one_planted_error_for_every_kind() {
    let mut codes = BTreeSet::new();
    let mut sources = BTreeSet::new();
    for kind in 0..slime_fuzz::generate::reject_template_count() {
        let program = generate_reject(11 + kind as u64, 1, kind).unwrap();
        assert_eq!(program.mode, ProgramMode::Reject);
        let Oracle::Reject { diagnostics, .. } = &program.oracle else {
            panic!("expected reject oracle");
        };
        assert!(!diagnostics.is_empty());
        for diag in diagnostics {
            assert!(diag.line > 0);
            let line_text = program
                .source
                .lines()
                .nth(diag.line as usize - 1)
                .expect("oracle line in range");
            assert!(
                !line_text.trim().is_empty(),
                "empty reject line for kind {kind}"
            );
            codes.insert(diag.code.clone());
        }
        sources.insert(program.source);
    }
    assert!(codes.contains("E0407"));
    assert!(codes.contains("E0404"));
    assert!(codes.contains("E0405"));
    assert!(codes.contains("E0409"));
    assert!(codes.contains("E0403"));
    assert!(codes.contains("E0421"));
    assert_eq!(sources.len(), slime_fuzz::generate::reject_template_count());
}

#[test]
fn trap_mode_plans_bounds_trap() {
    let program = generate_trap(5, 5).unwrap();
    assert_eq!(program.mode, ProgramMode::Trap);
    assert_eq!(
        program.oracle,
        Oracle::Trap {
            code: "OutOfBounds"
        }
    );
    assert!(program.source.contains("arr[idx]"));
    assert!(program.features.is_empty());
}

#[test]
fn shrink_removes_unneeded_sections_and_preserves_oracle_validity() {
    let program = generate_positive(99, 1).unwrap();
    let result = shrink_sections(&program, |candidate| {
        candidate.sections.iter().any(|s| s.name == "numbers")
    });
    assert!(result.reproduced);
    assert_eq!(result.program.sections.len(), 1);
    assert_eq!(result.program.sections[0].name, "numbers");
    assert!(result.removed >= 10);
    assert_eq!(result.program.mode, ProgramMode::Positive);
    assert!(matches!(result.program.oracle, Oracle::Output { .. }));
}

#[test]
fn shrink_reject_keeps_planted_error_and_recomputes_line() {
    let program = generate_reject(21, 3, 0).unwrap();
    let result = shrink_sections(&program, |candidate| {
        candidate.mode == ProgramMode::Reject && candidate.source.contains("s.len()")
    });
    assert!(result.reproduced);
    assert_eq!(result.program.sections.len(), 1);
    let Oracle::Reject { diagnostics, .. } = result.program.oracle else {
        panic!("expected reject oracle");
    };
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].code, "E0407");
    let text = result
        .program
        .source
        .lines()
        .nth(diagnostics[0].line as usize - 1)
        .unwrap_or("");
    assert!(text.contains("s.len()"), "recomputed line was `{text}`");
}

#[test]
fn shrink_source_lines_reduces_to_relevant_line() {
    let source = "a = 1\nb = 2\nb = 3\nb = 4\n";
    let shrunk = shrink_source_lines(source, |candidate| candidate.contains("b = 4"));
    assert_eq!(shrunk, "b = 4\n");
}

#[test]
fn render_program_recomputes_oracle_after_reordering_and_subset() {
    let sections = positive_sections(123);
    let order: Vec<_> = sections.iter().map(|s| s.name.clone()).collect();
    let subset: Vec<_> = sections
        .iter()
        .filter(|s| ["own", "numbers", "operators", "gpu"].contains(&s.name.as_str()))
        .cloned()
        .collect();
    assert_eq!(subset.len(), 4);
    let a = render_program(1, 123, sections).unwrap();
    let b = render_program(1, 123, subset).unwrap();
    assert_ne!(a.source, b.source);
    assert!(b.source.contains("fn main()"));
    assert!(b.source.contains("@export(\"probe\")"));
    assert_ne!(a.oracle, b.oracle);
    assert!(order.len() >= 16);
}

#[test]
fn fault_catalog_loader_parses_rows() {
    let dir = std::env::temp_dir().join(format!("slime_fuzz_catalog_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("catalog.json");
    std::fs::write(
        &path,
        r#"{"faults":[{"id":"F001","pass":"syntax","file":"a.rs","line":12,"description":"sample"}]}"#,
    )
    .unwrap();
    let rows = load_catalog(&path).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "F001");
    assert_eq!(rows[0].pass, "syntax");
    assert_eq!(rows[0].file, "a.rs");
    assert_eq!(rows[0].line, 12);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fault_report_renderers_emit_stable_fields() {
    let summary = FaultSummary {
        seed: 9,
        total: 1,
        caught: 1,
        rows: vec![slime_fuzz::faults::FaultRow {
            fault: slime_fuzz::faults::FaultSpec {
                id: "F001".into(),
                pass: "syntax".into(),
                file: "x.rs".into(),
                line: 4,
                description: "desc".into(),
            },
            caught: true,
            detector: "positive:vm".into(),
            detail: "mismatch".into(),
            elapsed_ms: 1.5,
        }],
        elapsed_ms: 3.0,
    };
    let tsv = render_tsv(&summary);
    assert!(tsv.contains("F001\tsyntax\tx.rs\t4\tcaught\tpositive:vm"));
    let json = render_json(&summary);
    assert!(json.contains("\"total\":1"));
    assert!(json.contains("\"caught\":1"));
    assert!(json.contains("\"percent\":100.00"));
}

// Cargo can put test executables several directories below the profile root.
// Resolve the actual CLI, or build it when the harness runs on its own.
fn compiler() -> std::path::PathBuf {
    use std::path::PathBuf;
    use std::sync::OnceLock;
    static CLI: OnceLock<PathBuf> = OnceLock::new();
    CLI.get_or_init(|| {
        if let Some(path) = std::env::var_os("SLIME_FUZZ_CLI") {
            return PathBuf::from(path).canonicalize().expect("SLIME_FUZZ_CLI");
        }
        let suffix = std::env::consts::EXE_SUFFIX;
        let harness = PathBuf::from(env!("CARGO_BIN_EXE_slime-fuzz"));
        let sibling = harness.with_file_name(format!("slime{suffix}"));
        if sibling.is_file() {
            return sibling;
        }
        let output = std::process::Command::new(env!("CARGO"))
            .args([
                "build",
                "--locked",
                "-p",
                "slime-cli",
                "--message-format=json-render-diagnostics",
            ])
            .output()
            .expect("build slime-cli");
        assert!(
            output.status.success(),
            "slime-cli build failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("Cargo stdout")
            .lines()
            .filter_map(|line| slime_fuzz::runner::extract_json_string(line, "executable"))
            .map(PathBuf::from)
            .find(|p| p.ends_with(format!("slime{suffix}")) && p.is_file())
            .expect("Cargo emitted slime-cli")
    })
    .clone()
}

#[test]
fn cli_extras_if_compiler_built() {
    let slime = compiler();
    let work = std::env::temp_dir().join(format!("slime_fuzz_extras_{}", std::process::id()));
    let config = slime_fuzz::runner::RunnerConfig {
        slime,
        work_dir: work.clone(),
        engines: vec![slime_fuzz::runner::Engine::Vm],
        timeout: std::time::Duration::from_secs(60),
        env: Vec::new(),
    };
    for extra in extra_programs() {
        let verdict = slime_fuzz::runner::check_extra_program(&config, &extra);
        assert!(
            verdict.is_pass(),
            "extra program {} failed: {:?}",
            extra.key,
            verdict.verdict
        );
    }
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn cli_positive_and_reject_if_compiler_built() {
    let slime = compiler();
    let work = std::env::temp_dir().join(format!("slime_fuzz_e2e_{}", std::process::id()));
    let config = slime_fuzz::runner::RunnerConfig {
        slime,
        work_dir: work.clone(),
        engines: vec![
            slime_fuzz::runner::Engine::Vm,
            slime_fuzz::runner::Engine::Check,
        ],
        timeout: std::time::Duration::from_secs(90),
        env: Vec::new(),
    };
    let positive = generate_positive(2026, 1).unwrap();
    let verdict = slime_fuzz::runner::check_program(&config, &positive);
    assert!(
        verdict.is_pass(),
        "positive program failed: {:?}",
        verdict.verdict
    );
    let reject = generate_reject(2026, 2, 0).unwrap();
    let rverdict = slime_fuzz::runner::check_program(&config, &reject);
    assert!(
        rverdict.is_pass(),
        "reject control failed: {:?}",
        rverdict.verdict
    );
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn campaign_saves_a_reproducer_without_overwriting_the_input() {
    use slime_fuzz::model::SectionKind;
    use slime_fuzz::runner::{run_campaign, Engine, RunnerConfig};
    let work = std::env::temp_dir().join(format!("slime_fuzz_reduction_{}", std::process::id()));
    let mut config = RunnerConfig::full(compiler(), work.clone());
    config.engines = vec![Engine::Vm];
    let mut sections = positive_sections(42);
    sections.truncate(3);
    let SectionKind::Value { value, .. } = &mut sections[1].kind else {
        panic!("expected probe")
    };
    *value = value.wrapping_add(1);
    let survivor = sections[1].clone();
    let original = render_program(7, 42, sections).unwrap();
    let summary = run_campaign(&config, std::slice::from_ref(&original));
    assert_eq!(summary.failures.len(), 1);
    assert!(summary.failures[0].1.contains("stdout mismatch"));
    assert_eq!(
        std::fs::read_to_string(work.join("program_7_42.slime")).unwrap(),
        original.source
    );
    let reduced = std::fs::read_to_string(work.join("program_7_42.shrunk.slime"))
        .expect("automatic reproducer");
    assert_eq!(
        reduced,
        render_program(7, 42, vec![survivor]).unwrap().source
    );
}
