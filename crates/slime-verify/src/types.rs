//! Core types, values, ladder steps, verdicts, and reporting formats for `slime-verify`.

use std::fmt;

/// Pointer width used for `usize` and `isize`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PointerBits {
    /// 32-bit `usize`/`isize`.
    W32,
    /// 64-bit `usize`/`isize` (default primary host width).
    #[default]
    W64,
}

impl PointerBits {
    /// Bit width as `u16`.
    pub const fn bits(self) -> u16 {
        match self {
            Self::W32 => 32,
            Self::W64 => 64,
        }
    }
}

/// Verification type system covering Slime's verified scalar, slice, algebraic, and struct forms.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    /// Unit type `()`.
    Unit,
    /// Boolean type `bool`.
    Bool,
    /// Fixed-width integer type (`i8..i64`, `u8..u64`, `isize`, `usize`).
    Int {
        /// Whether this integer uses two's-complement signed interpretation.
        signed: bool,
        /// Exact bit width (`8`, `16`, `32`, or `64`).
        bits: u16,
    },
    /// Sequence/slice/vector (`[T]` or `Vec<T>`).
    Slice(Box<Ty>),
    /// Fixed tuple `(T0, T1, ...)`.
    Tuple(Vec<Ty>),
    /// `Option<T>`.
    Option(Box<Ty>),
    /// `Result<T, E>`.
    Result(Box<Ty>, Box<Ty>),
    /// Named struct type defined in the module.
    Struct(String),
    /// Named enum type defined in the module.
    Enum(String),
}

impl Ty {
    /// Unsigned integer constructor.
    pub const fn uint(bits: u16) -> Self {
        Self::Int {
            signed: false,
            bits,
        }
    }

    /// Signed integer constructor.
    pub const fn sint(bits: u16) -> Self {
        Self::Int { signed: true, bits }
    }

    /// Minimum representable mathematical value for an integer type.
    pub fn int_min(&self) -> Option<i128> {
        match *self {
            Self::Int {
                signed: false,
                bits: _,
            } => Some(0),
            Self::Int { signed: true, bits } => Some(-(1i128 << (bits - 1))),
            _ => None,
        }
    }

    /// Maximum representable mathematical value for an integer type.
    pub fn int_max(&self) -> Option<i128> {
        match *self {
            Self::Int {
                signed: false,
                bits,
            } => Some(((1u128 << bits) - 1) as i128),
            Self::Int { signed: true, bits } => Some((1i128 << (bits - 1)) - 1),
            _ => None,
        }
    }

    /// Canonical Slime spelling for emitting runnable tests and diagnostics.
    pub fn slime_name(&self) -> String {
        match self {
            Self::Unit => "()".to_owned(),
            Self::Bool => "bool".to_owned(),
            Self::Int { signed, bits } => {
                format!("{}{bits}", if *signed { "i" } else { "u" })
            }
            Self::Slice(inner) => format!("[{}]", inner.slime_name()),
            Self::Tuple(elems) => {
                let inner = elems
                    .iter()
                    .map(Self::slime_name)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("({inner})")
            }
            Self::Option(inner) => format!("Option<{}>", inner.slime_name()),
            Self::Result(ok, err) => format!("Result<{}, {}>", ok.slime_name(), err.slime_name()),
            Self::Struct(name) | Self::Enum(name) => name.clone(),
        }
    }

    /// Returns true if an integer literal fits in `self`.
    pub fn contains_int(&self, value: i128) -> bool {
        match (self.int_min(), self.int_max()) {
            (Some(lo), Some(hi)) => value >= lo && value <= hi,
            _ => false,
        }
    }
}

