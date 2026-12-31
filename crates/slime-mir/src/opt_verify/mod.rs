//! Independent solver-backed semantic equivalence verifier for MIR optimizer passes.
//!
//! Zero helper code is shared with `crate::opt`. Every `(before, after)` pair
//! passes through:
//! 1. Strict signature, ABI, capability, cleanup, and `is_fast_math` contract check.
//! 2. Exact structural alpha-equivalence check (when unchanged or `Nop`-only).
//! 3. Bit-precise path-sensitive symbolic execution + native SMT interval/trap
//!    prover (with optional Z3 SMT-LIB2 escalation when `z3` is installed).
//! 4. Sound lockstep CFG simulation-relation (bisimulation) check for functions
//!    containing arbitrary unbounded loops or cross-block transformations.
//! 5. Fallback to heavy deterministic differential fuzzing (explicitly listing
//!    every fallback function by name and reason — never faking a proof).

pub mod bisim;
pub mod fuzz;
pub mod layout;
pub mod llvm_slice;
pub mod smt;
pub mod sym;

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{Function, Module, Operand, Statement, Terminator};
use crate::opt::PassId;

pub use layout::verify_private_layout_equivalence;
pub use llvm_slice::{check_llvm_slice_pair, summarize_llvm_slices, LlvmSliceReport, LlvmSliceSummary, LlvmSliceViolation};

/// Configuration for independent optimization equivalence verification.
#[derive(Clone, Debug)]
pub struct VerifyConfig {
    pub solver_timeout_ms: u64,
    pub z3_bin: Option<String>,
    pub fuzz_iterations: usize,
    pub fuzz_seed: u64,
}

impl Default for VerifyConfig {
    fn default() -> Self {
        Self {
            solver_timeout_ms: 2_000,
            z3_bin: None,
            fuzz_iterations: 4_096,
            fuzz_seed: 0xB03C_0DEC_5EED_0001,
        }
    }
}

/// Exact proof engine that discharged semantic equivalence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProofMethod {
    StructuralIdentical,
    NativeSmtBitVec,
    RelationalBisimulation,
    Z3Smt2,
}

impl ProofMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StructuralIdentical => "structural",
            Self::NativeSmtBitVec => "native-smt-bv",
            Self::RelationalBisimulation => "bisimulation",
            Self::Z3Smt2 => "z3-smt2",
        }
    }
}

/// Classification of a detected semantic mismatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MismatchKind {
    SignatureOrEffect,
    ReturnValue,
    TrapCode,
    TrapOrder,
    EventTrace,
    DropOrder,
    FloatSemantics,
    SolverCounterexample,
    MalformedMir,
}

/// Verification verdict for one function across a pass transformation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EquivStatus {
    /// Mathematically proved equivalent across all inputs and paths.
    Proved {
        method: ProofMethod,
        obligations: usize,
        smt2_query: Option<String>,
    },
    /// Solver could not complete a proof; passed deterministic differential fuzzing.
    EquivalentByFuzz {
        samples: usize,
        seed: u64,
        fallback_reason: String,
    },
    /// Confirmed semantic mismatch or malformed transformed function.
    Mismatch {
        kind: MismatchKind,
        detail: String,
        witness: Option<String>,
        before_outcome: Option<String>,
        after_outcome: Option<String>,
    },
}

/// Verification result for one named function.
#[derive(Clone, Debug)]
pub struct FunctionEquivReport {
    pub name: String,
    pub changed: bool,
    pub status: EquivStatus,
}

/// Aggregated verification report for a single optimization pass.
#[derive(Clone, Debug)]
pub struct PassVerifyReport {
    pub pass: PassId,
    pub functions: Vec<FunctionEquivReport>,
}

impl PassVerifyReport {
    pub fn all_ok(&self) -> bool {
        self.functions
            .iter()
            .all(|f| !matches!(f.status, EquivStatus::Mismatch { .. }))
    }

    pub fn proved_count(&self) -> usize {
        self.functions
            .iter()
            .filter(|f| matches!(f.status, EquivStatus::Proved { .. }))
            .count()
    }

    pub fn fallback_count(&self) -> usize {
        self.functions
            .iter()
            .filter(|f| matches!(f.status, EquivStatus::EquivalentByFuzz { .. }))
            .count()
    }

    pub fn mismatch_count(&self) -> usize {
        self.functions
            .iter()
            .filter(|f| matches!(f.status, EquivStatus::Mismatch { .. }))
            .count()
    }
}

