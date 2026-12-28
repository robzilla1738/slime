//! Lowers checked Slime `@gpu(vertex|fragment|compute)` entry points, pure helper functions,
//! shared `@copy` structs, `@uniform`/`@storage` bindings, and SoA vertex column views into
//! [`slime_gpu::GpuModule`].

#[path = "gpu_range.rs"]
mod gpu_range;
#[path = "gpu_values.rs"]
mod gpu_values;
#[path = "gpu_pointwise.rs"]
mod gpu_pointwise;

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
        global_by_param: HashMap::new(),
        diagnostics: Vec::new(),
        next_binding: 0,
        reserved_bindings: hir.fns.values().flat_map(|f| f.params.iter().filter_map(|p| p.attrs.binding)).collect(),
        soa_seen: HashSet::new(),
    };

    // Resolve explicit resources first so synthesized map buffers cannot change their slots.
    let mut entries = hir.fns.values()
        .filter(|f| f.attrs.gpu_stage.is_some() || f.attrs.is_cpu_gpu)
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

struct GpuLowerer<'a> {
    hir: &'a HirModule,
    check: &'a CheckResult,
    module: GpuModule,
    struct_map: HashMap<DefId, GpuStructId>,
    func_map: HashMap<DefId, GpuFuncId>,
    storage_func_map: HashMap<(DefId, Vec<(usize, GpuGlobalId)>), GpuFuncId>,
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

impl<'a> GpuLowerer<'a> {
    fn ensure_struct(&mut self, def_id: DefId) -> Option<GpuStructId> {
        if let Some(&id) = self.struct_map.get(&def_id) {
            return Some(id);
        }
        let sdef = self.hir.structs.get(&def_id)?.clone();
        let placeholder = self.module.add_struct(GpuStructDef {
            name: sdef.name.clone(),
            fields: Vec::new(),
            is_copy: sdef.attrs.is_copy,
        });
        self.module.set_struct_span(
            placeholder,
            GpuSpan {
                file: sdef.span.file.0,
                start: sdef.span.start,
                end: sdef.span.end,
            },
        );
        self.struct_map.insert(def_id, placeholder);
        let mut fields = Vec::new();
        for f in &sdef.fields {
            let ty = self.lower_hir_type(&f.ty, f.span)?;
            let binding = if let Some(loc) = f.attrs.location {
                Some(if f.attrs.is_flat_interpolate {
                    GpuIoBinding::FlatLocation(loc)
                } else {
                    GpuIoBinding::Location(loc)
                })
            } else {
                f.attrs
                    .builtin
                    .as_deref()
                    .and_then(parse_gpu_builtin)
                    .map(GpuIoBinding::Builtin)
            };
            fields.push(GpuStructField {
                name: f.name.clone(),
                ty,
                binding,
            });
        }
        self.module.structs[placeholder.0 as usize].fields = fields;
        Some(placeholder)
    }

    fn ensure_helper(&mut self, def_id: DefId) -> Option<GpuFuncId> {
        self.ensure_helper_specialized(def_id, &[])
    }

    fn ensure_helper_specialized(
        &mut self,
        def_id: DefId,
        bound_globals: &[(usize, GpuGlobalId)],
    ) -> Option<GpuFuncId> {
        if bound_globals.is_empty() {
            if let Some(&id) = self.func_map.get(&def_id) {
                return Some(id);
            }
        } else if let Some(&id) = self.storage_func_map.get(&(def_id, bound_globals.to_vec())) {
            return Some(id);
        }
        let f = self.hir.fns.get(&def_id)?.clone();
        let mut ctx = FnCtx::new();
        let mut params = Vec::new();
        let mut saved_globals = Vec::new();
        for (i, p) in f.params.iter().enumerate() {
            if let Some(&(_, gid)) = bound_globals.iter().find(|&&(pi, _)| pi == i) {
                let prev = self.global_by_param.insert(p.local, gid);
                saved_globals.push((p.local, prev));
                continue;
            }
            let hty = p.ty.as_ref()?;
            let ty = self.lower_hir_type(hty, p.span)?;
            let idx = params.len() as u32;
            ctx.param_index.insert(p.local, idx);
            if p.mode == slime_syntax::ast::ParamMode::Mut {
                ctx.mutable_params.insert(p.local);
            }
            params.push(GpuParam {
                mutable: p.mode == slime_syntax::ast::ParamMode::Mut,
                name: p.name.clone(),
                ty,
                binding: None,
            });
        }
        let ret_ty = f
            .ret
            .as_ref()
            .and_then(|r| self.lower_hir_type(r, r.span))
            .unwrap_or(GpuType::Unit);
        let return_tail = ret_ty != GpuType::Unit;
        let name = if bound_globals.is_empty() {
            f.name.clone()
        } else {
            let suffix = bound_globals
                .iter()
                .map(|(pi, gid)| format!("p{pi}g{}", gid.0))
                .collect::<Vec<_>>()
                .join("_");
            format!("{}_{suffix}", f.name)
        };
        // Reserve function slot first to avoid duplicate lowering (cycles caught by slime-gpu validator).
        let fid = self.module.add_function(GpuFunction {
            name,
            params,
            ret: GpuReturn {
                ty: ret_ty,
                binding: None,
            },
            stage: None,
            workgroup_size: None,
            body: Vec::new(),
        });
        self.module.set_func_span(
            fid,
            GpuSpan {
                file: f.span.file.0,
                start: f.span.start,
                end: f.span.end,
            },
        );
        if bound_globals.is_empty() {
            self.func_map.insert(def_id, fid);
        } else {
            self.storage_func_map
                .insert((def_id, bound_globals.to_vec()), fid);
        }

        if let Some(ref body) = f.body {
            let stmts = self.lower_block_body(body, &mut ctx, return_tail);
            self.module.functions[fid.0 as usize].body = stmts;
        }
        for (lid, prev) in saved_globals {
            if let Some(g) = prev {
                self.global_by_param.insert(lid, g);
            } else {
                self.global_by_param.remove(&lid);
            }
        }
        Some(fid)
    }

    fn auto_binding(&mut self) -> (u32, u32) {
        while self.reserved_bindings.contains(&(0, self.next_binding)) {
            self.next_binding += 1;
        }
        let slot = self.next_binding;
        self.next_binding += 1;
        (0, slot)
    }