/// Concrete typed value used by examples, random testing, bounded search, shrinking, and solver replay.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Value {
    /// Unit value `()`.
    Unit,
    /// Boolean value.
    Bool(bool),
    /// Exact fixed-width integer value.
    Int {
        /// Whether signed.
        signed: bool,
        /// Exact bit width (`8`, `16`, `32`, or `64`).
        bits: u16,
        /// True mathematical value within `[min, max]` for `(signed, bits)`.
        val: i128,
        /// Original surface was `usize`/`isize` (controls literal suffix in emitted tests).
        is_size: bool,
    },
    /// Slice/vector elements.
    Slice(Vec<Value>),
    /// Huge symbolic slice witness from SMT solver (not materialized in RAM).
    SymbolicSlice {
        /// Symbolic length reported by solver.
        len: u128,
        /// Element type name.
        elem_ty: String,
    },
    /// Tuple elements.
    Tuple(Vec<Value>),
    /// `Option<T>` value.
    Option(Option<Box<Value>>),
    /// `Result<T, E>` value.
    Result(Result<Box<Value>, Box<Value>>),
    /// Struct value with ordered `(field_name, value)` pairs.
    Struct {
        /// Struct name.
        name: String,
        /// Field values in declaration order.
        fields: Vec<(String, Value)>,
    },
    /// Enum value.
    Enum {
        /// Enum name.
        name: String,
        /// Variant name.
        variant: String,
        /// Variant payload values.
        payload: Vec<Value>,
    },
}

impl Value {
    /// Builds a typed integer value after checking range.
    pub fn int(signed: bool, bits: u16, val: i128, is_size: bool) -> Option<Self> {
        let ty = Ty::Int { signed, bits };
        if !ty.contains_int(val) {
            return None;
        }
        Some(Self::Int {
            signed,
            bits,
            val,
            is_size,
        })
    }

    /// Formats a value as a valid, parseable Slime expression literal.
    pub fn to_slime_literal(&self) -> String {
        match self {
            Self::Unit => "()".to_owned(),
            Self::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
            Self::Int {
                signed,
                bits,
                val,
                is_size,
            } => {
                let suffix = if *is_size {
                    if *signed { "isize" } else { "usize" }.to_owned()
                } else {
                    format!("{}{bits}", if *signed { "i" } else { "u" })
                };
                if *signed && *bits == 64 && *val == i64::MIN as i128 {
                    // Slime parses unary `-` after the integer literal, so i64::MIN must avoid overflow.
                    format!("-{}{suffix} - 1{suffix}", i64::MAX)
                } else if *signed && *bits == 32 && *val == i32::MIN as i128 {
                    format!("-{}{suffix} - 1{suffix}", i32::MAX)
                } else {
                    format!("{val}{suffix}")
                }
            }
            Self::Slice(items) => {
                let inner = items
                    .iter()
                    .map(Self::to_slime_literal)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("[{inner}]")
            }
            Self::SymbolicSlice { len, elem_ty } => {
                format!("/* symbolic [{elem_ty}] of len {len} */ []")
            }
            Self::Tuple(items) => {
                let inner = items
                    .iter()
                    .map(Self::to_slime_literal)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("({inner})")
            }
            Self::Option(None) => "None".to_owned(),
            Self::Option(Some(v)) => format!("Some({})", v.to_slime_literal()),
            Self::Result(Ok(v)) => format!("Ok({})", v.to_slime_literal()),
            Self::Result(Err(v)) => format!("Err({})", v.to_slime_literal()),
            Self::Struct { name, fields } => {
                let inner = fields
                    .iter()
                    .map(|(k, v)| format!("{k}: {}", v.to_slime_literal()))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{name} {{ {inner} }}")
            }
            Self::Enum {
                name,
                variant,
                payload,
            } => {
                if payload.is_empty() {
                    format!("{name}.{variant}")
                } else {
                    let inner = payload
                        .iter()
                        .map(Self::to_slime_literal)
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("{name}.{variant}({inner})")
                }
            }
        }
    }

    /// Extracts integer value if `self` is `Value::Int`.
    pub fn as_i128(&self) -> Option<i128> {
        match self {
            Self::Int { val, .. } => Some(*val),
            _ => None,
        }
    }

    /// Extracts boolean value if `self` is `Value::Bool`.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Formats a value briefly for human reports.
    pub fn display_short(&self) -> String {
        self.to_slime_literal()
    }
}