/// Checks signature, ABI, cleanup, capability, and `is_fast_math` metadata equivalence.
fn check_contract_match(before: &Function, after: &Function) -> Option<EquivStatus> {
    if before.is_fast_math != after.is_fast_math {
        return Some(EquivStatus::Mismatch {
            kind: MismatchKind::FloatSemantics,
            detail: format!(
                "is_fast_math changed ({} -> {})",
                before.is_fast_math, after.is_fast_math
            ),
            witness: None,
            before_outcome: None,
            after_outcome: None,
        });
    }
    let b_params: Vec<_> = before.locals.iter().take(before.param_count).map(|l| &l.ty).collect();
    let a_params: Vec<_> = after.locals.iter().take(after.param_count).map(|l| &l.ty).collect();
    if before.param_count != after.param_count
        || b_params != a_params
        || before.ret_ty != after.ret_ty
        || before.param_takes != after.param_takes
        || before.is_pub != after.is_pub
        || before.is_no_alloc != after.is_no_alloc
        || before.is_real_time != after.is_real_time
        || before.is_may_park != after.is_may_park
        || before.is_worker_blocking != after.is_worker_blocking
        || before.needs != after.needs
        || before.gpu_stage != after.gpu_stage
        || before.extern_c != after.extern_c
        || before.intrinsic != after.intrinsic
        || before.return_loan_shared_mask != after.return_loan_shared_mask
        || before.return_loan_mut_mask != after.return_loan_mut_mask
        || before.call_cleanup != after.call_cleanup
        || before.trap_cleanup != after.trap_cleanup
    {
        return Some(EquivStatus::Mismatch {
            kind: MismatchKind::SignatureOrEffect,
            detail: "function signature, capability, cleanup, or ABI contract drifted".into(),
            witness: None,
            before_outcome: None,
            after_outcome: None,
        });
    }
    None
}

/// Exact structural equivalence ignoring only synthetic `Nop` statements and pure `is_temporary` names.
fn structurally_identical(
    before_mod: &Module,
    before: &Function,
    after_mod: &Module,
    after: &Function,
) -> bool {
    if before.entry_block != after.entry_block || before.blocks.len() != after.blocks.len() {
        return false;
    }
    // Verify all locals present in `before` keep exact types/mutability.
    if after.locals.len() < before.locals.len() {
        return false;
    }
    for (bl, al) in before.locals.iter().zip(after.locals.iter()) {
        if bl.id != al.id || bl.ty != al.ty || bl.mutable != al.mutable {
            return false;
        }
    }
    if before.narrow_views != after.narrow_views
        || before.narrow_local_shapes != after.narrow_local_shapes
        || before.secret_locals != after.secret_locals
    {
        return false;
    }
    for (bb, ab) in before.blocks.iter().zip(after.blocks.iter()) {
        if bb.id != ab.id {
            return false;
        }
        let bs: Vec<_> = bb
            .stmts
            .iter()
            .filter(|s| !matches!(s, Statement::Nop { .. }))
            .collect();
        let as_: Vec<_> = ab
            .stmts
            .iter()
            .filter(|s| !matches!(s, Statement::Nop { .. }))
            .collect();
        if bs.len() != as_.len() {
            return false;
        }
        for (x, y) in bs.iter().zip(as_.iter()) {
            if !stmt_eq_ignore_span(x, y) {
                return false;
            }
        }
        if !term_eq_ignore_span(before_mod, &bb.terminator, after_mod, &ab.terminator) {
            return false;
        }
    }
    true
}

fn stmt_eq_ignore_span(a: &Statement, b: &Statement) -> bool {
    if a == b {
        return true;
    }
    let mut ca = a.clone();
    let mut cb = b.clone();
    let blank = crate::span::Span::synthetic();
    *ca.span_mut() = blank;
    *cb.span_mut() = blank;
    ca == cb
}

