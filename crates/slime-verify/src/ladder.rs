//! Unified 4-step proof ladder: `Example` -> `Random` -> `BoundedExhaustive` -> `Solver`.
//!
//! Every step consumes the exact same `requires` / `ensures` / `invariant` / `decreases`
//! clauses. The report always names which step was reached and never promotes bounded,
//! unknown, timeout, unavailable, or unsupported results to `Proved`.

use std::time::Instant;

use crate::eval::{
    enumerate_bounded, eval_call, generate_examples, minimize_witness, render_slime_test,
    EvalOutcome, Rng,
};
use crate::ir::{lower_source, ContractOverride, VProgram};
use crate::smt::{verify_with_step_limit, SmtConfig, SmtOutcome};
use crate::types::{
    FailureKind, LadderStep, PointerBits, StepRecord, StepStatus, Value, Verdict,
    VerificationReport,
};

/// Configuration governing every rung of the verification ladder.
#[derive(Clone, Debug)]
pub struct LadderConfig {
    /// Target pointer width for `usize`/`isize`.
    pub ptr_bits: PointerBits,
    /// Optional explicit examples prepended to rung 1.
    pub examples: Vec<Vec<Value>>,
    /// Number of random inputs to test in rung 2.
    pub max_random: usize,
    /// Deterministic PRNG seed for rung 2.
    pub seed: u64,
    /// Maximum slice length for rung 2.
    pub max_slice_len: usize,
    /// Small domain radius for rung 3 (`BoundedExhaustive`).
    pub small_bound: usize,
    /// Case cap for rung 3.
    pub max_bounded_cases: usize,
    /// Evaluator step cap per input execution.
    pub max_eval_steps: usize,
    /// Whether rung 4 (`Solver`) should run.
    pub run_solver: bool,
    /// Solver configuration for rung 4.
    pub smt: SmtConfig,
}

impl Default for LadderConfig {
    fn default() -> Self {
        Self {
            ptr_bits: PointerBits::W64,
            examples: Vec::new(),
            max_random: 512,
            seed: 0xC050_2026_1230,
            max_slice_len: 24,
            small_bound: 3,
            max_bounded_cases: 16_384,
            max_eval_steps: 20_000,
            run_solver: true,
            smt: SmtConfig::default(),
        }
    }
}

/// Lowers and runs the complete C05 proof ladder on a function from Slime source text.
pub fn verify_function_source(
    source: &str,
    fn_name: &str,
    source_file: Option<&str>,
    override_spec: Option<&ContractOverride>,
    cfg: &LadderConfig,
) -> Result<VerificationReport, String> {
    let program = lower_source(source, fn_name, cfg.ptr_bits, override_spec)?;
    Ok(run_ladder(&program, source_file, cfg))
}