    fn lower_gpu_entry(&mut self, f: &HirFn) {
        let stage = match f.attrs.gpu_stage {
            Some(HirGpuStage::Vertex) => GpuStage::Vertex,
            Some(HirGpuStage::Fragment) => GpuStage::Fragment,
            Some(HirGpuStage::Compute) => GpuStage::Compute,
            None if f.attrs.is_cpu_gpu => GpuStage::Compute,
            None => return,
        };
        let mut ctx = FnCtx::new();
        let mut params = Vec::new();
        let mut next_auto_loc = 0u32;

        for p in &f.params {
            let Some(ref hty) = p.ty else {
                continue;
            };
            let Some(ty) = self.lower_hir_type(hty, p.span) else {
                continue;
            };

            // Bound resources are module globals. Shader helpers forward handles as arguments.
            if p.attrs.is_uniform || p.attrs.storage.is_some()
                || matches!(ty, GpuType::Texture(_) | GpuType::Sampler { .. }) {
                let space = if matches!(ty, GpuType::Texture(_) | GpuType::Sampler { .. }) {
                    GpuAddressSpace::Handle
                } else if p.attrs.is_uniform {
                    GpuAddressSpace::Uniform
                } else if p.attrs.storage == Some(StorageAccess::ReadWrite) {
                    GpuAddressSpace::StorageReadWrite
                } else {
                    GpuAddressSpace::StorageRead
                };
                // Storage bindings are independent of any particular host table.
                let source_table = None;
                let source_column = if p.attrs.storage.is_some() {
                    Some(p.name.clone())
                } else {
                    None
                };
                if let Some((index, existing)) = self.module.globals.iter().enumerate()
                    .find(|(_, g)| g.name == p.name) {
                    if existing.space != space || existing.ty != ty
                        || existing.source_column != source_column
                        || p.attrs.binding.is_some_and(|(group, binding)|
                            existing.group != group || existing.binding != binding) {
                        self.unsupported(p.span, "resource name is reused with an incompatible type or access");
                    } else {
                        self.global_by_param.insert(p.local, GpuGlobalId(index as u32));
                    }
                    continue;
                }
                // Explicit slots are local to the entry. The checker rejects duplicate
                // parameters, and IR validation checks transitive uses through helpers.
                let (group, binding) = p.attrs.binding.unwrap_or_else(|| self.auto_binding());
                let gid = self.module.add_global(GpuGlobalVar {
                    name: p.name.clone(),
                    group,
                    binding,
                    space,
                    ty,
                    source_table,
                    source_column,
                });
                self.module.set_global_span(
                    gid,
                    GpuSpan {
                        file: p.span.file.0,
                        start: p.span.start,
                        end: p.span.end,
                    },
                );
                self.global_by_param.insert(p.local, gid);
                continue;
            }

            // Vertex struct input (e.g. `p: Particle`) is flattened into per-field SoA vertex attributes!
            if stage == GpuStage::Vertex && p.attrs.builtin.is_none() && p.attrs.location.is_none() {
                if let GpuType::Struct(sid) = ty {
                    if let Some(def_id) = match &hty.kind {
                        HirTypeKind::Named {
                            res: Resolution::Def(d),
                            ..
                        } => Some(*d),
                        _ => None,
                    } {
                        ctx.vert_param_struct.insert(p.local, (p.name.clone(), def_id));
                        let idx = params.len() as u32;
                        ctx.param_index.insert(p.local, idx);
                        let _ = sid;
                        params.push(GpuParam {
                            mutable: false,
                            name: p.name.clone(),
                            ty,
                            binding: None,
                        });
                        continue;
                    }
                }
            }

            let binding = if let Some(loc) = p.attrs.location {
                Some(if p.attrs.is_flat_interpolate {
                    GpuIoBinding::FlatLocation(loc)
                } else {
                    GpuIoBinding::Location(loc)
                })
            } else if let Some(ref b) = p.attrs.builtin {
                parse_gpu_builtin(b).map(GpuIoBinding::Builtin)
            } else if stage == GpuStage::Vertex {
                let loc = next_auto_loc;
                next_auto_loc += 1;
                Some(GpuIoBinding::Location(loc))
            } else {
                None
            };

            let idx = params.len() as u32;
            ctx.param_index.insert(p.local, idx);
            params.push(GpuParam {
                mutable: false,
                name: p.name.clone(),
                ty,
                binding,
            });
        }

        let (ret_ty, ret_binding) = if let Some(ref r) = f.ret {
            let ty = self.lower_hir_type(r, r.span).unwrap_or(GpuType::Unit);
            let binding = if let Some(loc) = r.attrs.location {
                Some(if r.attrs.is_flat_interpolate {
                    GpuIoBinding::FlatLocation(loc)
                } else {
                    GpuIoBinding::Location(loc)
                })
            } else if let Some(ref b) = r.attrs.builtin {
                parse_gpu_builtin(b).map(GpuIoBinding::Builtin)
            } else if stage == GpuStage::Fragment && !matches!(ty, GpuType::Struct(_) | GpuType::Unit) {
                Some(GpuIoBinding::Location(0))
            } else {
                None
            };
            (ty, binding)
        } else {
            (GpuType::Unit, None)
        };

        let mut body_stmts = if let Some(ref body) = f.body {
            self.lower_block_body(body, &mut ctx, !matches!(ret_ty, GpuType::Unit))
        } else {
            Vec::new()
        };

        // For vertex shaders consuming a struct `p: Particle`, flatten struct input into
        // zero-copy SoA vertex attribute params and rebuild `let p = Particle { ... }` at top!
        if stage == GpuStage::Vertex && !ctx.vert_param_struct.is_empty() {
            let mut new_params = Vec::new();
            let mut prelude = Vec::new();
            let mut new_loc = 0u32;
            let mut old_to_new: HashMap<u32, u32> = HashMap::new();

            for (old_idx, param) in params.iter().enumerate() {
                let matched_vert = ctx
                    .param_index
                    .iter()
                    .find(|(_, &pi)| pi == old_idx as u32)
                    .and_then(|(lid, _)| ctx.vert_param_struct.get(lid).cloned());

                if let Some((pname, struct_def_id)) = matched_vert {
                    if let Some(sdef) = self.hir.structs.get(&struct_def_id).cloned() {
                        if let Some(&gpu_sid) = self.struct_map.get(&struct_def_id) {
                            let mut field_exprs = Vec::new();
                            let p_local = ctx.alloc_synth_local();
                            for fdef in &sdef.fields {
                                let fty = self
                                    .lower_hir_type(&fdef.ty, fdef.span)
                                    .unwrap_or(GpuType::f32());
                                let is_used =
                                    ctx.used_vert_fields.contains(&(pname.clone(), fdef.name.clone()));
                                if is_used {
                                    let f_param_idx = new_params.len() as u32;
                                    new_params.push(GpuParam {
                                        mutable: false,
                                        name: format!("{pname}_{}", fdef.name),
                                        ty: fty.clone(),
                                        binding: Some(GpuIoBinding::Location(new_loc)),
                                    });
                                    let key = (sdef.name.clone(), fdef.name.clone());
                                    if self.soa_seen.insert(key) {
                                        self.module.add_soa_vertex_column(GpuSoaVertexColumn {
                                            table_name: sdef.name.clone(),
                                            column_name: fdef.name.clone(),
                                            elem_ty: fty,
                                            vertex_location: Some(new_loc),
                                            referenced: true,
                                        });
                                    }
                                    new_loc += 1;
                                    field_exprs.push(GpuExpr::Param(f_param_idx));
                                } else {
                                    let key = (sdef.name.clone(), fdef.name.clone());
                                    if self.soa_seen.insert(key) {
                                        self.module.add_soa_vertex_column(GpuSoaVertexColumn {
                                            table_name: sdef.name.clone(),
                                            column_name: fdef.name.clone(),
                                            elem_ty: fty.clone(),
                                            vertex_location: None,
                                            referenced: false,
                                        });
                                    }
                                    field_exprs.push(zero_expr_for_type(&fty));
                                }
                            }
                            prelude.push(GpuStmt::Let {
                                id: p_local,
                                name: pname,
                                ty: GpuType::Struct(gpu_sid),
                                init: GpuExpr::StructCompose {
                                    struct_id: gpu_sid,
                                    args: field_exprs,
                                },
                                mutable: false,
                            });
                            remap_param_to_local(&mut body_stmts, old_idx as u32, p_local);
                        }
                    }
                } else {
                    let ni = new_params.len() as u32;
                    old_to_new.insert(old_idx as u32, ni);
                    new_params.push(param.clone());
                }
            }
            for stmt in &mut body_stmts {
                remap_params_stmt(stmt, &old_to_new);
            }
            prelude.extend(body_stmts);
            params = new_params;
            body_stmts = prelude;
        }

        let workgroup_size = if stage == GpuStage::Compute {
            Some(f.attrs.workgroup_size.unwrap_or([64, 1, 1]))
        } else {
            None
        };

        let fid = self.module.add_function(GpuFunction {
            name: f.name.clone(),
            params,
            ret: GpuReturn {
                ty: ret_ty,
                binding: ret_binding,
            },
            stage: Some(stage),
            workgroup_size,
            body: body_stmts,
        });
        self.module.set_func_span(
            fid,
            GpuSpan {
                file: f.span.file.0,
                start: f.span.start,
                end: f.span.end,
            },
        );
        self.func_map.insert(f.def_id, fid);
    }

