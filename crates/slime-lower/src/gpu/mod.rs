//! Lowers checked Slime `@gpu(vertex|fragment|compute)` entry points, pure helper functions,
//! shared `@copy` structs, `@uniform`/`@storage` bindings, and SoA vertex column views into
//! [`slime_gpu::GpuModule`].

mod range;
mod values;
mod pointwise;
pub(crate) mod entry;
pub(crate) mod helpers;
use helpers::*;
use std::collections::{HashMap, HashSet};

use slime_check::{CheckResult, FloatTy, IntTy, Ty, VecElem};
use slime_diagnostics::{Diagnostic, Span};
use slime_gpu::{
    GpuAddressSpace, GpuBarrier, GpuBinaryOp, GpuBuiltin, GpuExpr, GpuFuncId, GpuFunction, GpuGlobalId,
    GpuGlobalVar, GpuIoBinding, GpuLiteral, GpuMathFn, GpuModule, GpuParam, GpuPlace, GpuPlaceProj,
    GpuPlaceRoot, GpuReturn, GpuScalar, GpuSoaVertexColumn, GpuSpan, GpuStage, GpuStmt, GpuStructDef,
    GpuStructField, GpuStructId, GpuTextureKind, GpuSampleMode, GpuType, GpuUnaryOp, GpuVecSize,
};
use slime_hir::{
    BuiltinSym, DefId, GpuResource, GpuStage as HirGpuStage, HirBlock, HirExpr, HirExprKind, HirFn, HirId,
    HirModule, HirPatternKind, HirStmt, HirStmtKind, HirType, HirTypeKind, LocalId, Resolution,
    StorageAccess,
};
use slime_syntax::ast::{AssignOp, BinaryOp, Literal, UnaryOp};

/// Lightweight summary of a lowered `@gpu` entry point for editor code lenses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuEntrySummary {
    /// Entry-point function name.
    pub name: String,
    /// Stage label (`"vertex"`, `"fragment"`, or `"compute"`).
    pub stage: &'static str,
    /// Number of referenced SoA vertex/table columns.
    pub used_columns: usize,
    /// Number of pruned (unreferenced) SoA vertex/table columns.
    pub pruned_columns: usize,
}

/// Computes lightweight per-entry GPU column-pruning summaries without invoking Naga emission.
pub fn summarize_gpu_entries(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
) -> Vec<GpuEntrySummary> {
    let Ok(gpu) = lower_to_gpu(name, hir, check) else {
        return Vec::new();
    };
    let used = gpu
        .soa_vertex_columns
        .iter()
        .filter(|c| c.referenced)
        .count();
    let pruned = gpu
        .soa_vertex_columns
        .iter()
        .filter(|c| !c.referenced)
        .count();
    gpu.functions
        .iter()
        .filter_map(|f| {
            let stage = match f.stage? {
                GpuStage::Vertex => "vertex",
                GpuStage::Fragment => "fragment",
                GpuStage::Compute => "compute",
            };
            let (u, p) = if f.stage == Some(GpuStage::Vertex) {
                (used, pruned)
            } else {
                (0, 0)
            };
            Some(GpuEntrySummary {
                name: f.name.clone(),
                stage,
                used_columns: u,
                pruned_columns: p,
            })
        })
        .collect()
}

/// Lowers every `@gpu(vertex|fragment|compute)` entry point and its transitively referenced
/// helpers and `@copy` structs into a [`GpuModule`] ready for `slime_gpu::compile_gpu_module`.
pub fn lower_to_gpu(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
) -> Result<GpuModule, Vec<Diagnostic>> {
    let mut lower = GpuLowerer {
        hir,
        check,
        module: GpuModule::new(name),
        struct_map: HashMap::new(),
        func_map: HashMap::new(),
        storage_func_map: HashMap::new(),
        generic_func_map: HashMap::new(),
        type_args: Vec::new(),
        trait_self_override: None,
        global_by_param: HashMap::new(),
        diagnostics: Vec::new(),
        next_binding: 0,
        reserved_bindings: hir.fns.values().flat_map(|f| f.params.iter().filter_map(|p| p.attrs.binding)).collect(),
        soa_seen: HashSet::new(),
    };

    // Resolve explicit resources first so synthesized map buffers cannot change their slots.
    let target_ctx = hir.target_context.clone().unwrap_or_else(|| {
        slime_syntax::targets::TargetContext::for_pointer_width(matches!(
            check.pointer_width,
            slime_check::PointerWidth::W32
        ))
    });
    let mut entries = hir.fns.values()
        .filter(|f| {
            (f.attrs.gpu_stage.is_some() || f.attrs.is_cpu_gpu)
                && match f.attrs.when_cond.as_ref() {
                    Some(c) => {
                        let ctx = hir.target_context_for_file(f.span.file).unwrap_or(&target_ctx);
                        c.eval(ctx)
                    }
                    None => true,
                }
        })
        .map(|f| {
            let pointwise = f.attrs.gpu_stage.is_none() && f.ret.as_ref().is_some_and(|ret|
                !matches!(&ret.kind, HirTypeKind::Tuple(fields) if fields.is_empty()));
            (pointwise, f)
        })
        .collect::<Vec<_>>();
    entries.sort_unstable_by_key(|(pointwise, f)| (*pointwise, f.def_id));
    for (pointwise, f) in entries {
        if pointwise {
            lower.lower_pointwise_entry(f);
        } else {
            lower.lower_gpu_entry(f);
        }
    }

    if !lower.diagnostics.is_empty() {
        return Err(lower.diagnostics);
    }
    // All consumers, including single-file and package checks, must see
    // the same structural, stage, binding and uniformity errors before emit.
    if let Err(err) = slime_gpu::validate_gpu_module(&lower.module, &slime_gpu::BackendLimits::default()) {
        let fallback = hir.fns.values()
            .find(|f| err.context.as_deref() == Some(f.name.as_str()))
            .map(|f| f.span);
        return Err(vec![gpu_diagnostic(err, fallback)]);
    }
    Ok(lower.module)
}

