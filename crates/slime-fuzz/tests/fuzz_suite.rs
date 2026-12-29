//! Unit and compiler-backed smoke tests for the slime-fuzz generator.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use slime_fuzz::faults::{load_catalog, render_json, render_tsv, FaultSummary};
use slime_fuzz::generate::{generate_positive, generate_reject, generate_trap, positive_sections};
use slime_fuzz::model::{all_feature_keys, missing_features, render_program, Oracle, ProgramMode};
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
fn positive_program_reaches_every_feature_key() {
    let program = generate_positive(7, 7).unwrap();
    let mut covered: Vec<&'static str> = program.features.clone();
    for kind in 0..8usize {
        let reject = generate_reject(7, 7, kind).unwrap();
        covered.extend(reject.features);
    }
    covered.extend(generate_trap(7, 7).unwrap().features);
    let missing = missing_features(&covered);
    assert!(missing.is_empty(), "missing feature rows: {missing:?}");
    assert_eq!(all_feature_keys().len(), 76);
}

#[test]
fn reject_mode_has_one_planted_error_for_every_kind() {
    let mut codes = BTreeSet::new();
    let mut sources = BTreeSet::new();
    for kind in 0..8usize {
        let program = generate_reject(11 + kind as u64, 1, kind).unwrap();
        assert_eq!(program.mode, ProgramMode::Reject);
        let Oracle::Reject { code, line } = &program.oracle else {
            panic!("expected reject oracle");
        };
        assert!(*line > 0);
        let line_text = program
            .source
            .lines()
            .nth(*line as usize - 1)
            .expect("oracle line in range");
        assert!(
            !line_text.trim().is_empty(),
            "empty reject line for kind {kind}"
        );
        codes.insert(*code);
        sources.insert(program.source);
    }
    assert!(codes.contains("E0407"));
    assert!(codes.contains("E0404"));
    assert!(codes.contains("E0405"));
    assert!(codes.contains("E0409"));
    assert!(codes.contains("E0403"));
    assert!(codes.contains("E0421"));
    assert_eq!(sources.len(), 8);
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
    assert!(program.features.contains(&"trap.planned_bounds"));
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
    let Oracle::Reject { code, line } = result.program.oracle else {
        panic!("expected reject oracle");
    };
    assert_eq!(code, "E0407");
    let text = result
        .program
        .source
        .lines()
        .nth(line as usize - 1)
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

#[test]
fn cli_positive_and_reject_if_compiler_built() {
    let exe = std::env::current_exe().unwrap();
    let target_debug = exe.parent().unwrap().parent().unwrap();
    let slime = target_debug.join("slime");
    if !slime.is_file() {
        eprintln!(
            "slime binary not present at {}; skipping compiler-backed smoke",
            slime.display()
        );
        return;
    }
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