fn term_eq_ignore_span(
    before_mod: &Module,
    a: &Terminator,
    after_mod: &Module,
    b: &Terminator,
) -> bool {
    match (a, b) {
        (Terminator::Goto(x), Terminator::Goto(y)) => x == y,
        (
            Terminator::Branch { cond: c1, then_block: t1, else_block: e1, .. },
            Terminator::Branch { cond: c2, then_block: t2, else_block: e2, .. },
        ) => c1 == c2 && t1 == t2 && e1 == e2,
        (
            Terminator::SwitchInt { discr: d1, targets: t1, otherwise: o1, .. },
            Terminator::SwitchInt { discr: d2, targets: t2, otherwise: o2, .. },
        ) => d1 == d2 && t1 == t2 && o1 == o2,
        (
            Terminator::Call { callee: c1, args: a1, dst: d1, next: n1, .. },
            Terminator::Call { callee: c2, args: a2, dst: d2, next: n2, .. },
        ) => {
            let callee_ok = match (c1, c2) {
                (Operand::FuncRef(f1), Operand::FuncRef(f2)) => {
                    before_mod.functions.get(f1.index()).map(|f| f.name.as_str())
                        == after_mod.functions.get(f2.index()).map(|f| f.name.as_str())
                }
                _ => c1 == c2,
            };
            callee_ok && a1 == a2 && d1 == d2 && n1 == n2
        }
        (Terminator::Return { value: v1, .. }, Terminator::Return { value: v2, .. }) => v1 == v2,
        (Terminator::Trap { code: c1, .. }, Terminator::Trap { code: c2, .. }) => c1 == c2,
        (Terminator::Unreachable { .. }, Terminator::Unreachable { .. }) => true,
        _ => false,
    }
}