/// Ordered rungs of the C05 verification ladder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LadderStep {
    /// Explicit examples and canonical edge values.
    Example,
    /// Deterministic seeded random / property testing.
    Random,
    /// Exhaustive enumeration of all small cases up to a finite bound.
    BoundedExhaustive,
    /// Unbounded SMT solver proof over all inputs.
    Solver,
}

impl LadderStep {
    /// Stable lowercase identifier for reports and JSON output.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Example => "example",
            Self::Random => "random",
            Self::BoundedExhaustive => "bounded_exhaustive",
            Self::Solver => "solver",
        }
    }
}

impl fmt::Display for LadderStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Per-rung execution status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepStatus {
    /// No failures found on this rung (does not imply full proof unless rung is `Solver`).
    Passed,
    /// Found a confirmed counterexample.
    Failed,
    /// Completed exhaustive check of the finite domain / bound.
    BoundedComplete,
    /// Solver proved every verification condition.
    Proved,
    /// Rung returned unknown/inconclusive.
    Unknown,
    /// Rung hit its wall-clock time limit.
    Timeout,
    /// Required external solver binary was unavailable.
    SolverUnavailable,
    /// Function/contract construct is outside this rung's supported fragment.
    Unsupported,
    /// Rung was skipped (for example disabled or earlier rung failed).
    Skipped,
}

impl StepStatus {
    /// Stable lowercase identifier for reports and JSON output.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::BoundedComplete => "bounded_complete",
            Self::Proved => "proved",
            Self::Unknown => "unknown",
            Self::Timeout => "timeout",
            Self::SolverUnavailable => "solver_unavailable",
            Self::Unsupported => "unsupported",
            Self::Skipped => "skipped",
        }
    }
}

/// Record describing one rung executed on the ladder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepRecord {
    /// Which rung ran.
    pub step: LadderStep,
    /// Outcome of that rung.
    pub status: StepStatus,
    /// Number of inputs checked (0 for pure solver steps or skipped steps).
    pub cases_checked: usize,
    /// Elapsed wall-clock time in milliseconds.
    pub elapsed_ms: u64,
    /// Human-readable detail (bounds, coverage, or reason).
    pub note: String,
}

/// Exact failure class for a confirmed counterexample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    /// An `ensures` postcondition evaluated to `false`.
    PostconditionViolated,
    /// A `requires` or `ensures` expression itself trapped.
    ContractTrap,
    /// Fixed-width arithmetic overflow or signed negation of `MIN`.
    Overflow,
    /// Division or remainder by zero, or `MIN / -1` / `MIN % -1`.
    DivideByZero,
    /// Shift amount `>=` operand bit width.
    ShiftOutOfRange,
    /// Slice/array index `>=` length.
    IndexOutOfBounds,
    /// Explicit `assert` failed.
    AssertionFailed,
    /// `unwrap` on `None` or `Err`.
    UnwrapFailed,
    /// Checked narrowing/sign-changing integer cast out of range.
    CastOverflow,
    /// Loop invariant failed initiation or inductive preservation.
    LoopInvariantViolated,
    /// Loop termination variant failed non-negativity or strict decrease.
    TerminationViolated,
    /// Concrete evaluator exceeded step budget.
    StepLimitExceeded,
    /// Solver reported a model that did not reproduce concretely (internal soundness error).
    InternalSoundnessMismatch,
}

impl FailureKind {
    /// Stable lowercase identifier for reports and JSON output.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PostconditionViolated => "postcondition_violated",
            Self::ContractTrap => "contract_trap",
            Self::Overflow => "overflow",
            Self::DivideByZero => "divide_by_zero",
            Self::ShiftOutOfRange => "shift_out_of_range",
            Self::IndexOutOfBounds => "index_out_of_bounds",
            Self::AssertionFailed => "assertion_failed",
            Self::UnwrapFailed => "unwrap_failed",
            Self::CastOverflow => "cast_overflow",
            Self::LoopInvariantViolated => "loop_invariant_violated",
            Self::TerminationViolated => "termination_violated",
            Self::StepLimitExceeded => "step_limit_exceeded",
            Self::InternalSoundnessMismatch => "internal_soundness_mismatch",
        }
    }
}

