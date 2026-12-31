//! Automatic differentiation (forward JVP and reverse VJP/grad) over typed Slime MIR.
//!
//! Operates directly on verified `Module`/`Function` CFG IR with:
//! - Effect-based safety gating via [`crate::semantics::infer_mir_contracts`] and [`crate::ops::table`].
//! - Forward-mode JVP (`forward`) and reverse-mode VJP/grad (`reverse`) through loops,
//!   branches, `SwitchInt`, structs, tuples, arrays, vectors, matrices, references, slices,
//!   immutable `ColumnsView` projections, and non-recursive direct calls.
//! - Memory-budgeted checkpointing vs recomputation (`budget`) using online Revolve-style
//!   checkpoint compaction and fixed-size typed window arrays under [`MemoryBudget::Bytes`].
//! - Strict IEEE-754 derivative rules (`derivatives`), rejecting `@fast_math` by default.

pub mod budget;
pub mod cfg;
pub mod derivatives;
pub mod effects;
pub mod forward;
pub mod reverse;
pub mod types;

use std::fmt;

use crate::ir::Module;
use crate::span::Span;
use crate::types::{FuncId, Type};

pub use budget::{revolve_split, CheckpointPlan, LoopStrategy};
pub use effects::{analyze_differentiability, ActivitySummary, DiffPlan};
pub use types::{TangentMap, TangentStructLayout};

/// Differentiation direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiffMode {
    /// Forward-mode Jacobian-Vector Product (JVP).
    Forward,
    /// Reverse-mode Vector-Jacobian Product (VJP) taking an explicit output cotangent seed.
    Reverse,
    /// Reverse-mode gradient specialized for scalar (`f32`/`f64`) return values (seed = `1.0`).
    ReverseGrad,
}

/// Memory budget controlling whether reverse mode stores all intermediates or checkpoints/recomputes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MemoryBudget {
    /// Store all overwritten non-linear primal values and branch tags directly in typed tapes.
    Unlimited,
    /// Bound tape and checkpoint storage in bytes. This covers operands and
    /// branch tags retained for the reverse pass, replay snapshots, iteration
    /// frames and buffers. Primal and adjoint locals and loop counters are
    /// separate working storage.
    Bytes(usize),
}

/// Configuration for differentiating a MIR function.
#[derive(Clone, Debug)]
pub struct AutodiffOptions {
    /// Forward JVP, reverse VJP, or scalar reverse gradient.
    pub mode: DiffMode,
    /// Memory budget for reverse-mode taping and checkpointing.
    pub memory_budget: MemoryBudget,
    /// Indices of parameters to differentiate with respect to (`None` = all differentiable params).
    pub active_params: Option<Vec<usize>>,
    /// Allow piecewise-differentiable ops (`abs`, `min`, `max`, `floor`, `ceil`, `round`, float->int).
    pub allow_piecewise: bool,
    /// Reject `@fast_math` functions to preserve strict IEEE-754 determinism.
    pub strict_ieee: bool,
    /// Optional explicit name for the generated function.
    pub generated_name: Option<String>,
}

impl Default for AutodiffOptions {
    fn default() -> Self {
        Self {
            mode: DiffMode::ReverseGrad,
            memory_budget: MemoryBudget::Unlimited,
            active_params: None,
            allow_piecewise: true,
            strict_ieee: true,
            generated_name: None,
        }
    }
}

/// Structured error returned when a function cannot be safely or legally differentiated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutodiffError {
    /// Stable diagnostic code (`E_AD_*`).
    pub code: &'static str,
    /// Human-readable reason explaining the rejection.
    pub message: String,
    /// Function name where the rejection occurred.
    pub func: String,
    /// Exact source span associated with the rejected construct.
    pub span: Span,
}

impl AutodiffError {
    pub(crate) fn new(
        code: &'static str,
        message: impl Into<String>,
        func: impl Into<String>,
        span: Span,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            func: func.into(),
            span,
        }
    }

    /// Converts this error into a standard [`crate::span::MirDiagnostic`].
    pub fn to_diagnostic(&self) -> crate::span::MirDiagnostic {
        crate::span::MirDiagnostic::error(self.code, self.message.clone(), self.span)
            .with_func(self.func.clone())
    }
}

impl fmt::Display for AutodiffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} in `{}` at {}: {}", self.code, self.func, self.span, self.message)
    }
}