/// Preserve the source span and stable diagnostic code across GPU passes.
pub fn gpu_diagnostic(err: slime_gpu::GpuError, fallback: Option<Span>) -> Diagnostic {
    use slime_gpu::GpuErrorKind;
    let code = err.code().unwrap_or("E_GPU_VALIDATION");
    let span = err.span
        .map(|s| Span::new(slime_diagnostics::FileId(s.file), s.start, s.end))
        .or(fallback);
    let mut diagnostic = Diagnostic::error(err.message.clone()).with_code(code);
    if let Some(span) = span {
        let label = match err.kind {
            GpuErrorKind::DivergentBarrier => "barrier executed in non-uniform control flow",
            GpuErrorKind::DivergentDerivative => "derivative or implicit-LOD sample executed in non-uniform control flow",
            GpuErrorKind::DataRace => "unsynchronized shared-memory or non-atomic storage data race",
            GpuErrorKind::Unsupported => "unsupported GPU backend or capability",
            GpuErrorKind::QueueFault => "GPU queue fault",
            GpuErrorKind::ShaderInvalid => "shader validation or reflection mismatch",
            GpuErrorKind::PrecisionLoss => "inexact `@within(ulps)` value flowed into an exact or tighter sink",
            _ => err.context.as_deref().unwrap_or("invalid shader"),
        };
        diagnostic = diagnostic.with_primary(span, label);
    } else if let Some(context) = err.context {
        diagnostic = diagnostic.with_note(context);
    }
    if err.kind == GpuErrorKind::DivergentDerivative {
        diagnostic = diagnostic.with_help("hoist derivative/sample above the branch or use explicit-LOD sample_level");
    }
    diagnostic
}

type GenericGpuKey = (DefId, Vec<String>, Vec<(usize, GpuGlobalId)>);

struct GpuLowerer<'a> {
    hir: &'a HirModule,
    check: &'a CheckResult,
    module: GpuModule,
    struct_map: HashMap<DefId, GpuStructId>,
    func_map: HashMap<DefId, GpuFuncId>,
    storage_func_map: HashMap<(DefId, Vec<(usize, GpuGlobalId)>), GpuFuncId>,
    generic_func_map: HashMap<GenericGpuKey, GpuFuncId>,
    type_args: Vec<Ty>,
    trait_self_override: Option<(DefId, Ty)>,
    global_by_param: HashMap<LocalId, GpuGlobalId>,
    diagnostics: Vec<Diagnostic>,
    next_binding: u32,
    reserved_bindings: HashSet<(u32, u32)>,
    soa_seen: HashSet<(String, String)>,
}

struct FnCtx {
    param_index: HashMap<LocalId, u32>,
    mutable_params: HashSet<LocalId>,
    local_index: HashMap<LocalId, u32>,
    next_local: u32,
    /// Tracks which fields of vertex input struct params were actually read (for SoA column pruning).
    vert_param_struct: HashMap<LocalId, (String, DefId)>,
    used_vert_fields: HashSet<(String, String)>,
    /// Compute `@workgroup_var` locals mapped to module-level `GpuAddressSpace::WorkGroup` globals.
    workgroup_vars: HashMap<LocalId, GpuGlobalId>,
}

impl FnCtx {
    fn new() -> Self {
        Self {
            param_index: HashMap::new(),
            mutable_params: HashSet::new(),
            local_index: HashMap::new(),
            next_local: 0,
            vert_param_struct: HashMap::new(),
            used_vert_fields: HashSet::new(),
            workgroup_vars: HashMap::new(),
        }
    }

    fn alloc_local(&mut self, id: LocalId) -> u32 {
        let idx = self.next_local;
        self.next_local += 1;
        self.local_index.insert(id, idx);
        idx
    }

    fn alloc_synth_local(&mut self) -> u32 {
        let idx = self.next_local;
        self.next_local += 1;
        idx
    }
}
