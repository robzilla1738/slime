//! Differential edit-replay prover (`slime prove`) with schema migration, per-task
//! capability matching, anti-cheat post-condition verification, and strict three-valued
//! verdicts (`Fixed` | `StillBroken` | `Diverged`).

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;

use crate::checkpoint::{SessionTrace, SourceLoc, TraceOp, TrapInfo, TrapKind};
use crate::json::push_json_str;

/// Field specification for checkpointed struct/table schema migration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldSpec {
    /// Field name.
    pub name: String,
    /// Canonical type tag (e.g. `"i64"`, `"str"`, `"bool"`).
    pub ty_tag: String,
    /// Default value assigned when a new field is added across an edit.
    pub default_val: Option<String>,
}

/// Struct/table schema used to migrate checkpointed state across edits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructSchema {
    /// Schema/type name.
    pub name: String,
    /// Declared fields.
    pub fields: Vec<FieldSpec>,
}

/// Migrate a key-value state snapshot from `old_schema` to `new_schema`.
///
/// Reordering and additive fields with defaults succeed cleanly; type changes or
/// newly added fields without defaults fail deterministically (triggering `Diverged`).
pub fn migrate_state(
    old_schema: &StructSchema,
    new_schema: &StructSchema,
    state: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    let old_by_name: BTreeMap<&str, &FieldSpec> = old_schema
        .fields
        .iter()
        .map(|f| (f.name.as_str(), f))
        .collect();
    let mut migrated = BTreeMap::new();
    for nf in &new_schema.fields {
        match old_by_name.get(nf.name.as_str()) {
            Some(of) => {
                if of.ty_tag != nf.ty_tag {
                    return Err(format!(
                        "incompatible schema change on `{}.{}`: {} -> {}",
                        new_schema.name, nf.name, of.ty_tag, nf.ty_tag
                    ));
                }
                let val = state
                    .get(&nf.name)
                    .cloned()
                    .or_else(|| nf.default_val.clone())
                    .ok_or_else(|| {
                        format!(
                            "missing value for existing field `{}.{}`",
                            new_schema.name, nf.name
                        )
                    })?;
                migrated.insert(nf.name.clone(), val);
            }
            None => {
                let def = nf.default_val.clone().ok_or_else(|| {
                    format!(
                        "new field `{}.{}` has no default for checkpoint migration",
                        new_schema.name, nf.name
                    )
                })?;
                migrated.insert(nf.name.clone(), def);
            }
        }
    }
    Ok(migrated)
}

/// Canonical capability call key matched per task during differential replay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapCallKey {
    /// Capability name (e.g. `Fs`, `Net`).
    pub capability: String,
    /// Method name (e.g. `read`, `write`).
    pub method: String,
    /// Canonicalized argument string.
    pub canonical_args: String,
}

impl CapCallKey {
    /// Construct a key.
    pub fn new(
        capability: impl Into<String>,
        method: impl Into<String>,
        canonical_args: impl Into<String>,
    ) -> Self {
        Self {
            capability: capability.into(),
            method: method.into(),
            canonical_args: canonical_args.into(),
        }
    }
}

/// Divergence reported when edited code departs from recorded capability history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProveDivergence {
    /// Execution step where divergence occurred.
    pub step: u64,
    /// Human-readable reason.
    pub reason: String,
    /// Expected recorded call, if any.
    pub expected_call: Option<CapCallKey>,
    /// Actual call issued by the candidate edit, if any.
    pub actual_call: Option<CapCallKey>,
}

/// Exploratory simulation result attached when `--continue sim` runs after divergence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimContinuationSummary {
    /// Starting step of exploratory simulation.
    pub from_step: u64,
    /// Number of exploratory simulation runs executed.
    pub runs: usize,
    /// Number of exploratory failures observed.
    pub failures: usize,
}