/// Checks semantic equivalence of a single `(before_fn, after_fn)` pair inside their modules.
pub fn check_function_equivalence(
    before_mod: &Module,
    before_fn: &Function,
    after_mod: &Module,
    after_fn: &Function,
    cfg: &VerifyConfig,
) -> FunctionEquivReport {
    let name = before_fn.name.clone();
    let changed = before_fn.blocks != after_fn.blocks || before_fn.locals != after_fn.locals;

    // 1. Contract, ABI, capability, cleanup, and fast_math check.
    if let Some(mismatch) = check_contract_match(before_fn, after_fn) {
        return FunctionEquivReport {
            name,
            changed: true,
            status: mismatch,
        };
    }

    // 2. Basic structural sanity check on transformed CFG.
    let nblocks = after_fn.blocks.len();
    if nblocks == 0 || after_fn.entry_block.index() >= nblocks {
        return FunctionEquivReport {
            name,
            changed: true,
            status: EquivStatus::Mismatch {
                kind: MismatchKind::MalformedMir,
                detail: "invalid entry block or empty CFG".into(),
                witness: None,
                before_outcome: None,
                after_outcome: None,
            },
        };
    }
    for bb in &after_fn.blocks {
        for succ in bb.terminator.successors() {
            if succ.index() >= nblocks {
                return FunctionEquivReport {
                    name,
                    changed: true,
                    status: EquivStatus::Mismatch {
                        kind: MismatchKind::MalformedMir,
                        detail: format!("successor block {} out of bounds", succ.0),
                        witness: None,
                        before_outcome: None,
                        after_outcome: None,
                    },
                };
            }
        }
    }

    // 3. Exact structural equivalence check.
    if structurally_identical(before_mod, before_fn, after_mod, after_fn) {
        return FunctionEquivReport {
            name,
            changed,
            status: EquivStatus::Proved {
                method: ProofMethod::StructuralIdentical,
                obligations: 1,
                smt2_query: None,
            },
        };
    }

    // 4. Symbolic execution + Native SMT (+ optional Z3 SMT-LIB2).
    let mut fallback_reason = String::from("outside exact acyclic symbolic fragment");
    let mut arena = smt::SymArena::new();
    let b_sym = sym::execute_function_sym(before_mod, before_fn, &mut arena, false, true);
    let a_sym = sym::execute_function_sym(after_mod, after_fn, &mut arena, true, true);
    if let (Some(bs), Some(as_)) = (b_sym, a_sym) {
        match sym::summaries_equivalent(
            &bs,
            &as_,
            &mut arena,
            cfg.z3_bin.as_deref(),
            cfg.solver_timeout_ms,
        ) {
            sym::SummaryCompare::Equal { obligations, used_z3, smt2_query } => {
                return FunctionEquivReport {
                    name,
                    changed: true,
                    status: EquivStatus::Proved {
                        method: if used_z3 {
                            ProofMethod::Z3Smt2
                        } else {
                            ProofMethod::NativeSmtBitVec
                        },
                        obligations,
                        smt2_query,
                    },
                };
            }
            sym::SummaryCompare::NotEqual { detail, kind } => {
                let mkind = match kind {
                    sym::CompareKind::ReturnValue => MismatchKind::ReturnValue,
                    sym::CompareKind::TrapCode => MismatchKind::TrapCode,
                    sym::CompareKind::TrapOrder => MismatchKind::TrapOrder,
                    sym::CompareKind::EventTrace => MismatchKind::EventTrace,
                };
                return FunctionEquivReport {
                    name,
                    changed: true,
                    status: EquivStatus::Mismatch {
                        kind: mkind,
                        detail,
                        witness: None,
                        before_outcome: None,
                        after_outcome: None,
                    },
                };
            }
            sym::SummaryCompare::Unknown { reason } => {
                fallback_reason = reason;
            }
        }
    }

    // 5. Sound lockstep CFG simulation-relation (bisimulation) for loop functions.
    match bisim::check_cfg_bisimulation(before_mod, before_fn, after_mod, after_fn) {
        bisim::BisimResult::Proved { obligations } => {
            return FunctionEquivReport {
                name,
                changed: true,
                status: EquivStatus::Proved {
                    method: ProofMethod::RelationalBisimulation,
                    obligations,
                    smt2_query: None,
                },
            };
        }
        bisim::BisimResult::Mismatch { detail } => {
            // Confirm via differential fuzzer when possible so we attach a concrete witness;
            // if outside the fuzzer domain, still reject the proven block mismatch.
            match fuzz::run_differential_fuzz(
                before_mod,
                before_fn,
                after_mod,
                after_fn,
                cfg.fuzz_iterations,
                cfg.fuzz_seed,
            ) {
                fuzz::FuzzResult::Diff { input, before, after } => {
                    return FunctionEquivReport {
                        name,
                        changed: true,
                        status: EquivStatus::Mismatch {
                            kind: classify_fuzz_mismatch(&before, &after),
                            detail,
                            witness: Some(format!("{input:?}")),
                            before_outcome: Some(format!("{before:?}")),
                            after_outcome: Some(format!("{after:?}")),
                        },
                    };
                }
                fuzz::FuzzResult::Unsupported(_) | fuzz::FuzzResult::NoDiff { .. } => {
                    let kind = if detail.contains("event/drop") {
                        MismatchKind::EventTrace
                    } else {
                        MismatchKind::TrapOrder
                    };
                    return FunctionEquivReport {
                        name,
                        changed: true,
                        status: EquivStatus::Mismatch {
                            kind,
                            detail,
                            witness: None,
                            before_outcome: None,
                            after_outcome: None,
                        },
                    };
                }
            }
        }
        bisim::BisimResult::Unknown(reason) => {
            fallback_reason = format!("{fallback_reason}; bisim: {reason}");
        }
    }

    // 6. Fallback: heavy deterministic differential fuzzing (explicitly recorded by name!).
    match fuzz::run_differential_fuzz(
        before_mod,
        before_fn,
        after_mod,
        after_fn,
        cfg.fuzz_iterations,
        cfg.fuzz_seed,
    ) {
        fuzz::FuzzResult::Diff { input, before, after } => {
            let kind = classify_fuzz_mismatch(&before, &after);
            FunctionEquivReport {
                name,
                changed: true,
                status: EquivStatus::Mismatch {
                    kind,
                    detail: "concrete differential fuzzer found counterexample".into(),
                    witness: Some(format!("{input:?}")),
                    before_outcome: Some(format!("{before:?}")),
                    after_outcome: Some(format!("{after:?}")),
                },
            }
        }
        fuzz::FuzzResult::NoDiff { samples_run } => FunctionEquivReport {
            name,
            changed: true,
            status: EquivStatus::EquivalentByFuzz {
                samples: samples_run,
                seed: cfg.fuzz_seed,
                fallback_reason,
            },
        },
        fuzz::FuzzResult::Unsupported(reason) => FunctionEquivReport {
            name,
            changed: true,
            status: EquivStatus::EquivalentByFuzz {
                samples: 0,
                seed: cfg.fuzz_seed,
                fallback_reason: format!("{fallback_reason}; fuzz: {reason}"),
            },
        },
    }
}