impl std::error::Error for AutodiffError {}

/// Transparent accounting of what a differentiation pass stored, recomputed, and checkpointed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutodiffStats {
    pub mode: DiffMode,
    pub memory_budget: MemoryBudget,
    /// Estimated peak tape/checkpoint bytes (exact for fixed arrays; per-iter frame size for unbounded loops).
    pub estimated_tape_bytes: usize,
    /// Number of checkpoint slots allocated for bounded-memory loops (0 when unlimited/acyclic).
    pub checkpoint_slots: usize,
    /// Window capacity in iterations for bounded-memory loops (0 when unlimited/acyclic).
    pub window_iters: usize,
    /// Number of loops transformed with online checkpointing + recomputation.
    pub checkpointed_loops: usize,
    /// Number of loops transformed with full tape storage.
    pub taped_loops: usize,
    /// Number of pure intermediate locals recomputed instead of stored under a tight budget.
    pub recomputed_locals: usize,
    /// Number of primal values saved for reverse-mode adjoint evaluation.
    pub stored_values: usize,
    /// Active source parameter indices differentiated.
    pub active_params: Vec<usize>,
    /// True if the original function body had zero heap/tape allocation in the generated derivative.
    pub tape_is_stack_only: bool,
}

/// Output of transforming a MIR function for differentiation.
#[derive(Clone, Debug)]
pub struct AutodiffReport {
    /// ID of the newly added differentiated function inside `module`.
    pub func_id: FuncId,
    /// Name of the newly added differentiated function.
    pub func_name: String,
    /// Original primal function ID.
    pub primal_func_id: FuncId,
    /// Tangent/cotangent type corresponding to the primal return type.
    pub ret_diff_ty: Option<Type>,
    /// Exact parameter/tape/checkpoint accounting.
    pub stats: AutodiffStats,
}

/// Differentiates `func_id` inside `module` according to `options` and appends the transformed
/// function (plus any needed shadow tangent structs / tape element types) to `module`.
pub fn differentiate_function(
    module: &mut Module,
    func_id: FuncId,
    options: &AutodiffOptions,
) -> Result<AutodiffReport, AutodiffError> {
    let plan = analyze_differentiability(module, func_id, options)?;
    match options.mode {
        DiffMode::Forward => forward::build_forward_jvp(module, func_id, options, &plan),
        DiffMode::Reverse | DiffMode::ReverseGrad => {
            reverse::build_reverse(module, func_id, options, &plan)
        }
    }
}

/// Convenience wrapper looking up a function by name in `module`.
pub fn differentiate_module_fn(
    module: &mut Module,
    name: &str,
    options: &AutodiffOptions,
) -> Result<AutodiffReport, AutodiffError> {
    let func_id = module
        .func_by_name(name)
        .map(|f| f.id)
        .ok_or_else(|| AutodiffError::new("E_AD_MISSING_FUNCTION", format!("function `{name}` not found"), name, Span::synthetic()))?;
    differentiate_function(module, func_id, options)
}

/// Builds a forward-mode JVP function `f_fwd(x..., dx...) -> (y, dy)`.
pub fn build_forward_jvp(
    module: &mut Module,
    func_id: FuncId,
    options: &AutodiffOptions,
) -> Result<AutodiffReport, AutodiffError> {
    let mut opts = options.clone();
    opts.mode = DiffMode::Forward;
    differentiate_function(module, func_id, &opts)
}

/// Builds a reverse-mode VJP function `f_vjp(x..., seed_y, adj_refs...) -> (y, grads)`.
pub fn build_reverse_vjp(
    module: &mut Module,
    func_id: FuncId,
    options: &AutodiffOptions,
) -> Result<AutodiffReport, AutodiffError> {
    let mut opts = options.clone();
    opts.mode = DiffMode::Reverse;
    differentiate_function(module, func_id, &opts)
}

/// Builds a reverse-mode scalar gradient function `f_grad(x..., adj_refs...) -> (y, grads)`.
pub fn build_reverse_grad(
    module: &mut Module,
    func_id: FuncId,
    options: &AutodiffOptions,
) -> Result<AutodiffReport, AutodiffError> {
    let mut opts = options.clone();
    opts.mode = DiffMode::ReverseGrad;
    differentiate_function(module, func_id, &opts)
}