/// Formal three-valued `slime prove` verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProveVerdict {
    /// Bug no longer triggers, capability history matches, post-condition holds, and all `Sim`
    /// neighbor perturbations passed.
    Fixed {
        /// Number of recorded capability calls matched per task.
        matched_calls: usize,
        /// Number of `Sim` neighbor schedule perturbations verified.
        sim_runs_passed: usize,
    },
    /// Failure/assertion still triggers (or was swallowed without satisfying the contract).
    StillBroken {
        /// Step of failure.
        step: u64,
        /// Failure summary.
        reason: String,
        /// Original trap from the recording.
        original_trap: Option<TrapInfo>,
        /// Candidate failure trap.
        new_trap: TrapInfo,
        /// Diff against expected behavior.
        diff: String,
    },
    /// Candidate issued an incompatible schema change, unrecorded capability call, or skipped call.
    Diverged {
        /// Divergence step.
        step: u64,
        /// Human-readable reason.
        reason: String,
        /// Expected recorded call, if any.
        expected_call: Option<CapCallKey>,
        /// Actual call issued, if any.
        actual_call: Option<CapCallKey>,
        /// Optional exploratory `--continue sim` summary (formal verdict stays `Diverged`).
        sim_continuation: Option<SimContinuationSummary>,
    },
}

/// Full report emitted by [`prove_edit`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProveReport {
    /// Session identifier being proved.
    pub session_id: String,
    /// Formal verdict.
    pub verdict: ProveVerdict,
}

impl ProveReport {
    /// Serialize the report to JSON.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\"session\":");
        push_json_str(&mut out, &self.session_id);
        match &self.verdict {
            ProveVerdict::Fixed {
                matched_calls,
                sim_runs_passed,
            } => {
                let _ = write!(
                    out,
                    ",\"verdict\":\"fixed\",\"matched_calls\":{matched_calls},\"sim_runs_passed\":{sim_runs_passed}}}"
                );
            }
            ProveVerdict::StillBroken {
                step,
                reason,
                diff,
                ..
            } => {
                let _ = write!(out, ",\"verdict\":\"still_broken\",\"step\":{step},\"reason\":");
                push_json_str(&mut out, reason);
                out.push_str(",\"diff\":");
                push_json_str(&mut out, diff);
                out.push('}');
            }
            ProveVerdict::Diverged {
                step,
                reason,
                sim_continuation,
                ..
            } => {
                let _ = write!(out, ",\"verdict\":\"diverged\",\"step\":{step},\"reason\":");
                push_json_str(&mut out, reason);
                out.push_str(",\"sim_continuation\":");
                match sim_continuation {
                    Some(sc) => {
                        let _ = write!(
                            out,
                            "{{\"from_step\":{},\"runs\":{},\"failures\":{}}}",
                            sc.from_step, sc.runs, sc.failures
                        );
                    }
                    None => out.push_str("null"),
                }
                out.push('}');
            }
        }
        out
    }

    /// Render a concise human-readable verdict summary.
    pub fn render_human(&self) -> String {
        match &self.verdict {
            ProveVerdict::Fixed {
                matched_calls,
                sim_runs_passed,
            } => format!(
                "FIXED ({}): {matched_calls} capability calls matched, {sim_runs_passed} sim schedules passed",
                self.session_id
            ),
            ProveVerdict::StillBroken {
                step,
                reason,
                diff,
                ..
            } => format!(
                "STILL BROKEN ({}) @ step #{step}: {reason} ({diff})",
                self.session_id
            ),
            ProveVerdict::Diverged {
                step,
                reason,
                sim_continuation,
                ..
            } => match sim_continuation {
                Some(sc) => format!(
                    "DIVERGED ({}) @ step #{step}: {reason} [exploratory sim from #{}: {}/{} failed]",
                    self.session_id, sc.from_step, sc.failures, sc.runs
                ),
                None => format!(
                    "DIVERGED ({}) @ step #{step}: {reason}",
                    self.session_id
                ),
            },
        }
    }
}

/// Replay environment provided to a candidate edit during [`prove_edit`].
pub struct ProveEnv {
    per_task: BTreeMap<u32, VecDeque<(u64, CapCallKey, String)>>,
    state: BTreeMap<String, String>,
    matched_calls: usize,
    checked_contracts: Vec<String>,
    current_step: u64,
    sim_schedule_id: usize,
}