/// Final honest verdict returned by the verification ladder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Proved for all inputs matching `requires` by the SMT solver.
    Proved {
        /// True if the conjunction of `requires` clauses is unsatisfiable (vacuous proof warning).
        vacuous_precondition: bool,
        /// True if all loops were proved to terminate (or there were no loops).
        termination_proved: bool,
    },
    /// Real failing witness confirmed by replay and converted to a runnable Slime test.
    Counterexample {
        /// Failure category.
        kind: FailureKind,
        /// Minimized witness arguments `(param_name, value)`.
        witness: Vec<(String, Value)>,
        /// Original witness before shrinking, if minimization changed it.
        minimized_from: Option<Vec<(String, Value)>>,
        /// Whether concrete execution independently confirmed the witness.
        replay_confirmed: bool,
        /// Diagnostic detail.
        detail: String,
        /// Runnable `.slime` regression test source.
        emitted_test: String,
    },
    /// Passed all bounded cases up to `max_bound`, without unbounded solver proof.
    BoundedPass {
        /// Bound applied to bounded exhaustive enumeration.
        max_bound: usize,
        /// Total distinct small inputs checked.
        cases_checked: usize,
    },
    /// Solver returned `unknown` or could not validate a model.
    Unknown {
        /// Explanation.
        reason: String,
    },
    /// Proof exceeded its wall-clock timeout.
    Timeout {
        /// Configured timeout in milliseconds.
        limit_ms: u64,
        /// Explanation.
        reason: String,
    },
    /// Solver binary was not found.
    SolverUnavailable {
        /// Explanation.
        reason: String,
    },
    /// Program or contract uses features outside the sound solver fragment.
    Unsupported {
        /// Explanation.
        reason: String,
    },
}

impl Verdict {
    /// Returns true strictly for a machine-checked `Verdict::Proved`.
    pub fn is_proved(&self) -> bool {
        matches!(self, Self::Proved { .. })
    }

    /// Returns true strictly for a confirmed counterexample.
    pub fn is_counterexample(&self) -> bool {
        matches!(self, Self::Counterexample { .. })
    }

    /// Short stable label for CLI and JSON output.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Proved { .. } => "proved",
            Self::Counterexample { .. } => "counterexample",
            Self::BoundedPass { .. } => "bounded_pass",
            Self::Unknown { .. } => "unknown",
            Self::Timeout { .. } => "timeout",
            Self::SolverUnavailable { .. } => "solver_unavailable",
            Self::Unsupported { .. } => "unsupported",
        }
    }
}

/// Complete verification report for one function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerificationReport {
    /// Function name.
    pub function: String,
    /// Optional source file path.
    pub source_file: Option<String>,
    /// Highest ladder step actually reached.
    pub step_reached: LadderStep,
    /// Final verdict (never claims `Proved` unless `step_reached == LadderStep::Solver`).
    pub verdict: Verdict,
    /// Ordered trace of each rung.
    pub steps: Vec<StepRecord>,
    /// Total elapsed wall-clock time in milliseconds.
    pub total_elapsed_ms: u64,
    /// Generated SMT-LIB2 script when the solver rung ran.
    pub smt_query: Option<String>,
}