    fn lower_block_body(
        &mut self,
        block: &HirBlock,
        ctx: &mut FnCtx,
        return_tail: bool,
    ) -> Vec<GpuStmt> {
        let mut out = Vec::new();
        for s in &block.stmts {
            self.lower_stmt(s, ctx, &mut out);
        }
        if let Some(ref tail) = block.tail {
            if return_tail && !matches!(tail.kind, HirExprKind::Return(_)) {
                if matches!(tail.kind, HirExprKind::If { .. } | HirExprKind::Match { .. } | HirExprKind::Block(_)) {
                    let Some(ty) = self.check.expr_types.get(&tail.id).and_then(|t| self.lower_checked_ty(t)) else {
                        self.unsupported(tail.span, "unsupported shader return type");
                        return out;
                    };
                    let id = ctx.alloc_synth_local();
                    out.push(GpuStmt::Let { id, name: "result".into(), init: zero_expr_for_type(&ty), ty, mutable: true });
                    self.lower_value_into(tail, id, ctx, &mut out);
                    out.push(GpuStmt::Return(Some(GpuExpr::Local(id))));
                } else {
                    let expr = self.lower_expr(tail, ctx);
                    out.push(GpuStmt::Return(Some(expr)));
                }
            } else {
                self.lower_effect(tail, ctx, &mut out);
            }
        }
        out
    }

    fn lower_stmt(&mut self, stmt: &HirStmt, ctx: &mut FnCtx, out: &mut Vec<GpuStmt>) {
        match &stmt.kind {
            HirStmtKind::Let { else_branch: Some(_), .. } => {
                self.unsupported(stmt.span, "refutable bindings in shaders");
            }
            HirStmtKind::Let {
                is_mut,
                pattern,
                init,
                ..
            } => {
                self.bind_value(pattern, init, *is_mut, ctx, out);
            }
            HirStmtKind::Assign { target, op, value } => {
                if *op == AssignOp::Assign && self.write_swizzle(target, value, ctx, out) {
                    return;
                }
                let rhs = self.lower_expr(value, ctx);
                if let Some(place) = self.lower_place(target, ctx) {
                    let val = match op {
                        AssignOp::Assign => rhs,
                        other => {
                            let cur = self.lower_expr(target, ctx);
                            let bop = match other {
                                AssignOp::AddAssign => GpuBinaryOp::Add,
                                AssignOp::SubAssign => GpuBinaryOp::Sub,
                                AssignOp::MulAssign => GpuBinaryOp::Mul,
                                AssignOp::DivAssign => GpuBinaryOp::Div,
                                AssignOp::RemAssign => GpuBinaryOp::Rem,
                                AssignOp::BitAndAssign => GpuBinaryOp::BitAnd,
                                AssignOp::BitOrAssign => GpuBinaryOp::BitOr,
                                AssignOp::BitXorAssign => GpuBinaryOp::BitXor,
                                AssignOp::ShlAssign => GpuBinaryOp::Shl,
                                AssignOp::ShrAssign => GpuBinaryOp::Shr,
                                AssignOp::Assign => GpuBinaryOp::Add,
                            };
                            GpuExpr::Binary {
                                op: bop,
                                lhs: Box::new(cur),
                                rhs: Box::new(rhs),
                            }
                        }
                    };
                    out.push(GpuStmt::Assign { target: place, value: val });
                } else {
                    self.unsupported(target.span, "invalid shader assignment target");
                }
            }
            HirStmtKind::WorkgroupVar { local, name, ty } => {
                if let Some(gpu_ty) = self.lower_hir_type(ty, stmt.span) {
                    let gid = self.module.add_workgroup_var(name.clone(), gpu_ty);
                    ctx.workgroup_vars.insert(*local, gid);
                }
            }
            HirStmtKind::Expr { expr, .. } => self.lower_effect(expr, ctx, out),
            HirStmtKind::Item => self.unsupported(stmt.span, "local items in shaders"),
        }
    }

    fn unsupported(&mut self, span: Span, reason: &str) {
        self.diagnostics.push(Diagnostic::error(format!("cannot compile shader: {reason}"))
            .with_code("E0529").with_primary(span, "unsupported GPU operation"));
    }

    fn invalid_expr(&mut self, expr: &HirExpr, reason: &str) -> GpuExpr {
        self.unsupported(expr.span, reason);
        // Recovery only. lower_to_gpu discards the entire module on diagnostics.
        GpuExpr::Literal(GpuLiteral::F32(0.0))
    }

