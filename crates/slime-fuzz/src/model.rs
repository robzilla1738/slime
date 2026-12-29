//! Program model, oracle expectations and the feature inventory aligned with H04.

/// One independently generated top-level program section.
///
/// Sections are the unit the shrinker removes or keeps. Every positive section
/// owns its definitions and exposes one zero-argument oracle probe function.
#[derive(Clone, Debug)]
pub struct Section {
    /// Stable lower-case identifier used in oracle output lines.
    pub name: String,
    /// H04 feature keys exercised by this section.
    pub features: Vec<&'static str>,
    /// Self-contained top-level Slime items (no trailing main or probe wrapper).
    pub items: String,
    /// How this section affects the program oracle.
    pub kind: SectionKind,
}

/// How one section contributes to the whole-program oracle.
#[derive(Clone, Debug)]
pub enum SectionKind {
    /// A positive feature probe returning an exact integer value.
    Value {
        /// Name of the zero-argument function in `items` returning `i64`.
        function: String,
        /// Expected return value computed independently by the Rust oracle.
        value: i64,
    },
    /// A section containing planted refusal diagnostics.
    Reject {
        /// Exact expected diagnostics and their lines within `items`.
        expected: Vec<RejectExpectation>,
        /// Whether the `slime run` path must also refuse the program.
        check_run: bool,
    },
    /// A section whose called function intentionally traps with a known trap code.
    Trap {
        /// Name of the zero-argument function invoked by main.
        function: String,
        /// Standardized trap name expected from every runtime backend (`BOUNDS`, `DIV_ZERO`, ...).
        code: &'static str,
    },
}

/// One expected diagnostic inside a reject section.
#[derive(Clone, Debug)]
pub struct RejectExpectation {
    /// Diagnostic code expected from `slime check`.
    pub code: &'static str,
    /// 1-based line within section items where the offending expression sits.
    pub line_in_items: u32,
    /// Substring on the offending line, used to verify line mapping after shrinking.
    pub marker: &'static str,
}

/// One expected diagnostic in the rendered source.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ExpectedDiagnostic {
    /// Expected diagnostic code.
    pub code: String,
    /// 1-based absolute line in the rendered source.
    pub line: u32,
}

/// Top-level program shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramMode {
    /// Positive typed program with exact stdout and exported probe value.
    Positive,
    /// Invalid program whose sole planted ownership error must be refused.
    Reject,
    /// Valid program whose planned runtime trap must match on every backend.
    Trap,
}

/// Expected result for a generated program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Oracle {
    /// Positive program: exact line-oriented stdout and exported probe result.
    Output {
        /// Exact stdout expected, including final newline.
        stdout: String,
        /// Expected return value of the exported `probe` function.
        probe: i64,
    },
    /// Rejected program: `slime check` must fail with exactly these diagnostics.
    Reject {
        /// Expected error diagnostics (sorted canonical comparison by runner).
        diagnostics: Vec<ExpectedDiagnostic>,
        /// Whether the run path must also refuse the program.
        check_run: bool,
    },
    /// Trapping program: every runtime backend must report this trap.
    Trap {
        /// Expected trap code name.
        code: &'static str,
    },
}

/// Random constant used to fold probe values into one exported checksum.
const FOLD_SEED: i64 = 0x2545_f491_4f6c_dd1d_u64 as i64;
/// Multiplicative constant in the independent checksum fold.
const FOLD_MUL: i64 = 0x5851_f42d_4c95_7f2d_u64 as i64;
/// Per-section weight in the independent checksum fold.
const SECTION_WEIGHT: i64 = 0x9e37_79b9_7f4a_7c15_u64 as i64;

/// Folds section values in source order into the exported probe result.
pub fn fold_values(values: &[i64]) -> i64 {
    let mut acc = FOLD_SEED;
    for &value in values {
        acc = acc.wrapping_mul(FOLD_MUL);
        acc = acc.wrapping_add(value.wrapping_mul(SECTION_WEIGHT));
    }
    acc
}

/// Rendered whole program plus everything the runner needs to judge it.
#[derive(Clone, Debug)]
pub struct Program {
    /// Agent-side identifier.
    pub id: u64,
    /// Seed that produced this program.
    pub seed: u64,
    /// Program mode.
    pub mode: ProgramMode,
    /// Sections that can be shrunk while preserving the oracles.
    pub sections: Vec<Section>,
    /// Rendered Slime source.
    pub source: String,
    /// Independent oracle expectation.
    pub oracle: Oracle,
    /// All H04 feature keys reached by this program.
    pub features: Vec<&'static str>,
}

impl Program {
    /// Returns a copy with source/oracle recomputed from `sections`.
    pub fn with_sections(&self, sections: Vec<Section>) -> Result<Self, String> {
        render_program(self.id, self.seed, sections)
    }
}