impl ProveEnv {
    /// Current simulated schedule perturbation index (`0` = recorded schedule).
    pub fn sim_schedule_id(&self) -> usize {
        self.sim_schedule_id
    }

    /// Read a migrated state field.
    pub fn get_state(&self, key: &str) -> Option<&str> {
        self.state.get(key).map(String::as_str)
    }

    /// Mutate a migrated state field.
    pub fn set_state(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.state.insert(key.into(), value.into());
    }

    /// Match a candidate capability call against the recorded history for `task_id`.
    pub fn call_cap(
        &mut self,
        task_id: u32,
        capability: &str,
        method: &str,
        canonical_args: &str,
    ) -> Result<String, Box<ProveDivergence>> {
        let actual = CapCallKey::new(capability, method, canonical_args);
        let Some(queue) = self.per_task.get_mut(&task_id) else {
            return Err(Box::new(ProveDivergence {
                step: self.current_step,
                reason: format!(
                    "unrecorded capability call `{capability}.{method}({canonical_args})` on task {task_id}"
                ),
                expected_call: None,
                actual_call: Some(actual),
            }));
        };
        let Some((rec_step, expected, outcome)) = queue.pop_front() else {
            return Err(Box::new(ProveDivergence {
                step: self.current_step,
                reason: format!(
                    "extra capability call `{capability}.{method}({canonical_args})` beyond recorded history on task {task_id}"
                ),
                expected_call: None,
                actual_call: Some(actual),
            }));
        };
        self.current_step = rec_step;
        if expected != actual {
            return Err(Box::new(ProveDivergence {
                step: rec_step,
                reason: format!(
                    "capability call mismatch on task {task_id}: expected `{}.{}({})`, got `{capability}.{method}({canonical_args})`",
                    expected.capability, expected.method, expected.canonical_args
                ),
                expected_call: Some(expected),
                actual_call: Some(actual),
            }));
        }
        self.matched_calls += 1;
        Ok(outcome)
    }

    /// Evaluate a named contract/assertion inside the candidate program.
    pub fn assert_contract(
        &mut self,
        name: &str,
        cond: bool,
        task_id: u32,
        loc: SourceLoc,
        message: &str,
    ) -> Result<(), TrapInfo> {
        self.checked_contracts.push(name.to_string());
        if cond {
            Ok(())
        } else {
            Err(TrapInfo {
                step: self.current_step,
                task_id,
                kind: TrapKind::Assertion,
                message: message.to_string(),
                loc,
            })
        }
    }

    /// Borrow final state map for post-condition inspection.
    pub fn state(&self) -> &BTreeMap<String, String> {
        &self.state
    }
}

/// Outcome returned by executing a candidate edit against a [`ProveEnv`].
pub enum CandidateOutcome {
    /// Candidate exited normally without triggering a trap.
    Ok,
    /// Candidate trapped or failed an assertion.
    Trapped(TrapInfo),
    /// Candidate diverged from the recorded capability history.
    Diverged(Box<ProveDivergence>),
}