    fn lower_effect(&mut self, expr: &HirExpr, ctx: &mut FnCtx, out: &mut Vec<GpuStmt>) {
        if let HirExprKind::MethodCall {
            base,
            method,
            args,
            ..
        } = &expr.kind
        {
            if args.is_empty()
                && matches!(&base.kind, HirExprKind::Path { segments, .. } if segments.len() == 1 && segments[0] == "Gpu")
            {
                let span = GpuSpan {
                    file: expr.span.file.0,
                    start: expr.span.start,
                    end: expr.span.end,
                };
                match method.as_str() {
                    "workgroup_barrier" => {
                        out.push(GpuStmt::barrier_at(GpuBarrier::WorkGroup, span));
                        return;
                    }
                    "storage_barrier" => {
                        out.push(GpuStmt::barrier_at(GpuBarrier::Storage, span));
                        return;
                    }
                    _ => {}
                }
            }
        }
        if matches!(expr.kind, HirExprKind::For { .. }) {
            self.lower_range_loop(expr, ctx, out);
        } else if let HirExprKind::Loop(body) = &expr.kind {
            out.push(GpuStmt::Loop { body: self.lower_block_body(body, ctx, false), continuing: Vec::new() });
        } else if let HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } = &expr.kind
        {
            let c = self.lower_expr(cond, ctx);
            let tb = self.lower_block_body(then_branch, ctx, false);
            let eb = if let Some(ref e) = else_branch {
                match &e.kind {
                    HirExprKind::Block(b) => self.lower_block_body(b, ctx, false),
                    _ => {
                        let mut v = Vec::new();
                        self.lower_stmt(
                            &HirStmt {
                                id: e.id,
                                kind: HirStmtKind::Expr {
                                    expr: (**e).clone(),
                                    has_semi: false,
                                },
                                span: e.span,
                            },
                            ctx,
                            &mut v,
                        );
                        v
                    }
                }
            } else {
                Vec::new()
            };
            out.push(GpuStmt::If {
                cond: c,
                then_body: tb,
                else_body: eb,
            });
        } else if let HirExprKind::Return(val) = &expr.kind {
            let v = val.as_ref().map(|e| self.lower_expr(e, ctx));
            out.push(GpuStmt::Return(v));
        } else if let HirExprKind::Break(_) = &expr.kind {
            out.push(GpuStmt::Break);
        } else if let HirExprKind::Continue = &expr.kind {
            out.push(GpuStmt::Continue);
        } else if matches!(&expr.kind,
            HirExprKind::Call { callee, args, .. }
                if args.is_empty() && matches!(&callee.kind,
                    HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::Discard), .. })) {
            out.push(GpuStmt::Discard);
        } else if let HirExprKind::While { cond, body } = &expr.kind {
            let c = self.lower_expr(cond, ctx);
            let b = self.lower_block_body(body, ctx, false);
            out.push(GpuStmt::For {
                init: None,
                cond: c,
                step: None,
                body: b,
            });
        } else {
            let e = self.lower_expr(expr, ctx);
            out.push(GpuStmt::Expr(e));
        }
    }

    fn lower_place(&mut self, expr: &HirExpr, ctx: &mut FnCtx) -> Option<GpuPlace> {
        let mut projs = Vec::new();
        let mut cur = expr;
        loop {
            match &cur.kind {
                HirExprKind::Path {
                    res: Resolution::Local(lid),
                    ..
                } => {
                    projs.reverse();
                    if ctx.mutable_params.contains(lid) {
                        return Some(GpuPlace {
                            root: GpuPlaceRoot::Param(ctx.param_index[lid]),
                            projections: projs,
                        });
                    }
                    if let Some(&gid) = ctx.workgroup_vars.get(lid) {
                        return Some(GpuPlace {
                            root: GpuPlaceRoot::Global(gid),
                            projections: projs,
                        });
                    }
                    if let Some(&gid) = self.global_by_param.get(lid) {
                        return Some(GpuPlace {
                            root: GpuPlaceRoot::Global(gid),
                            projections: projs,
                        });
                    }
                    if let Some(&idx) = ctx.local_index.get(lid) {
                        return Some(GpuPlace {
                            root: GpuPlaceRoot::Local(idx),
                            projections: projs,
                        });
                    }
                    return None;
                }
                HirExprKind::Index { base, index } => {
                    projs.push(GpuPlaceProj::Index(self.lower_expr(index, ctx)));
                    cur = base;
                }
                HirExprKind::Field { base, field, .. } => {
                    let fidx = match self.check.expr_types.get(&base.id) {
                        Some(Ty::Vec(_, _)) => match field.as_str() {
                            "x" | "r" => 0, "y" | "g" => 1,
                            "z" | "b" => 2, "w" | "a" => 3,
                            _ => return None,
                        },
                        _ => self.field_index_for_expr(base.id, field)?,
                    };
                    projs.push(GpuPlaceProj::Field(fidx));
                    cur = base;
                }
                _ => return None,
            }
        }
    }

    fn lower_expr(&mut self, expr: &HirExpr, ctx: &mut FnCtx) -> GpuExpr {
        let value = self.lower_expr_inner(expr, ctx);
        match value {
            GpuExpr::Sample { .. }
            | GpuExpr::Math { func: GpuMathFn::Dpdx | GpuMathFn::Dpdy | GpuMathFn::Fwidth, .. } => {
                let span = expr.span;
                GpuExpr::Located {
                    span: GpuSpan { file: span.file.0, start: span.start, end: span.end },
                    expr: Box::new(value),
                }
            }
            _ => value,
        }
    }

    fn lower_expr_inner(&mut self, expr: &HirExpr, ctx: &mut FnCtx) -> GpuExpr {
        match &expr.kind {
            HirExprKind::If { cond, then_branch, else_branch } => {
                let Some(ty) = self.check.expr_types.get(&expr.id)
                    .and_then(|checked| self.lower_checked_ty(checked)) else {
                    return self.invalid_expr(expr, "invalid value-producing `if` type");
                };
                let condition = self.lower_expr(cond, ctx);
                let Some((then_body, then_value)) = self.lower_value_branch(then_branch, ctx) else {
                    return self.invalid_expr(expr, "value-producing `if` needs a then value");
                };
                let Some(else_expr) = else_branch else {
                    return self.invalid_expr(expr, "value-producing `if` needs an else branch");
                };
                let (else_body, else_value) = match &else_expr.kind {
                    HirExprKind::Block(block) => {
                        let Some(value) = self.lower_value_branch(block, ctx) else {
                            return self.invalid_expr(expr, "value-producing `if` needs an else value");
                        };
                        value
                    }
                    _ => (Vec::new(), self.lower_expr(else_expr, ctx)),
                };
                GpuExpr::IfElse { ty, cond: Box::new(condition), then_body,
                    then_value: Box::new(then_value), else_body,
                    else_value: Box::new(else_value) }
            }
            HirExprKind::Literal(lit) => match lit {
                Literal::Bool(b) => GpuExpr::Literal(GpuLiteral::Bool(*b)),
                Literal::Int { text, suffix, base } => {
                    let clean = text.replace('_', "");
                    if suffix.as_deref() == Some("u32") || matches!(self.check.expr_types.get(&expr.id), Some(Ty::Int(IntTy::U32))) {
                        GpuExpr::Literal(GpuLiteral::U32(u32::from_str_radix(&clean, base.radix()).unwrap_or(0)))
                    } else {
                        GpuExpr::Literal(GpuLiteral::I32(i32::from_str_radix(&clean, base.radix()).unwrap_or(0)))
                    }
                }
                Literal::Float { text, .. } => {
                    let clean = text.replace('_', "");
                    GpuExpr::Literal(GpuLiteral::F32(clean.parse().unwrap_or(0.0)))
                }
                _ => self.invalid_expr(expr, "unsupported literal"),
            },
            HirExprKind::Path {
                res: Resolution::Local(lid),
                ..
            } => {
                if let Some(&gid) = ctx.workgroup_vars.get(lid) {
                    GpuExpr::Global(gid)
                } else if let Some(&gid) = self.global_by_param.get(lid) {
                    GpuExpr::Global(gid)
                } else if let Some(&lidx) = ctx.local_index.get(lid) {
                    GpuExpr::Local(lidx)
                } else if let Some(&pidx) = ctx.param_index.get(lid) {
                    GpuExpr::Param(pidx)
                } else {
                    self.invalid_expr(expr, "unresolved local")
                }
            }
            HirExprKind::Path { res: Resolution::Def(did), .. } if self.hir.consts.contains_key(did) => {
                let c = &self.hir.consts[did];
                match (c.integer, self.check.expr_types.get(&expr.id)) {
                    (Some(n), Some(Ty::Int(IntTy::U32))) => GpuExpr::Literal(GpuLiteral::U32(n as u32)),
                    (Some(n), Some(Ty::Int(IntTy::I32))) => GpuExpr::Literal(GpuLiteral::I32(n as i32)),
                    _ => self.lower_expr(c.value.as_ref().expect("validated constant initializer"), ctx),
                }
            }
            HirExprKind::Path { .. } => self.invalid_expr(expr, "unresolved path"),
            HirExprKind::Unary { op, expr: inner } => {
                let inner_e = self.lower_expr(inner, ctx);
                let gop = match op {
                    UnaryOp::Neg => GpuUnaryOp::Neg,
                    UnaryOp::Not => GpuUnaryOp::Not,
                    UnaryOp::BitNot => GpuUnaryOp::BitNot,
                };
                GpuExpr::Unary {
                    op: gop,
                    expr: Box::new(inner_e),
                }
            }
            HirExprKind::Binary { op, lhs, rhs } => {
                let l = self.lower_expr(lhs, ctx);
                let r = self.lower_expr(rhs, ctx);
                let gop = match op {
                    BinaryOp::Add => GpuBinaryOp::Add,
                    BinaryOp::Sub => GpuBinaryOp::Sub,
                    BinaryOp::Mul => GpuBinaryOp::Mul,
                    BinaryOp::Div => GpuBinaryOp::Div,
                    BinaryOp::Rem => GpuBinaryOp::Rem,
                    BinaryOp::Eq => GpuBinaryOp::Eq,
                    BinaryOp::Ne => GpuBinaryOp::Ne,
                    BinaryOp::Lt => GpuBinaryOp::Lt,
                    BinaryOp::Le => GpuBinaryOp::Le,
                    BinaryOp::Gt => GpuBinaryOp::Gt,
                    BinaryOp::Ge => GpuBinaryOp::Ge,
                    BinaryOp::And => GpuBinaryOp::And,
                    BinaryOp::Or => GpuBinaryOp::Or,
                    BinaryOp::BitAnd => GpuBinaryOp::BitAnd,
                    BinaryOp::BitOr => GpuBinaryOp::BitOr,
                    BinaryOp::BitXor => GpuBinaryOp::BitXor,
                    BinaryOp::Shl => GpuBinaryOp::Shl,
                    BinaryOp::Shr => GpuBinaryOp::Shr,
                };
                GpuExpr::Binary {
                    op: gop,
                    lhs: Box::new(l),
                    rhs: Box::new(r),
                }
            }
            HirExprKind::Field { base, field, .. } => {
                // Record vertex struct field access for zero-copy SoA column pruning!
                if let HirExprKind::Path {
                    res: Resolution::Local(lid),
                    ..
                } = &base.kind
                {
                    if let Some((pname, _)) = ctx.vert_param_struct.get(lid) {
                        ctx.used_vert_fields.insert((pname.clone(), field.clone()));
                    }
                }
                let base_e = self.lower_expr(base, ctx);
                if let Some(Ty::Vec(_, _)) = self.check.expr_types.get(&base.id) {
                    let components: Vec<u8> = field
                        .chars()
                        .filter_map(|c| match c {
                            'x' | 'r' => Some(0),
                            'y' | 'g' => Some(1),
                            'z' | 'b' => Some(2),
                            'w' | 'a' => Some(3),
                            _ => None,
                        })
                        .collect();
                    return GpuExpr::Swizzle {
                        base: Box::new(base_e),
                        components,
                    };
                }
                let Some(idx) = self.field_index_for_expr(base.id, field) else {
                    return self.invalid_expr(expr, "unresolved field");
                };
                GpuExpr::Field {
                    base: Box::new(base_e),
                    index: idx,
                }
            }
            HirExprKind::Index { base, index } => GpuExpr::Index {
                base: Box::new(self.lower_expr(base, ctx)),
                index: Box::new(self.lower_expr(index, ctx)),
            },
            HirExprKind::Array(elems) => {
                let elem_ty = elems
                    .first()
                    .and_then(|e| self.check.expr_types.get(&e.id))
                    .and_then(|t| self.lower_checked_ty(t))
                    .unwrap_or(GpuType::vec2());
                let args = elems.iter().map(|e| self.lower_expr(e, ctx)).collect();
                GpuExpr::ArrayCompose {
                    elem: elem_ty,
                    args,
                }
            }
            HirExprKind::StructLit {
                res: Resolution::Def(def_id),
                fields,
                ..
            } => {
                let Some(sid) = self.ensure_struct(*def_id) else {
                    return self.invalid_expr(expr, "invalid struct");
                };
                let sdef = self.hir.structs[def_id].clone();
                let mut args = Vec::new();
                for fdef in &sdef.fields {
                    if let Some((_, val, _)) = fields.iter().find(|(n, _, _)| n == &fdef.name) {
                        args.push(self.lower_expr(val, ctx));
                    } else {
                        let fty = self
                            .lower_hir_type(&fdef.ty, fdef.span)
                            .unwrap_or(GpuType::f32());
                        args.push(zero_expr_for_type(&fty));
                    }
                }
                GpuExpr::StructCompose {
                    struct_id: sid,
                    args,
                }
            }
            HirExprKind::MethodCall {
                base,
                method,
                args,
                ..
            } => {
                if method == "identity" && args.is_empty()
                    && matches!(self.check.expr_types.get(&expr.id), Some(Ty::Mat(4))) {
                    let size = GpuVecSize::Quad;
                    let columns = (0..4).map(|col| GpuExpr::VectorCompose {
                        size, scalar: GpuScalar::F32,
                        args: (0..4).map(|row| GpuExpr::Literal(GpuLiteral::F32(
                            if row == col { 1.0 } else { 0.0 }
                        ))).collect(),
                    }).collect();
                    return GpuExpr::MatrixCompose { cols: size, rows: size, columns };
                }
                let base_e = self.lower_expr(base, ctx);
                let sample_mode = match method.as_str() {
                    "sample" => Some(GpuSampleMode::Auto),
                    "sample_level" => Some(GpuSampleMode::Level),
                    "sample_grad" => Some(GpuSampleMode::Gradient),
                    "compare" => Some(GpuSampleMode::Compare),
                    _ => None,
                };
                if let Some(mode) = sample_mode {
                    if !matches!(self.check.expr_types.get(&base.id), Some(Ty::GpuResource(_))) {
                        return self.invalid_expr(expr, "texture operation needs a texture handle");
                    }
                    let Some(first) = args.first() else {
                        return self.invalid_expr(expr, "texture operation needs a sampler");
                    };
                    let sampler = self.lower_expr(&first.value, ctx);
                    let coordinates = args.iter().skip(1).map(|a| self.lower_expr(&a.value, ctx)).collect();
                    return GpuExpr::Sample { texture: Box::new(base_e), sampler: Box::new(sampler),
                        mode, args: coordinates };
                }
                if method == "load" && matches!(self.check.expr_types.get(&base.id), Some(Ty::GpuResource(_))) {
                    if args.len() != 2 { return self.invalid_expr(expr, "texture load needs coordinates and level"); }
                    let coord = self.lower_expr(&args[0].value, ctx);
                    let level = self.lower_expr(&args[1].value, ctx);
                    return GpuExpr::Load { texture: Box::new(base_e), coord: Box::new(coord),
                        level: Box::new(level) };
                }
                if args.is_empty() {
                    let to = match method.as_str() {
                        "to_f32" => Some(GpuScalar::F32),
                        "to_i32" | "trunc_i32" => Some(GpuScalar::I32),
                        "to_u32" => Some(GpuScalar::U32),
                        _ => None,
                    };
                    if let Some(to) = to {
                        return GpuExpr::Cast { expr: Box::new(base_e), to };
                    }
                }
                if method == "saturating_add" && args.len() == 1
                    && matches!(self.check.expr_types.get(&base.id), Some(Ty::Int(IntTy::U32))) {
                    let rhs = self.lower_expr(&args[0].value, ctx);
                    // min(x, MAX - y) + y cannot overflow. Avoid duplicating calls.
                    if matches!(rhs, GpuExpr::Literal(_) | GpuExpr::Local(_) | GpuExpr::Param(_)) {
                        let limit = GpuExpr::Binary { op: GpuBinaryOp::Sub,
                            lhs: Box::new(GpuExpr::Literal(GpuLiteral::U32(u32::MAX))),
                            rhs: Box::new(rhs.clone()) };
                        let safe = GpuExpr::Math { func: GpuMathFn::Min, args: vec![base_e, limit] };
                        return GpuExpr::Binary { op: GpuBinaryOp::Add, lhs: Box::new(safe), rhs: Box::new(rhs) };
                    }
                    return self.invalid_expr(expr, "saturating_add requires a scalar value argument");
                }
                let mut gargs = vec![base_e];
                for a in args {
                    gargs.push(self.lower_expr(&a.value, ctx));
                }
                if let Some(mf) = map_math_fn(method) {
                    GpuExpr::Math {
                        func: mf,
                        args: gargs,
                    }
                } else {
                    self.invalid_expr(expr, "unsupported method")
                }
            }
            HirExprKind::Call { callee, args, .. } => {
                if let HirExprKind::Path {
                    segments,
                    res: Resolution::Builtin(sym),
                } = &callee.kind
                {
                    if matches!(sym, BuiltinSym::FnPrint | BuiltinSym::FnPrintln) {
                        self.diagnostics.push(
                            Diagnostic::error("@gpu code cannot perform host I/O (`print`/`println`)")
                                .with_code("E_GPU_EFFECT")
                                .with_primary(callee.span, "forbidden host I/O inside `@gpu` function"),
                        );
                        return GpuExpr::Literal(GpuLiteral::F32(0.0));
                    }
                    let gargs: Vec<GpuExpr> =
                        args.iter().map(|a| self.lower_expr(&a.value, ctx)).collect();
                    if let Some((size, scalar)) = builtin_vec_ctor(*sym) {
                        return GpuExpr::VectorCompose {
                            size,
                            scalar,
                            args: gargs,
                        };
                    }
                    if let Some(mf) = segments.first().and_then(|n| map_math_fn(n)) {
                        return GpuExpr::Math {
                            func: mf,
                            args: gargs,
                        };
                    }
                }
                if let HirExprKind::Path {
                    res: Resolution::Def(def_id),
                    ..
                } = &callee.kind
                {
                    let mut bound_globals = Vec::new();
                    let mut value_args = Vec::with_capacity(args.len());
                    for (i, arg) in args.iter().enumerate() {
                        if let HirExprKind::Path {
                            res: Resolution::Local(lid),
                            ..
                        } = &arg.value.kind
                        {
                            if let Some(&gid) = self.global_by_param.get(lid) {
                                bound_globals.push((i, gid));
                                continue;
                            }
                        }
                        value_args.push(arg);
                    }
                    let fid_opt = if bound_globals.is_empty() {
                        self.ensure_helper(*def_id)
                    } else {
                        self.ensure_helper_specialized(*def_id, &bound_globals)
                    };
                    if let Some(fid) = fid_opt {
                        for (param, arg) in self.module.functions[fid.0 as usize]
                            .params
                            .iter()
                            .zip(value_args.iter())
                        {
                            if param.mutable && !matches!(&arg.value.kind,
                                HirExprKind::Path { res: Resolution::Local(id), .. }
                                    if ctx.local_index.contains_key(id) || ctx.mutable_params.contains(id)) {
                                return self.invalid_expr(&arg.value, "a mutable shader argument must be a function-local variable");
                            }
                        }
                        let gargs: Vec<GpuExpr> =
                            value_args.iter().map(|a| self.lower_expr(&a.value, ctx)).collect();
                        return GpuExpr::Call {
                            func: fid,
                            args: gargs,
                        };
                    }
                }
                self.invalid_expr(expr, "unsupported function call")
            }
            _ => self.invalid_expr(expr, "unsupported expression"),
        }
    }

    fn lower_value_branch(&mut self, block: &HirBlock, ctx: &mut FnCtx) -> Option<(Vec<GpuStmt>, GpuExpr)> {
        let mut body = Vec::new();
        for stmt in &block.stmts { self.lower_stmt(stmt, ctx, &mut body); }
        let value = self.lower_expr(block.tail.as_ref()?, ctx);
        Some((body, value))
    }

    fn field_index_for_expr(&self, base_hir_id: HirId, field: &str) -> Option<u32> {
        let Ty::Named(def_id, _) = self.check.expr_types.get(&base_hir_id)? else {
            return None;
        };
        let s = self.hir.structs.get(def_id)?;
        s.fields
            .iter()
            .position(|f| f.name == field)
            .map(|i| i as u32)
    }

    fn lower_hir_type(&mut self, hty: &HirType, span: Span) -> Option<GpuType> {
        match &hty.kind {
            HirTypeKind::Named { res, name, args, .. } => match res {
                Resolution::Builtin(b) => Some(match b {
                    BuiltinSym::Bool => GpuType::bool(),
                    BuiltinSym::I32 => GpuType::i32(),
                    BuiltinSym::U32 => GpuType::u32(),
                    BuiltinSym::F32 => GpuType::f32(),
                    BuiltinSym::Vec2f => GpuType::vec2(),
                    BuiltinSym::Vec3f => GpuType::vec3(),
                    BuiltinSym::Vec4f => GpuType::vec4(),
                    BuiltinSym::Vec2i => GpuType::vec2i(),
                    BuiltinSym::Vec3i => GpuType::vec3i(),
                    BuiltinSym::Vec4i => GpuType::vec4i(),
                    BuiltinSym::Vec2u => GpuType::vec2u(),
                    BuiltinSym::Vec3u => GpuType::vec3u(),
                    BuiltinSym::Vec4u => GpuType::vec4u(),
                    BuiltinSym::Mat2 => GpuType::mat2(),
                    BuiltinSym::Mat3 => GpuType::mat3(),
                    BuiltinSym::Mat4 => GpuType::mat4(),
                    BuiltinSym::GpuBuf | BuiltinSym::GpuColumns => {
                        let elem = args.first()?;
                        let et = self.lower_hir_type(elem, elem.span)?;
                        return Some(GpuType::runtime_array(et));
                    }
                    BuiltinSym::GpuResource(kind) => match kind {
                        GpuResource::Texture2d => GpuType::Texture(GpuTextureKind::Float2d),
                        GpuResource::TextureCube => GpuType::Texture(GpuTextureKind::FloatCube),
                        GpuResource::DepthTexture2d => GpuType::Texture(GpuTextureKind::Depth2d),
                        GpuResource::Sampler => GpuType::Sampler { comparison: false },
                        GpuResource::ComparisonSampler => GpuType::Sampler { comparison: true },
                    },
                    _ => {
                        self.diagnostics.push(
                            Diagnostic::error(format!("type `{name}` is not legal in `@gpu` code"))
                                .with_code("E0510")
                                .with_primary(span, "unsupported GPU type"),
                        );
                        return None;
                    }
                }),
                Resolution::Def(def_id) => self.ensure_struct(*def_id).map(GpuType::Struct),
                _ => None,
            },
            HirTypeKind::Array { elem, len } => {
                let et = self.lower_hir_type(elem, elem.span)?;
                Some(GpuType::array(et, (*len)? as u32))
            }
            HirTypeKind::Slice(elem) => {
                let et = self.lower_hir_type(elem, elem.span)?;
                Some(GpuType::runtime_array(et))
            }
            HirTypeKind::Tuple(ts) if ts.is_empty() => Some(GpuType::Unit),
            _ => None,
        }
    }

    fn lower_checked_ty(&mut self, ty: &Ty) -> Option<GpuType> {
        match ty {
            Ty::Unit => Some(GpuType::Unit),
            Ty::Bool => Some(GpuType::bool()),
            Ty::Int(IntTy::I32) => Some(GpuType::i32()),
            Ty::Int(IntTy::U32) => Some(GpuType::u32()),
            Ty::Float(FloatTy::F32) => Some(GpuType::f32()),
            Ty::Vec(el, n) => {
                let scalar = match el {
                    VecElem::F32 => GpuScalar::F32,
                    VecElem::I32 => GpuScalar::I32,
                    VecElem::U32 => GpuScalar::U32,
                };
                let size = match n {
                    2 => GpuVecSize::Bi,
                    3 => GpuVecSize::Tri,
                    _ => GpuVecSize::Quad,
                };
                Some(GpuType::Vector { size, scalar })
            }
            Ty::Mat(2) => Some(GpuType::mat2()),
            Ty::Mat(3) => Some(GpuType::mat3()),
            Ty::Mat(4) => Some(GpuType::mat4()),
            Ty::Array(elem, Some(slime_check::ConstLen::Value(len))) => {
                Some(GpuType::array(self.lower_checked_ty(elem)?, *len as u32))
            }
            Ty::Slice(elem) | Ty::Columns(elem) => {
                Some(GpuType::runtime_array(self.lower_checked_ty(elem)?))
            }
            Ty::Named(def_id, _) => self.ensure_struct(*def_id).map(GpuType::Struct),
            _ => None,
        }
    }
}