/// Runs rungs 1..=4 in order on an already-lowered [`VProgram`].
pub fn run_ladder(
    program: &VProgram,
    source_file: Option<&str>,
    cfg: &LadderConfig,
) -> VerificationReport {
    let total_start = Instant::now();
    let mut steps = Vec::new();

    // ------------------------------------------------------------------
    // Rung 1: Example
    // ------------------------------------------------------------------
    let t1 = Instant::now();
    let mut examples = cfg.examples.clone();
    examples.extend(generate_examples(program, 64));
    let mut ex_checked = 0usize;
    let mut ex_step_skips = 0usize;
    for args in &examples {
        ex_checked += 1;
        if let EvalOutcome::Failed(fail) = eval_call(program, args, cfg.max_eval_steps) {
            if fail.kind == FailureKind::StepLimitExceeded {
                ex_step_skips += 1;
                continue;
            }
            let report = build_failure_report(
                program,
                source_file,
                LadderStep::Example,
                args,
                fail.kind,
                fail.detail,
                cfg,
                steps,
                ex_checked,
                t1.elapsed().as_millis() as u64,
                total_start.elapsed().as_millis() as u64,
                None,
            );
            return report;
        }
    }
    steps.push(StepRecord {
        step: LadderStep::Example,
        status: StepStatus::Passed,
        cases_checked: ex_checked,
        elapsed_ms: t1.elapsed().as_millis() as u64,
        note: if ex_step_skips > 0 {
            format!("explicit and boundary examples ({ex_step_skips} step-limited)")
        } else {
            "explicit and boundary examples".to_owned()
        },
    });

    // ------------------------------------------------------------------
    // Rung 2: Random (seeded property testing)
    // ------------------------------------------------------------------
    let t2 = Instant::now();
    let mut rng = Rng::new(cfg.seed);
    let mut rand_checked = 0usize;
    let mut rand_accepted = 0usize;
    let mut rand_step_skips = 0usize;
    for _ in 0..cfg.max_random {
        let args: Vec<Value> = program
            .target
            .params
            .iter()
            .map(|p| rng.next_value(program, &p.ty, p.is_size, cfg.max_slice_len))
            .collect();
        rand_checked += 1;
        match eval_call(program, &args, cfg.max_eval_steps) {
            EvalOutcome::PreconditionSkipped => {}
            EvalOutcome::Passed(_) => rand_accepted += 1,
            EvalOutcome::Failed(fail) => {
                if fail.kind == FailureKind::StepLimitExceeded {
                    rand_step_skips += 1;
                    continue;
                }
                return build_failure_report(
                    program,
                    source_file,
                    LadderStep::Random,
                    &args,
                    fail.kind,
                    fail.detail,
                    cfg,
                    steps,
                    rand_checked,
                    t2.elapsed().as_millis() as u64,
                    total_start.elapsed().as_millis() as u64,
                    None,
                );
            }
        }
    }
    steps.push(StepRecord {
        step: LadderStep::Random,
        status: StepStatus::Passed,
        cases_checked: rand_checked,
        elapsed_ms: t2.elapsed().as_millis() as u64,
        note: if rand_step_skips > 0 {
            format!("seed={:#x}, accepted={rand_accepted}, step_limited={rand_step_skips}", cfg.seed)
        } else {
            format!("seed={:#x}, accepted={rand_accepted}", cfg.seed)
        },
    });

    // ------------------------------------------------------------------
    // Rung 3: BoundedExhaustive ("all small cases")
    // ------------------------------------------------------------------
    let t3 = Instant::now();
    let (bounded_inputs, full_domain) =
        enumerate_bounded(program, cfg.small_bound, cfg.max_bounded_cases);
    let mut b_checked = 0usize;
    let mut b_accepted = 0usize;
    let mut b_step_skips = 0usize;
    for args in &bounded_inputs {
        b_checked += 1;
        match eval_call(program, args, cfg.max_eval_steps) {
            EvalOutcome::PreconditionSkipped => {}
            EvalOutcome::Passed(_) => b_accepted += 1,
            EvalOutcome::Failed(fail) => {
                if fail.kind == FailureKind::StepLimitExceeded {
                    b_step_skips += 1;
                    continue;
                }
                return build_failure_report(
                    program,
                    source_file,
                    LadderStep::BoundedExhaustive,
                    args,
                    fail.kind,
                    fail.detail,
                    cfg,
                    steps,
                    b_checked,
                    t3.elapsed().as_millis() as u64,
                    total_start.elapsed().as_millis() as u64,
                    None,
                );
            }
        }
    }
    steps.push(StepRecord {
        step: LadderStep::BoundedExhaustive,
        status: StepStatus::BoundedComplete,
        cases_checked: b_checked,
        elapsed_ms: t3.elapsed().as_millis() as u64,
        note: if full_domain && b_step_skips == 0 {
            format!("full finite domain exhausted ({b_accepted} satisfying requires)")
        } else if b_step_skips > 0 {
            format!("bound={}, accepted={b_accepted}, step_limited={b_step_skips} (partial domain)", cfg.small_bound)
        } else {
            format!("bound={}, accepted={b_accepted} (partial domain)", cfg.small_bound)
        },
    });

    // ------------------------------------------------------------------
    // Rung 4: Solver ("all cases by solver")
    // ------------------------------------------------------------------
    if !cfg.run_solver {
        steps.push(StepRecord {
            step: LadderStep::Solver,
            status: StepStatus::Skipped,
            cases_checked: 0,
            elapsed_ms: 0,
            note: "disabled by --no-solver".to_owned(),
        });
        return VerificationReport {
            function: program.target.name.clone(),
            source_file: source_file.map(str::to_owned),
            step_reached: LadderStep::BoundedExhaustive,
            verdict: if b_step_skips > 0 || rand_step_skips > 0 || ex_step_skips > 0 {
                Verdict::Unknown {
                    reason: format!(
                        "concrete step limit reached ({ex_step_skips} example, {rand_step_skips} random, {b_step_skips} bounded skipped) and solver disabled"
                    ),
                }
            } else {
                Verdict::BoundedPass {
                    max_bound: cfg.small_bound,
                    cases_checked: b_checked,
                }
            },
            steps,
            total_elapsed_ms: total_start.elapsed().as_millis() as u64,
            smt_query: None,
        };
    }

    let reached = LadderStep::Solver;
    let t4 = Instant::now();
    match verify_with_step_limit(program, &cfg.smt, cfg.max_eval_steps) {
        SmtOutcome::Proved {
            vacuous_precondition,
            termination_proved,
            query,
        } => {
            steps.push(StepRecord {
                step: LadderStep::Solver,
                status: StepStatus::Proved,
                cases_checked: 0,
                elapsed_ms: t4.elapsed().as_millis() as u64,
                note: format!(
                    "vacuous={vacuous_precondition}, termination_proved={termination_proved}"
                ),
            });
            VerificationReport {
                function: program.target.name.clone(),
                source_file: source_file.map(str::to_owned),
                step_reached: reached,
                verdict: Verdict::Proved {
                    vacuous_precondition,
                    termination_proved,
                },
                steps,
                total_elapsed_ms: total_start.elapsed().as_millis() as u64,
                smt_query: Some(query),
            }
        }
        SmtOutcome::Counterexample {
            kind,
            mut detail,
            witness,
            query,
        } => {
            let raw_args: Vec<Value> = witness.iter().map(|(_, v)| v.clone()).collect();
            // Symbolic inputs and exhausted executions leave the original
            // solver result intact, but cannot confirm or minimize it.
            let replay = if raw_args.iter().any(has_symbolic_slice) {
                None
            } else {
                match eval_call(program, &raw_args, cfg.max_eval_steps) {
                    EvalOutcome::Failed(f) if f.kind == FailureKind::StepLimitExceeded => {
                        detail.push_str(&format!(" [replay incomplete: {}]", f.detail));
                        None
                    }
                    outcome => Some(outcome),
                }
            };
            let Some(replay) = replay else {
                steps.push(StepRecord {
                    step: LadderStep::Solver,
                    status: StepStatus::Failed,
                    cases_checked: 0,
                    elapsed_ms: t4.elapsed().as_millis() as u64,
                    note: detail.clone(),
                });
                let emitted = render_slime_test(program, &witness, kind, &detail, cfg.ptr_bits);
                return VerificationReport {
                    function: program.target.name.clone(),
                    source_file: source_file.map(str::to_owned),
                    step_reached: LadderStep::Solver,
                    verdict: Verdict::Counterexample {
                        kind,
                        witness,
                        minimized_from: None,
                        replay_confirmed: false,
                        detail,
                        emitted_test: emitted,
                    },
                    steps,
                    total_elapsed_ms: total_start.elapsed().as_millis() as u64,
                    smt_query: Some(query),
                };
            };
            let (eff_kind, eff_detail) = match replay {
                EvalOutcome::Failed(f) => (f.kind, format!("{detail} [confirmed: {}]", f.detail)),
                EvalOutcome::Passed(_) | EvalOutcome::PreconditionSkipped => {
                    // Solver model did not fail concretely. Refuse to lie!
                    let is_loop_inductive = matches!(
                        kind,
                        FailureKind::LoopInvariantViolated | FailureKind::TerminationViolated
                    );
                    if is_loop_inductive {
                        // Inductive counterexample states are abstract states, not necessarily reachable entry inputs.
                        steps.push(StepRecord {
                            step: LadderStep::Solver,
                            status: StepStatus::Failed,
                            cases_checked: 0,
                            elapsed_ms: t4.elapsed().as_millis() as u64,
                            note: "inductive invariant/variant counterexample".to_owned(),
                        });
                        let emitted = render_slime_test(program, &witness, kind, &detail, cfg.ptr_bits);
                        return VerificationReport {
                            function: program.target.name.clone(),
                            source_file: source_file.map(str::to_owned),
                            step_reached: LadderStep::Solver,
                            verdict: Verdict::Counterexample {
                                kind,
                                witness,
                                minimized_from: None,
                                replay_confirmed: false,
                                detail,
                                emitted_test: emitted,
                            },
                            steps,
                            total_elapsed_ms: total_start.elapsed().as_millis() as u64,
                            smt_query: Some(query),
                        };
                    }
                    steps.push(StepRecord {
                        step: LadderStep::Solver,
                        status: StepStatus::Failed,
                        cases_checked: 0,
                        elapsed_ms: t4.elapsed().as_millis() as u64,
                        note: "internal soundness mismatch: solver model did not fail concretely".to_owned(),
                    });
                    return VerificationReport {
                        function: program.target.name.clone(),
                        source_file: source_file.map(str::to_owned),
                        step_reached: LadderStep::Solver,
                        verdict: Verdict::Counterexample {
                            kind: FailureKind::InternalSoundnessMismatch,
                            witness,
                            minimized_from: None,
                            replay_confirmed: false,
                            detail: format!("solver model did not reproduce failure ({detail})"),
                            emitted_test: String::new(),
                        },
                        steps,
                        total_elapsed_ms: total_start.elapsed().as_millis() as u64,
                        smt_query: Some(query),
                    };
                }
            };
            build_failure_report(
                program,
                source_file,
                LadderStep::Solver,
                &raw_args,
                eff_kind,
                eff_detail,
                cfg,
                steps,
                0,
                t4.elapsed().as_millis() as u64,
                total_start.elapsed().as_millis() as u64,
                Some(query),
            )
        }
        SmtOutcome::Unknown { reason, query } => {
            steps.push(StepRecord {
                step: LadderStep::Solver,
                status: StepStatus::Unknown,
                cases_checked: 0,
                elapsed_ms: t4.elapsed().as_millis() as u64,
                note: reason.clone(),
            });
            VerificationReport {
                function: program.target.name.clone(),
                source_file: source_file.map(str::to_owned),
                step_reached: reached,
                verdict: Verdict::Unknown { reason },
                steps,
                total_elapsed_ms: total_start.elapsed().as_millis() as u64,
                smt_query: Some(query),
            }
        }
        SmtOutcome::Timeout { limit_ms, query } => {
            let reason = format!("z3 exceeded {limit_ms} ms budget");
            steps.push(StepRecord {
                step: LadderStep::Solver,
                status: StepStatus::Timeout,
                cases_checked: 0,
                elapsed_ms: t4.elapsed().as_millis() as u64,
                note: reason.clone(),
            });
            VerificationReport {
                function: program.target.name.clone(),
                source_file: source_file.map(str::to_owned),
                step_reached: reached,
                verdict: Verdict::Timeout { limit_ms, reason },
                steps,
                total_elapsed_ms: total_start.elapsed().as_millis() as u64,
                smt_query: Some(query),
            }
        }
        SmtOutcome::Unavailable { reason } => {
            steps.push(StepRecord {
                step: LadderStep::Solver,
                status: StepStatus::SolverUnavailable,
                cases_checked: 0,
                elapsed_ms: t4.elapsed().as_millis() as u64,
                note: reason.clone(),
            });
            VerificationReport {
                function: program.target.name.clone(),
                source_file: source_file.map(str::to_owned),
                step_reached: reached,
                verdict: Verdict::SolverUnavailable { reason },
                steps,
                total_elapsed_ms: total_start.elapsed().as_millis() as u64,
                smt_query: None,
            }
        }
        SmtOutcome::Unsupported { reason } => {
            steps.push(StepRecord {
                step: LadderStep::Solver,
                status: StepStatus::Unsupported,
                cases_checked: 0,
                elapsed_ms: t4.elapsed().as_millis() as u64,
                note: reason.clone(),
            });
            VerificationReport {
                function: program.target.name.clone(),
                source_file: source_file.map(str::to_owned),
                step_reached: reached,
                verdict: Verdict::Unsupported { reason },
                steps,
                total_elapsed_ms: total_start.elapsed().as_millis() as u64,
                smt_query: None,
            }
        }
    }
}