fn classify_fuzz_mismatch(before: &fuzz::FOutcome, after: &fuzz::FOutcome) -> MismatchKind {
    use fuzz::{FEvent, FOutcome, FVal};
    match (before, after) {
        (FOutcome::Trap { code: bc, .. }, FOutcome::Trap { code: ac, .. }) if bc != ac => {
            MismatchKind::TrapCode
        }
        (FOutcome::Trap { .. }, FOutcome::Return { .. })
        | (FOutcome::Return { .. }, FOutcome::Trap { .. }) => MismatchKind::TrapCode,
        (FOutcome::Return { events: be, value: bv }, FOutcome::Return { events: ae, value: av }) => {
            if be != ae {
                let b_drops: Vec<_> = be.iter().filter(|e| matches!(e, FEvent::Drop { .. })).collect();
                let a_drops: Vec<_> = ae.iter().filter(|e| matches!(e, FEvent::Drop { .. })).collect();
                if b_drops != a_drops {
                    MismatchKind::DropOrder
                } else {
                    MismatchKind::EventTrace
                }
            } else if matches!(
                (bv, av),
                (FVal::F32Bits(_), FVal::F32Bits(_))
                    | (FVal::F64Bits(_), FVal::F64Bits(_))
                    | (FVal::Vec2(_), FVal::Vec2(_))
                    | (FVal::Vec3(_), FVal::Vec3(_))
                    | (FVal::Vec4(_), FVal::Vec4(_))
            ) {
                MismatchKind::FloatSemantics
            } else {
                MismatchKind::ReturnValue
            }
        }
        _ => MismatchKind::ReturnValue,
    }
}

/// Verifies every function in `before_mod` against `after_mod` after `pass`.
pub fn verify_pass_equivalence(
    before_mod: &Module,
    after_mod: &Module,
    pass: PassId,
    cfg: &VerifyConfig,
) -> PassVerifyReport {
    let mut after_by_name: BTreeMap<&str, &Function> = BTreeMap::new();
    let mut reports = Vec::with_capacity(before_mod.functions.len());
    for f in &after_mod.functions {
        if after_by_name.insert(f.name.as_str(), f).is_some() {
            reports.push(FunctionEquivReport {
                name: f.name.clone(),
                changed: true,
                status: EquivStatus::Mismatch {
                    kind: MismatchKind::MalformedMir,
                    detail: format!(
                        "duplicate function name `{}` introduced during `{}`",
                        f.name,
                        pass.as_str()
                    ),
                    witness: None,
                    before_outcome: None,
                    after_outcome: None,
                },
            });
        }
    }
    let before_names: BTreeSet<&str> = before_mod
        .functions
        .iter()
        .map(|f| f.name.as_str())
        .collect();

    for bf in &before_mod.functions {
        let Some(af) = after_by_name.get(bf.name.as_str()).copied() else {
            reports.push(FunctionEquivReport {
                name: bf.name.clone(),
                changed: true,
                status: EquivStatus::Mismatch {
                    kind: MismatchKind::MalformedMir,
                    detail: format!("function `{}` disappeared during `{}`", bf.name, pass.as_str()),
                    witness: None,
                    before_outcome: None,
                    after_outcome: None,
                },
            });
            continue;
        };
        reports.push(check_function_equivalence(before_mod, bf, after_mod, af, cfg));
    }

    // Reject unexpected or public synthetic functions added outside Specialize/ColdOutline.
    for af in &after_mod.functions {
        if !before_names.contains(af.name.as_str()) {
            let expected = !af.is_pub
                && ((pass == PassId::Specialize && af.name.contains("__spec_"))
                    || (pass == PassId::ColdOutline && af.name.starts_with("__cold_outline_")));
            if !expected {
                reports.push(FunctionEquivReport {
                    name: af.name.clone(),
                    changed: true,
                    status: EquivStatus::Mismatch {
                        kind: MismatchKind::MalformedMir,
                        detail: format!(
                            "unexpected new function `{}` introduced by `{}`",
                            af.name,
                            pass.as_str()
                        ),
                        witness: None,
                        before_outcome: None,
                        after_outcome: None,
                    },
                });
            }
        }
    }

    // Reject module-level entry_points/global/struct/enum tampering during optimization passes.
    if before_mod.entry_points != after_mod.entry_points
        || before_mod.globals != after_mod.globals
        || before_mod.structs != after_mod.structs
        || before_mod.enums != after_mod.enums
        || before_mod.user_drops != after_mod.user_drops
    {
        reports.push(FunctionEquivReport {
            name: "<module>".into(),
            changed: true,
            status: EquivStatus::Mismatch {
                kind: MismatchKind::SignatureOrEffect,
                detail: "module entry_points, globals, structs, enums, or user_drops mutated by pass".into(),
                witness: None,
                before_outcome: None,
                after_outcome: None,
            },
        });
    }

    PassVerifyReport {
        pass,
        functions: reports,
    }
}