fn parse_gpu_builtin(name: &str) -> Option<GpuBuiltin> {
    Some(match name {
        "vertex_index" => GpuBuiltin::VertexIndex,
        "instance_index" => GpuBuiltin::InstanceIndex,
        "position" => GpuBuiltin::Position,
        "front_facing" => GpuBuiltin::FrontFacing,
        "frag_depth" => GpuBuiltin::FragDepth,
        "global_invocation_id" => GpuBuiltin::GlobalInvocationId,
        "local_invocation_id" => GpuBuiltin::LocalInvocationId,
        "local_invocation_index" => GpuBuiltin::LocalInvocationIndex,
        "workgroup_id" => GpuBuiltin::WorkgroupId,
        "num_workgroups" => GpuBuiltin::NumWorkgroups,
        _ => return None,
    })
}

fn builtin_vec_ctor(sym: BuiltinSym) -> Option<(GpuVecSize, GpuScalar)> {
    Some(match sym {
        BuiltinSym::Vec2f => (GpuVecSize::Bi, GpuScalar::F32),
        BuiltinSym::Vec3f => (GpuVecSize::Tri, GpuScalar::F32),
        BuiltinSym::Vec4f => (GpuVecSize::Quad, GpuScalar::F32),
        BuiltinSym::Vec2i => (GpuVecSize::Bi, GpuScalar::I32),
        BuiltinSym::Vec3i => (GpuVecSize::Tri, GpuScalar::I32),
        BuiltinSym::Vec4i => (GpuVecSize::Quad, GpuScalar::I32),
        BuiltinSym::Vec2u => (GpuVecSize::Bi, GpuScalar::U32),
        BuiltinSym::Vec3u => (GpuVecSize::Tri, GpuScalar::U32),
        BuiltinSym::Vec4u => (GpuVecSize::Quad, GpuScalar::U32),
        _ => return None,
    })
}