/// Differentially prove a candidate edit against a recorded failing session.
///
/// Enforces:
/// 1. Schema migration succeeds cleanly (otherwise `Diverged`).
/// 2. Every recorded capability call per task is matched (no extras, arg changes, or skipped calls).
/// 3. Candidate neither traps nor swallows the original failing assertion without satisfying `postcondition`.
/// 4. All `sim_perturbations` neighbor schedules pass `candidate` + `postcondition`.
#[allow(clippy::too_many_arguments)]
pub fn prove_edit(
    session: &SessionTrace,
    old_schema: &StructSchema,
    new_schema: &StructSchema,
    initial_state: &BTreeMap<String, String>,
    required_contract: Option<&str>,
    sim_perturbations: usize,
    continue_sim_on_diverge: bool,
    mut candidate: impl FnMut(&mut ProveEnv) -> CandidateOutcome,
    postcondition: impl Fn(&BTreeMap<String, String>) -> bool,
) -> ProveReport {
    let original_trap = session.ops.iter().rev().find_map(|op| match op {
        TraceOp::Trap(t) => Some(t.clone()),
        _ => None,
    });

    let migrated = match migrate_state(old_schema, new_schema, initial_state) {
        Ok(m) => m,
        Err(reason) => {
            return ProveReport {
                session_id: session.metadata.session_id.clone(),
                verdict: ProveVerdict::Diverged {
                    step: 0,
                    reason,
                    expected_call: None,
                    actual_call: None,
                    // Cannot run Sim continuation when state migration itself failed.
                    sim_continuation: None,
                },
            };
        }
    };

    let mut per_task: BTreeMap<u32, VecDeque<(u64, CapCallKey, String)>> = BTreeMap::new();
    for op in &session.ops {
        if let TraceOp::Cap(c) = op {
            per_task.entry(c.task_id).or_default().push_back((
                c.step,
                CapCallKey::new(&c.capability, &c.method, &c.canonical_args),
                c.outcome.clone(),
            ));
        }
    }

    // Primary replay against the exact recorded schedule.
    let mut env = ProveEnv {
        per_task: per_task.clone(),
        state: migrated.clone(),
        matched_calls: 0,
        checked_contracts: Vec::new(),
        current_step: 0,
        sim_schedule_id: 0,
    };
    match candidate(&mut env) {
        CandidateOutcome::Trapped(new_trap) => {
            let diff = match &original_trap {
                Some(ot) => format!(
                    "orig={}:{}:{} new={}:{}:{}",
                    ot.loc.file, ot.loc.line, ot.loc.col, new_trap.loc.file, new_trap.loc.line, new_trap.loc.col
                ),
                None => "new trap introduced".to_string(),
            };
            return ProveReport {
                session_id: session.metadata.session_id.clone(),
                verdict: ProveVerdict::StillBroken {
                    step: new_trap.step,
                    reason: new_trap.message.clone(),
                    original_trap,
                    new_trap,
                    diff,
                },
            };
        }
        CandidateOutcome::Diverged(div) => {
            let sim_cont = if continue_sim_on_diverge {
                let mut failures = 0usize;
                let runs = sim_perturbations.max(1);
                for s in 1..=runs {
                    let mut sim_env = ProveEnv {
                        per_task: per_task.clone(),
                        state: migrated.clone(),
                        matched_calls: 0,
                        checked_contracts: Vec::new(),
                        current_step: div.step,
                        sim_schedule_id: s,
                    };
                    if matches!(candidate(&mut sim_env), CandidateOutcome::Trapped(_))
                        || !postcondition(sim_env.state())
                    {
                        failures += 1;
                    }
                }
                Some(SimContinuationSummary {
                    from_step: div.step,
                    runs,
                    failures,
                })
            } else {
                None
            };
            return ProveReport {
                session_id: session.metadata.session_id.clone(),
                verdict: ProveVerdict::Diverged {
                    step: div.step,
                    reason: div.reason,
                    expected_call: div.expected_call,
                    actual_call: div.actual_call,
                    sim_continuation: sim_cont,
                },
            };
        }
        CandidateOutcome::Ok => {}
    }

    // Reject patches that dropped/skipped any recorded capability call.
    if let Some((&tid, remaining)) = env.per_task.iter().find(|(_, q)| !q.is_empty()) {
        let (step, expected, _) = &remaining[0];
        return ProveReport {
            session_id: session.metadata.session_id.clone(),
            verdict: ProveVerdict::Diverged {
                step: *step,
                reason: format!(
                    "skipped recorded capability call `{}.{}({})` on task {tid}",
                    expected.capability, expected.method, expected.canonical_args
                ),
                expected_call: Some(expected.clone()),
                actual_call: None,
                sim_continuation: None,
            },
        };
    }

    // Reject swallowed assertions or failed external post-condition oracles unconditionally.
    let swallowed_contract = required_contract
        .is_some_and(|req| !env.checked_contracts.iter().any(|c| c == req));
    let post_ok = postcondition(env.state());
    if swallowed_contract || !post_ok {
        let trap = original_trap.clone().unwrap_or_else(|| TrapInfo {
            step: env.current_step,
            task_id: 1,
            kind: TrapKind::Assertion,
            message: "contract or post-condition failed".to_string(),
            loc: SourceLoc::new("<prove>", 1, 1, "prove"),
        });
        let (reason, diff) = if swallowed_contract {
            (
                format!(
                    "required contract `{}` was removed/swallowed by candidate edit",
                    required_contract.unwrap_or("")
                ),
                "swallowed assertion".to_string(),
            )
        } else {
            (
                "post-condition oracle failed on candidate final state".to_string(),
                "post-condition mismatch".to_string(),
            )
        };
        return ProveReport {
            session_id: session.metadata.session_id.clone(),
            verdict: ProveVerdict::StillBroken {
                step: trap.step,
                reason,
                original_trap,
                new_trap: trap,
                diff,
            },
        };
    }

    // Run neighbor Sim schedule perturbations to catch partial/flaky race fixes.
    let mut sim_passed = 0usize;
    for s in 1..=sim_perturbations {
        let mut sim_env = ProveEnv {
            per_task: per_task.clone(),
            state: migrated.clone(),
            matched_calls: 0,
            checked_contracts: Vec::new(),
            current_step: 0,
            sim_schedule_id: s,
        };
        match candidate(&mut sim_env) {
            CandidateOutcome::Ok => {
                if let Some((&tid, remaining)) =
                    sim_env.per_task.iter().find(|(_, q)| !q.is_empty())
                {
                    let (step, expected, _) = &remaining[0];
                    return ProveReport {
                        session_id: session.metadata.session_id.clone(),
                        verdict: ProveVerdict::Diverged {
                            step: *step,
                            reason: format!(
                                "skipped recorded capability call `{}.{}({})` on task {tid} under sim schedule #{s}",
                                expected.capability, expected.method, expected.canonical_args
                            ),
                            expected_call: Some(expected.clone()),
                            actual_call: None,
                            sim_continuation: None,
                        },
                    };
                }
                let sim_swallowed = required_contract
                    .is_some_and(|req| !sim_env.checked_contracts.iter().any(|c| c == req));
                if sim_swallowed || !postcondition(sim_env.state()) {
                    let trap = original_trap.clone().unwrap_or_else(|| TrapInfo {
                        step: sim_env.current_step,
                        task_id: 1,
                        kind: TrapKind::Assertion,
                        message: format!("contract or post-condition failed under sim schedule #{s}"),
                        loc: SourceLoc::new("<sim>", 1, 1, "sim"),
                    });
                    return ProveReport {
                        session_id: session.metadata.session_id.clone(),
                        verdict: ProveVerdict::StillBroken {
                            step: trap.step,
                            reason: if sim_swallowed {
                                format!(
                                    "required contract `{}` swallowed under sim schedule #{s}",
                                    required_contract.unwrap_or("")
                                )
                            } else {
                                format!("post-condition failed under sim schedule #{s}")
                            },
                            original_trap,
                            new_trap: trap,
                            diff: format!("sim_schedule={s}"),
                        },
                    };
                }
                sim_passed += 1;
            }
            CandidateOutcome::Trapped(new_trap) => {
                return ProveReport {
                    session_id: session.metadata.session_id.clone(),
                    verdict: ProveVerdict::StillBroken {
                        step: new_trap.step,
                        reason: format!("failed under sim schedule perturbation #{s}: {}", new_trap.message),
                        original_trap,
                        new_trap,
                        diff: format!("sim_schedule={s}"),
                    },
                };
            }
            CandidateOutcome::Diverged(div) => {
                return ProveReport {
                    session_id: session.metadata.session_id.clone(),
                    verdict: ProveVerdict::Diverged {
                        step: div.step,
                        reason: format!("diverged under sim schedule #{s}: {}", div.reason),
                        expected_call: div.expected_call,
                        actual_call: div.actual_call,
                        sim_continuation: None,
                    },
                };
            }
        }
    }

    ProveReport {
        session_id: session.metadata.session_id.clone(),
        verdict: ProveVerdict::Fixed {
            matched_calls: env.matched_calls,
            sim_runs_passed: sim_passed,
        },
    }
}