/// Renders sections into a whole program with a freshly computed oracle.
pub fn render_program(id: u64, seed: u64, sections: Vec<Section>) -> Result<Program, String> {
    let mode = if sections
        .iter()
        .any(|s| matches!(s.kind, SectionKind::Reject { .. }))
    {
        ProgramMode::Reject
    } else if sections
        .iter()
        .any(|s| matches!(s.kind, SectionKind::Trap { .. }))
    {
        ProgramMode::Trap
    } else {
        ProgramMode::Positive
    };
    let mut source = String::new();
    source.push_str(&format!(
        "// Generated by slime-fuzz id={id} seed={seed} mode={mode:?}\n"
    ));
    source.push_str("@!budget(binary_kb <= 4096)\n");
    // Keep a stable mapping from section start line to first line of items.
    let mut reject_expected: Vec<ExpectedDiagnostic> = Vec::new();
    let mut reject_check_run = true;
    let mut section_lines: Vec<usize> = Vec::new();
    for section in &sections {
        source.push_str(&format!("// section {}\n", section.name));
        section_lines.push(source.lines().count() + 1);
        source.push_str(&section.items);
        if !section.items.ends_with('\n') {
            source.push('\n');
        }
        if let SectionKind::Reject {
            expected,
            check_run,
        } = &section.kind
        {
            reject_check_run = *check_run;
            for item in expected {
                let abs_line =
                    (section_lines.last().copied().unwrap_or(1) as u32) + item.line_in_items - 1;
                if let Some(line_text) = source.lines().nth(abs_line as usize - 1) {
                    if !line_text.contains(item.marker) {
                        return Err(format!(
                            "reject marker `{}` not on line {abs_line}: `{line_text}`",
                            item.marker
                        ));
                    }
                } else {
                    return Err(format!("reject line {abs_line} out of range"));
                }
                reject_expected.push(ExpectedDiagnostic {
                    code: item.code.to_owned(),
                    line: abs_line,
                });
            }
        }
    }

    let features = crate::features::features_in_source(&source, &[]);

    match mode {
        ProgramMode::Positive => {
            let values: Vec<(&str, &str, i64)> = sections
                .iter()
                .filter_map(|s| match &s.kind {
                    SectionKind::Value { function, value } => {
                        Some((s.name.as_str(), function.as_str(), *value))
                    }
                    _ => None,
                })
                .collect();
            if values.is_empty() {
                return Err("positive program needs at least one value section".into());
            }
            source.push_str("\nfn main() {\n");
            for (name, function, _) in &values {
                source.push_str(&format!("    let {function}_v = {function}()\n"));
                source.push_str(&format!("    println(\"{name}={{{function}_v}}\")\n"));
            }
            source.push_str("}\n\n");
            source.push_str("@export(\"probe\")\npub fn probe() -> i64 {\n");
            for (_, function, _) in &values {
                source.push_str(&format!("    let {function}_v = {function}()\n"));
            }
            source.push_str(&format!("    let mut acc: i64 = {FOLD_SEED}i64\n"));
            for (_, function, _) in &values {
                source.push_str(&format!(
                    "    acc = acc.wrapping_mul({FOLD_MUL}i64).wrapping_add({function}_v.wrapping_mul({SECTION_WEIGHT}i64))\n"
                ));
            }
            source.push_str("    acc\n}\n");
            let mut stdout = String::new();
            for (name, _, value) in &values {
                stdout.push_str(&format!("{name}={value}\n"));
            }
            let expected_values: Vec<i64> = values.iter().map(|(_, _, v)| *v).collect();
            Ok(Program {
                id,
                seed,
                mode,
                sections,
                source,
                oracle: Oracle::Output {
                    stdout,
                    probe: fold_values(&expected_values),
                },
                features,
            })
        }
        ProgramMode::Reject => {
            if reject_expected.is_empty() {
                return Err("reject program missing reject diagnostics".into());
            }
            reject_expected.sort();
            source.push_str("\nfn main() {\n    println(\"unreachable\")\n}\n");
            let reject_features = crate::features::features_in_source(&source, &reject_expected);
            Ok(Program {
                id,
                seed,
                mode,
                sections,
                source,
                oracle: Oracle::Reject {
                    diagnostics: reject_expected,
                    check_run: reject_check_run,
                },
                features: reject_features,
            })
        }
        ProgramMode::Trap => {
            let Some(trap) = sections.iter().find_map(|s| match &s.kind {
                SectionKind::Trap { function, code } => Some((function.clone(), *code)),
                _ => None,
            }) else {
                return Err("trap program missing trap section".into());
            };
            source.push_str(&format!("\nfn main() {{\n    let _ = {}()\n}}\n", trap.0));
            Ok(Program {
                id,
                seed,
                mode,
                sections,
                source,
                oracle: Oracle::Trap { code: trap.1 },
                features,
            })
        }
    }
}

pub use crate::features::{all_feature_keys, missing_features, FeatureRow, FEATURE_TABLE};