fn map_math_fn(name: &str) -> Option<GpuMathFn> {
    Some(match name {
        "min" => GpuMathFn::Min,
        "max" => GpuMathFn::Max,
        "clamp" => GpuMathFn::Clamp,
        "dot" => GpuMathFn::Dot,
        "cross" => GpuMathFn::Cross,
        "len" | "length" => GpuMathFn::Length,
        "distance" => GpuMathFn::Distance,
        "hypot" => GpuMathFn::Hypot,
        "len_sq" => GpuMathFn::LengthSq,
        "normalize" => GpuMathFn::Normalize,
        "mix" | "lerp" => GpuMathFn::Mix,
        "smoothstep" => GpuMathFn::Smoothstep,
        "fma" => GpuMathFn::Fma,
        "step" => GpuMathFn::Step,
        "sin" => GpuMathFn::Sin,
        "cos" => GpuMathFn::Cos,
        "tan" => GpuMathFn::Tan,
        "asin" => GpuMathFn::Asin,
        "acos" => GpuMathFn::Acos,
        "atan" => GpuMathFn::Atan,
        "atan2" => GpuMathFn::Atan2,
        "pow" => GpuMathFn::Pow,
        "exp" => GpuMathFn::Exp,
        "exp2" => GpuMathFn::Exp2,
        "log" => GpuMathFn::Log,
        "log2" => GpuMathFn::Log2,
        "sqrt" => GpuMathFn::Sqrt,
        "abs" => GpuMathFn::Abs,
        "sign" => GpuMathFn::Sign,
        "floor" => GpuMathFn::Floor,
        "ceil" => GpuMathFn::Ceil,
        "div_rn" => GpuMathFn::DivRn,
        "round" => GpuMathFn::Round,
        "fract" => GpuMathFn::Fract,
        "reflect" => GpuMathFn::Reflect,
        "refract" => GpuMathFn::Refract,
        "dpdx" => GpuMathFn::Dpdx,
        "dpdy" => GpuMathFn::Dpdy,
        "fwidth" => GpuMathFn::Fwidth,
        _ => return None,
    })
}