impl VerificationReport {
    /// Formats a concise human-readable report.
    pub fn format_human(&self) -> String {
        let mut out = format!(
            "[{}] {} (reached: {}, {} ms)\n",
            self.verdict.as_str().to_uppercase(),
            self.function,
            self.step_reached,
            self.total_elapsed_ms
        );
        for rec in &self.steps {
            out.push_str(&format!(
                "  - {:<18} {:<18} cases={} {}ms{}\n",
                rec.step.as_str(),
                rec.status.as_str(),
                rec.cases_checked,
                rec.elapsed_ms,
                if rec.note.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", rec.note)
                }
            ));
        }
        match &self.verdict {
            Verdict::Proved {
                vacuous_precondition,
                termination_proved,
            } => {
                if *vacuous_precondition {
                    out.push_str("  warning: precondition is unsatisfiable (vacuous proof)\n");
                }
                if !*termination_proved {
                    out.push_str("  note: partial correctness only (termination not proved)\n");
                }
            }
            Verdict::Counterexample {
                kind,
                witness,
                replay_confirmed,
                detail,
                ..
            } => {
                let args = witness
                    .iter()
                    .map(|(k, v)| format!("{k} = {}", v.display_short()))
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push_str(&format!(
                    "  failure: {} (replay_confirmed={replay_confirmed})\n  witness: ({args})\n  detail: {detail}\n",
                    kind.as_str()
                ));
            }
            Verdict::BoundedPass {
                max_bound,
                cases_checked,
            } => {
                out.push_str(&format!(
                    "  bounded pass only: checked {cases_checked} inputs up to bound {max_bound} (NOT proved for all inputs)\n"
                ));
            }
            Verdict::Unknown { reason }
            | Verdict::SolverUnavailable { reason }
            | Verdict::Unsupported { reason } => {
                out.push_str(&format!("  reason: {reason}\n"));
            }
            Verdict::Timeout { limit_ms, reason } => {
                out.push_str(&format!("  timeout ({limit_ms} ms): {reason}\n"));
            }
        }
        out
    }

    /// Serializes the report as stable JSON with zero external dependencies.
    pub fn to_json(&self) -> String {
        let src = self
            .source_file
            .as_deref()
            .map(json_quote)
            .unwrap_or_else(|| "null".to_owned());
        let steps_json = self
            .steps
            .iter()
            .map(|r| {
                format!(
                    "{{\"step\":{},\"status\":{},\"cases_checked\":{},\"elapsed_ms\":{},\"note\":{}}}",
                    json_quote(r.step.as_str()),
                    json_quote(r.status.as_str()),
                    r.cases_checked,
                    r.elapsed_ms,
                    json_quote(&r.note),
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let extra = match &self.verdict {
            Verdict::Proved {
                vacuous_precondition,
                termination_proved,
            } => format!(
                ",\"vacuous_precondition\":{vacuous_precondition},\"termination_proved\":{termination_proved}"
            ),
            Verdict::Counterexample {
                kind,
                witness,
                replay_confirmed,
                detail,
                emitted_test,
                ..
            } => {
                let w = witness
                    .iter()
                    .map(|(k, v)| format!("{{\"name\":{},\"value\":{}}}", json_quote(k), json_quote(&v.to_slime_literal())))
                    .collect::<Vec<_>>()
                    .join(",");
                format!(
                    ",\"failure_kind\":{},\"replay_confirmed\":{replay_confirmed},\"detail\":{},\"witness\":[{w}],\"emitted_test\":{}",
                    json_quote(kind.as_str()),
                    json_quote(detail),
                    json_quote(emitted_test),
                )
            }
            Verdict::BoundedPass {
                max_bound,
                cases_checked,
            } => format!(",\"max_bound\":{max_bound},\"cases_checked\":{cases_checked}"),
            Verdict::Unknown { reason }
            | Verdict::SolverUnavailable { reason }
            | Verdict::Unsupported { reason } => format!(",\"reason\":{}", json_quote(reason)),
            Verdict::Timeout { limit_ms, reason } => {
                format!(",\"limit_ms\":{limit_ms},\"reason\":{}", json_quote(reason))
            }
        };
        format!(
            "{{\"function\":{},\"source_file\":{src},\"step_reached\":{},\"verdict\":{},\"total_elapsed_ms\":{},\"steps\":[{steps_json}]{extra}}}",
            json_quote(&self.function),
            json_quote(self.step_reached.as_str()),
            json_quote(self.verdict.as_str()),
            self.total_elapsed_ms,
        )
    }
}

fn json_quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