fn has_symbolic_slice(v: &Value) -> bool {
    match v {
        Value::SymbolicSlice { .. } => true,
        Value::Slice(xs) | Value::Tuple(xs) => xs.iter().any(has_symbolic_slice),
        Value::Option(Some(x)) => has_symbolic_slice(x),
        Value::Result(Ok(x)) | Value::Result(Err(x)) => has_symbolic_slice(x),
        Value::Struct { fields, .. } => fields.iter().any(|(_, x)| has_symbolic_slice(x)),
        Value::Enum { payload, .. } => payload.iter().any(has_symbolic_slice),
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_failure_report(
    program: &VProgram,
    source_file: Option<&str>,
    step: LadderStep,
    raw_args: &[Value],
    kind: FailureKind,
    detail: String,
    cfg: &LadderConfig,
    mut steps: Vec<StepRecord>,
    cases_checked: usize,
    step_ms: u64,
    total_ms: u64,
    smt_query: Option<String>,
) -> VerificationReport {
    let min_args = minimize_witness(program, raw_args, kind, cfg.max_eval_steps);
    let replay_confirmed = matches!(
        eval_call(program, &min_args, cfg.max_eval_steps),
        EvalOutcome::Failed(f) if f.kind == kind && f.kind != FailureKind::StepLimitExceeded
    );
    let names: Vec<String> = program.target.params.iter().map(|p| p.name.clone()).collect();
    let witness: Vec<(String, Value)> = names
        .iter()
        .cloned()
        .zip(min_args.iter().cloned())
        .collect();
    let minimized_from = if min_args != raw_args {
        Some(
            names
                .into_iter()
                .zip(raw_args.iter().cloned())
                .collect(),
        )
    } else {
        None
    };
    let emitted_test = render_slime_test(program, &witness, kind, &detail, cfg.ptr_bits);
    steps.push(StepRecord {
        step,
        status: StepStatus::Failed,
        cases_checked,
        elapsed_ms: step_ms,
        note: detail.clone(),
    });
    VerificationReport {
        function: program.target.name.clone(),
        source_file: source_file.map(str::to_owned),
        step_reached: step,
        verdict: Verdict::Counterexample {
            kind,
            witness,
            minimized_from,
            replay_confirmed,
            detail,
            emitted_test,
        },
        steps,
        total_elapsed_ms: total_ms,
        smt_query,
    }
}