fn zero_expr_for_type(ty: &GpuType) -> GpuExpr {
    match ty {
        GpuType::Scalar(GpuScalar::Bool) => GpuExpr::Literal(GpuLiteral::Bool(false)),
        GpuType::Scalar(GpuScalar::I32) => GpuExpr::Literal(GpuLiteral::I32(0)),
        GpuType::Scalar(GpuScalar::U32) => GpuExpr::Literal(GpuLiteral::U32(0)),
        GpuType::Scalar(GpuScalar::F32) => GpuExpr::Literal(GpuLiteral::F32(0.0)),
        GpuType::Vector { size, scalar } => GpuExpr::VectorCompose {
            size: *size,
            scalar: *scalar,
            args: vec![zero_expr_for_type(&GpuType::Scalar(*scalar))],
        },
        _ => GpuExpr::Literal(GpuLiteral::F32(0.0)),
    }
}

fn remap_param_to_local(stmts: &mut [GpuStmt], param_idx: u32, local_id: u32) {
    for stmt in stmts {
        match stmt {
            GpuStmt::Let { init, .. } | GpuStmt::Expr(init) => {
                remap_expr_param_to_local(init, param_idx, local_id)
            }
            GpuStmt::Assign { target, value } => {
                remap_place_param_to_local(target, param_idx, local_id);
                remap_expr_param_to_local(value, param_idx, local_id);
            }
            GpuStmt::If {
                cond,
                then_body,
                else_body,
            } => {
                remap_expr_param_to_local(cond, param_idx, local_id);
                remap_param_to_local(then_body, param_idx, local_id);
                remap_param_to_local(else_body, param_idx, local_id);
            }
            GpuStmt::Loop { body, continuing } => {
                remap_param_to_local(body, param_idx, local_id);
                remap_param_to_local(continuing, param_idx, local_id);
            }
            GpuStmt::For {
                init,
                cond,
                step,
                body,
            } => {
                if let Some(i) = init {
                    remap_param_to_local(std::slice::from_mut(i.as_mut()), param_idx, local_id);
                }
                remap_expr_param_to_local(cond, param_idx, local_id);
                if let Some(s) = step {
                    remap_param_to_local(std::slice::from_mut(s.as_mut()), param_idx, local_id);
                }
                remap_param_to_local(body, param_idx, local_id);
            }
            GpuStmt::Return(Some(e)) => remap_expr_param_to_local(e, param_idx, local_id),
            GpuStmt::Return(None)
            | GpuStmt::Break
            | GpuStmt::Continue
            | GpuStmt::Discard
            | GpuStmt::Barrier { .. } => {}
        }
    }
}

fn remap_place_param_to_local(place: &mut GpuPlace, param_idx: u32, local_id: u32) {
    for p in &mut place.projections {
        if let GpuPlaceProj::Index(e) = p {
            remap_expr_param_to_local(e, param_idx, local_id);
        }
    }
}

fn remap_expr_param_to_local(expr: &mut GpuExpr, param_idx: u32, local_id: u32) {
    match expr {
        GpuExpr::Param(p) if *p == param_idx => *expr = GpuExpr::Local(local_id),
        GpuExpr::VectorCompose { args, .. }
        | GpuExpr::ArrayCompose { args, .. }
        | GpuExpr::StructCompose { args, .. }
        | GpuExpr::Math { args, .. }
        | GpuExpr::Call { args, .. } => {
            for a in args {
                remap_expr_param_to_local(a, param_idx, local_id);
            }
        }
        GpuExpr::Sample { texture, sampler, args, .. } => {
            remap_expr_param_to_local(texture, param_idx, local_id);
            remap_expr_param_to_local(sampler, param_idx, local_id);
            for a in args { remap_expr_param_to_local(a, param_idx, local_id); }
        }
        GpuExpr::Load { texture, coord, level } => {
            remap_expr_param_to_local(texture, param_idx, local_id);
            remap_expr_param_to_local(coord, param_idx, local_id);
            remap_expr_param_to_local(level, param_idx, local_id);
        }
        GpuExpr::IfElse { cond, then_body, then_value, else_body, else_value, .. } => {
            remap_expr_param_to_local(cond, param_idx, local_id);
            remap_param_to_local(then_body, param_idx, local_id);
            remap_expr_param_to_local(then_value, param_idx, local_id);
            remap_param_to_local(else_body, param_idx, local_id);
            remap_expr_param_to_local(else_value, param_idx, local_id);
        }
        GpuExpr::MatrixCompose { columns, .. } => {
            for c in columns {
                remap_expr_param_to_local(c, param_idx, local_id);
            }
        }
        GpuExpr::Field { base, .. }
        | GpuExpr::Swizzle { base, .. } => remap_expr_param_to_local(base, param_idx, local_id),
        GpuExpr::Index { base, index } => {
            remap_expr_param_to_local(base, param_idx, local_id);
            remap_expr_param_to_local(index, param_idx, local_id);
        }
        GpuExpr::Located { expr: e, .. }
        | GpuExpr::Unary { expr: e, .. }
        | GpuExpr::Cast { expr: e, .. } => {
            remap_expr_param_to_local(e, param_idx, local_id)
        }
        GpuExpr::Binary { lhs, rhs, .. } => {
            remap_expr_param_to_local(lhs, param_idx, local_id);
            remap_expr_param_to_local(rhs, param_idx, local_id);
        }
        GpuExpr::Select {
            cond,
            then_val,
            else_val,
        } => {
            remap_expr_param_to_local(cond, param_idx, local_id);
            remap_expr_param_to_local(then_val, param_idx, local_id);
            remap_expr_param_to_local(else_val, param_idx, local_id);
        }
        _ => {}
    }
}

fn remap_params_stmt(stmt: &mut GpuStmt, map: &HashMap<u32, u32>) {
    match stmt {
        GpuStmt::Let { init, .. } | GpuStmt::Expr(init) => remap_params_expr(init, map),
        GpuStmt::Assign { target, value } => {
            for p in &mut target.projections {
                if let GpuPlaceProj::Index(e) = p {
                    remap_params_expr(e, map);
                }
            }
            remap_params_expr(value, map);
        }
        GpuStmt::If {
            cond,
            then_body,
            else_body,
        } => {
            remap_params_expr(cond, map);
            for s in then_body {
                remap_params_stmt(s, map);
            }
            for s in else_body {
                remap_params_stmt(s, map);
            }
        }
        GpuStmt::Loop { body, continuing } => {
            for s in body {
                remap_params_stmt(s, map);
            }
            for s in continuing {
                remap_params_stmt(s, map);
            }
        }
        GpuStmt::For {
            init,
            cond,
            step,
            body,
        } => {
            if let Some(i) = init {
                remap_params_stmt(i, map);
            }
            remap_params_expr(cond, map);
            if let Some(s) = step {
                remap_params_stmt(s, map);
            }
            for s in body {
                remap_params_stmt(s, map);
            }
        }
        GpuStmt::Return(Some(e)) => remap_params_expr(e, map),
        GpuStmt::Return(None)
            | GpuStmt::Break
            | GpuStmt::Continue
            | GpuStmt::Discard
            | GpuStmt::Barrier { .. } => {}
    }
}

fn remap_params_expr(expr: &mut GpuExpr, map: &HashMap<u32, u32>) {
    match expr {
        GpuExpr::Param(p) => {
            if let Some(&ni) = map.get(p) {
                *p = ni;
            }
        }
        GpuExpr::VectorCompose { args, .. }
        | GpuExpr::ArrayCompose { args, .. }
        | GpuExpr::StructCompose { args, .. }
        | GpuExpr::Math { args, .. }
        | GpuExpr::Call { args, .. } => {
            for a in args {
                remap_params_expr(a, map);
            }
        }
        GpuExpr::Sample { texture, sampler, args, .. } => {
            remap_params_expr(texture, map);
            remap_params_expr(sampler, map);
            for a in args { remap_params_expr(a, map); }
        }
        GpuExpr::Load { texture, coord, level } => {
            remap_params_expr(texture, map);
            remap_params_expr(coord, map);
            remap_params_expr(level, map);
        }
            GpuExpr::IfElse { cond, then_body, then_value, else_body, else_value, .. } => {
            remap_params_expr(cond, map);
            for stmt in then_body { remap_params_stmt(stmt, map); }
            remap_params_expr(then_value, map);
            for stmt in else_body { remap_params_stmt(stmt, map); }
            remap_params_expr(else_value, map);
        }
        GpuExpr::MatrixCompose { columns, .. } => {
            for c in columns {
                remap_params_expr(c, map);
            }
        }
        GpuExpr::Field { base, .. } | GpuExpr::Swizzle { base, .. } => remap_params_expr(base, map),
        GpuExpr::Index { base, index } => {
            remap_params_expr(base, map);
            remap_params_expr(index, map);
        }
        GpuExpr::Located { expr: e, .. }
        | GpuExpr::Unary { expr: e, .. }
        | GpuExpr::Cast { expr: e, .. } => remap_params_expr(e, map),
        GpuExpr::Binary { lhs, rhs, .. } => {
            remap_params_expr(lhs, map);
            remap_params_expr(rhs, map);
        }
        GpuExpr::Select {
            cond,
            then_val,
            else_val,
        } => {
            remap_params_expr(cond, map);
            remap_params_expr(then_val, map);
            remap_params_expr(else_val, map);
        }
        _ => {}
    }
}
