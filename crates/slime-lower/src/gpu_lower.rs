//! Lowers checked Slime `@gpu(vertex|fragment|compute)` entry points, pure helper functions,
//! shared `@copy` structs, `@uniform`/`@storage` bindings, and SoA vertex column views into
//! [`slime_gpu::GpuModule`].

use std::collections::{HashMap, HashSet};

use slime_check::{CheckResult, FloatTy, IntTy, Ty, VecElem};
use slime_diagnostics::{Diagnostic, Span};
use slime_gpu::{
    GpuAddressSpace, GpuBinaryOp, GpuBuiltin, GpuExpr, GpuFuncId, GpuFunction, GpuGlobalId,
    GpuGlobalVar, GpuIoBinding, GpuLiteral, GpuMathFn, GpuModule, GpuParam, GpuPlace, GpuPlaceProj,
    GpuPlaceRoot, GpuReturn, GpuSampleMode, GpuScalar, GpuSoaVertexColumn, GpuStage, GpuStmt,
    GpuStructDef, GpuStructField, GpuStructId, GpuTextureKind, GpuType, GpuUnaryOp, GpuVecSize,
};
use slime_hir::{
    BuiltinSym, DefId, GpuStage as HirGpuStage, HirBlock, HirExpr, HirExprKind, HirFn, HirId,
    HirMatchArm, HirModule, HirPattern, HirPatternKind, HirStmt, HirStmtKind, HirType, HirTypeKind,
    LocalId, Resolution, StorageAccess,
};
use slime_syntax::ast::{AssignOp, BinaryOp, Literal, ParamMode, UnaryOp};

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
        global_by_param: HashMap::new(),
        diagnostics: Vec::new(),
        next_binding: 0,
        soa_seen: HashSet::new(),
        uniforms: HashMap::new(),
        handles: HashMap::new(),
    };

    let mut fn_ids: Vec<DefId> = hir.fns.keys().copied().collect();
    fn_ids.sort();
    for fid in fn_ids {
        if let Some(f) = hir.fns.get(&fid).cloned() {
            if f.attrs.gpu_stage.is_some() {
                lower.lower_gpu_entry(&f);
            }
        }
    }

    if !lower.diagnostics.is_empty() {
        return Err(lower.diagnostics);
    }
    Ok(lower.module)
}

struct GpuLowerer<'a> {
    hir: &'a HirModule,
    check: &'a CheckResult,
    module: GpuModule,
    struct_map: HashMap<DefId, GpuStructId>,
    func_map: HashMap<DefId, GpuFuncId>,
    global_by_param: HashMap<LocalId, GpuGlobalId>,
    diagnostics: Vec<Diagnostic>,
    next_binding: u32,
    soa_seen: HashSet<(String, String)>,
    /// `@uniform` bindings by name and type: entry points naming the same one share it.
    uniforms: HashMap<(String, GpuType), GpuGlobalId>,
    /// Texture and sampler bindings by `(group, slot, type)`.
    handles: HashMap<(u32, u32, GpuType), GpuGlobalId>,
}

/// What to do with the value of a block or expression in statement position.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tail {
    /// Evaluate for effect only.
    Discard,
    /// Return it from the function.
    Return,
    /// Store it in a local.
    Into(u32),
}

struct FnCtx {
    param_index: HashMap<LocalId, u32>,
    local_index: HashMap<LocalId, u32>,
    next_local: u32,
    /// Tracks which fields of vertex input struct params were actually read (for SoA column pruning).
    vert_param_struct: HashMap<LocalId, (String, DefId)>,
    used_vert_fields: HashSet<(String, String)>,
    /// Statements an expression needs run before the statement that holds it.
    hoisted: Vec<GpuStmt>,
}

impl FnCtx {
    fn new() -> Self {
        Self {
            param_index: HashMap::new(),
            local_index: HashMap::new(),
            next_local: 0,
            vert_param_struct: HashMap::new(),
            used_vert_fields: HashSet::new(),
            hoisted: Vec::new(),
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
        self.struct_map.insert(def_id, placeholder);
        let mut fields = Vec::new();
        for f in &sdef.fields {
            let ty = self.lower_hir_type(&f.ty, f.span)?;
            let binding = if let Some(loc) = f.attrs.location {
                Some(GpuIoBinding::Location(loc))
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
        if let Some(&id) = self.func_map.get(&def_id) {
            return Some(id);
        }
        let f = self.hir.fns.get(&def_id)?.clone();
        let mut ctx = FnCtx::new();
        let mut params = Vec::new();
        for p in &f.params {
            let hty = p.ty.as_ref()?;
            let ty = self.lower_hir_type(hty, p.span)?;
            if p.mode == ParamMode::Mut {
                self.unsupported(p.span, "`mut` parameters");
            }
            // A helper's `@uniform` parameter reads the binding directly instead of a copy.
            if p.attrs.is_uniform {
                let gid = self.uniform_global(&p.name, ty);
                self.global_by_param.insert(p.local, gid);
                continue;
            }
            ctx.param_index.insert(p.local, params.len() as u32);
            params.push(GpuParam {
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
        // Reserve function slot first to avoid duplicate lowering (cycles caught by slime-gpu validator).
        let fid = self.module.add_function(GpuFunction {
            name: f.name.clone(),
            params,
            ret: GpuReturn {
                ty: ret_ty,
                binding: None,
            },
            stage: None,
            workgroup_size: None,
            body: Vec::new(),
        });
        self.func_map.insert(def_id, fid);

        if let Some(ref body) = f.body {
            let tail = if self.module.functions[fid.0 as usize].ret.ty == GpuType::Unit {
                Tail::Discard
            } else {
                Tail::Return
            };
            let stmts = self.lower_block(body, &mut ctx, tail);
            self.module.functions[fid.0 as usize].body = stmts;
        }
        Some(fid)
    }

    fn lower_gpu_entry(&mut self, f: &HirFn) {
        let Some(hir_stage) = f.attrs.gpu_stage else {
            return;
        };
        let stage = match hir_stage {
            HirGpuStage::Vertex => GpuStage::Vertex,
            HirGpuStage::Fragment => GpuStage::Fragment,
            HirGpuStage::Compute => GpuStage::Compute,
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

            // `@uniform` and `@storage(...)` become module-level resource bindings in group 0.
            if p.attrs.is_uniform || p.attrs.storage.is_some() {
                let space = if p.attrs.is_uniform {
                    GpuAddressSpace::Uniform
                } else if p.attrs.storage == Some(StorageAccess::ReadWrite) {
                    GpuAddressSpace::StorageReadWrite
                } else {
                    GpuAddressSpace::StorageRead
                };
                if space == GpuAddressSpace::Uniform {
                    let gid = self.uniform_global(&p.name, ty);
                    self.global_by_param.insert(p.local, gid);
                    continue;
                }
                let binding = self.next_binding;
                self.next_binding += 1;
                let source_table = if p.attrs.storage.is_some() {
                    Some("particles".to_owned())
                } else {
                    None
                };
                let source_column = if p.attrs.storage.is_some() {
                    Some(p.name.clone())
                } else {
                    None
                };
                let gid = self.module.add_global(GpuGlobalVar {
                    name: p.name.clone(),
                    group: 0,
                    binding,
                    space,
                    ty,
                    source_table,
                    source_column,
                });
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
                            name: p.name.clone(),
                            ty,
                            binding: None,
                        });
                        continue;
                    }
                }
            }

            let binding = if let Some(loc) = p.attrs.location {
                Some(GpuIoBinding::Location(loc))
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
                name: p.name.clone(),
                ty,
                binding,
            });
        }

        let (ret_ty, ret_binding) = if let Some(ref r) = f.ret {
            let ty = self.lower_hir_type(r, r.span).unwrap_or(GpuType::Unit);
            let binding = if let Some(loc) = r.attrs.location {
                Some(GpuIoBinding::Location(loc))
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
            let tail = if ret_ty == GpuType::Unit { Tail::Discard } else { Tail::Return };
            self.lower_block(body, &mut ctx, tail)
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
        self.func_map.insert(f.def_id, fid);
    }

    /// The shared binding for `@uniform name: ty`.
    fn uniform_global(&mut self, name: &str, ty: GpuType) -> GpuGlobalId {
        let key = (name.to_owned(), ty.clone());
        if let Some(&gid) = self.uniforms.get(&key) {
            return gid;
        }
        let binding = self.next_binding;
        self.next_binding += 1;
        let gid = self.module.add_global(GpuGlobalVar {
            name: name.to_owned(),
            group: 0,
            binding,
            space: GpuAddressSpace::Uniform,
            ty,
            source_table: None,
            source_column: None,
        });
        self.uniforms.insert(key, gid);
        gid
    }

    /// The texture (`group` 1) or sampler (`group` 2) binding at `slot`.
    fn handle_global(&mut self, group: u32, slot: u32, ty: GpuType) -> GpuGlobalId {
        let key = (group, slot, ty.clone());
        if let Some(&gid) = self.handles.get(&key) {
            return gid;
        }
        let stem = match ty {
            GpuType::Texture(GpuTextureKind::Float2d) => "tex",
            GpuType::Texture(GpuTextureKind::FloatCube) => "cube",
            GpuType::Texture(GpuTextureKind::Depth2d) => "depth",
            GpuType::Sampler { comparison: true } => "compare",
            _ => "samp",
        };
        let gid = self.module.add_global(GpuGlobalVar {
            name: format!("{stem}{slot}"),
            group,
            binding: slot,
            space: GpuAddressSpace::Handle,
            ty,
            source_table: None,
            source_column: None,
        });
        self.handles.insert(key, gid);
        gid
    }

    /// Reports something the shader backend can't express, instead of dropping it.
    fn unsupported(&mut self, span: Span, what: &str) -> GpuExpr {
        self.diagnostics.push(
            Diagnostic::error(format!("{what} can't be used in `@gpu` code"))
                .with_code("E0511")
                .with_primary(span, "not supported on the GPU"),
        );
        GpuExpr::Literal(GpuLiteral::F32(0.0))
    }

    fn lower_block(&mut self, block: &HirBlock, ctx: &mut FnCtx, tail: Tail) -> Vec<GpuStmt> {
        let saved = std::mem::take(&mut ctx.hoisted);
        let mut out = Vec::new();
        for s in &block.stmts {
            self.lower_stmt(s, ctx, &mut out);
        }
        if let Some(ref t) = block.tail {
            self.lower_tail(t, ctx, tail, &mut out);
        }
        ctx.hoisted = saved;
        out
    }

    /// Lowers `expr` in statement position, sending its value to `tail`.
    fn lower_tail(&mut self, expr: &HirExpr, ctx: &mut FnCtx, tail: Tail, out: &mut Vec<GpuStmt>) {
        match &expr.kind {
            HirExprKind::If { cond, then_branch, else_branch } => {
                let cond = self.lower_expr(cond, ctx);
                out.append(&mut ctx.hoisted);
                let then_body = self.lower_block(then_branch, ctx, tail);
                let else_body = self.lower_else(else_branch.as_deref(), ctx, tail);
                out.push(GpuStmt::If { cond, then_body, else_body });
            }
            HirExprKind::Block(b) => {
                let stmts = self.lower_block(b, ctx, tail);
                out.extend(stmts);
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.lower_match(scrutinee, arms, ctx, tail, out);
            }
            HirExprKind::Return(val) => {
                let v = val.as_ref().map(|e| self.lower_expr(e, ctx));
                out.append(&mut ctx.hoisted);
                out.push(GpuStmt::Return(v));
            }
            HirExprKind::Break(None) => out.push(GpuStmt::Break),
            HirExprKind::Break(Some(_)) => {
                self.unsupported(expr.span, "`break` with a value");
            }
            HirExprKind::Continue => out.push(GpuStmt::Continue),
            HirExprKind::While { cond, body } => {
                let cond = self.lower_expr(cond, ctx);
                let mut pre = std::mem::take(&mut ctx.hoisted);
                let mut body = self.lower_block(body, ctx, Tail::Discard);
                if pre.is_empty() {
                    out.push(GpuStmt::For { init: None, cond, step: None, body });
                } else {
                    pre.push(GpuStmt::If {
                        cond,
                        then_body: Vec::new(),
                        else_body: vec![GpuStmt::Break],
                    });
                    pre.append(&mut body);
                    out.push(GpuStmt::Loop { body: pre, continuing: Vec::new() });
                }
            }
            HirExprKind::Loop(body) => {
                let body = self.lower_block(body, ctx, Tail::Discard);
                out.push(GpuStmt::Loop { body, continuing: Vec::new() });
            }
            HirExprKind::For { binders, iter, body } => {
                self.lower_for(expr, binders, iter, body, ctx, out);
            }
            HirExprKind::Tuple(items) if items.is_empty() => {}
            HirExprKind::Call { callee, .. } if self.intrinsic_name(callee) == Some("discard") => {
                out.push(GpuStmt::Discard);
            }
            _ => {
                let e = self.lower_expr(expr, ctx);
                out.append(&mut ctx.hoisted);
                out.push(match tail {
                    Tail::Return => GpuStmt::Return(Some(e)),
                    Tail::Into(id) => GpuStmt::Assign { target: GpuPlace::local(id), value: e },
                    Tail::Discard => GpuStmt::Expr(e),
                });
            }
        }
    }

    fn lower_else(&mut self, e: Option<&HirExpr>, ctx: &mut FnCtx, tail: Tail) -> Vec<GpuStmt> {
        let mut out = Vec::new();
        if let Some(e) = e {
            let saved = std::mem::take(&mut ctx.hoisted);
            self.lower_tail(e, ctx, tail, &mut out);
            ctx.hoisted = saved;
        }
        out
    }

    /// `for i in a..b` over a scalar integer range.
    fn lower_for(
        &mut self,
        expr: &HirExpr,
        binders: &[(bool, HirPattern)],
        iter: &HirExpr,
        body: &HirBlock,
        ctx: &mut FnCtx,
        out: &mut Vec<GpuStmt>,
    ) {
        let HirExprKind::Range { start: Some(start), end: Some(end), inclusive } = &iter.kind else {
            self.unsupported(iter.span, "`for` over anything but a range `a..b`");
            return;
        };
        let ty = self.expr_ty(start).or_else(|| self.expr_ty(end));
        let one = match ty {
            Some(GpuType::Scalar(GpuScalar::U32)) => GpuLiteral::U32(1),
            Some(GpuType::Scalar(GpuScalar::I32)) => GpuLiteral::I32(1),
            _ => {
                self.unsupported(iter.span, "`for` over a range that isn't `i32` or `u32`");
                return;
            }
        };
        let ty = ty.unwrap_or(GpuType::i32());
        let (id, name) = match binders {
            [(_, HirPattern { kind: HirPatternKind::Binding { local, name, .. }, .. })] => {
                (ctx.alloc_local(*local), name.clone())
            }
            [(_, HirPattern { kind: HirPatternKind::Wildcard, .. })] => {
                (ctx.alloc_synth_local(), "i".to_owned())
            }
            _ => {
                self.unsupported(expr.span, "this `for` pattern");
                return;
            }
        };
        let init = self.lower_expr(start, ctx);
        let end = self.lower_expr(end, ctx);
        out.append(&mut ctx.hoisted);
        // The end is evaluated once, before the loop, as on the CPU.
        let end = if matches!(end, GpuExpr::Literal(_)) {
            end
        } else {
            let end_id = ctx.alloc_synth_local();
            out.push(GpuStmt::Let {
                id: end_id,
                name: format!("{name}_end"),
                ty: ty.clone(),
                init: end,
                mutable: false,
            });
            GpuExpr::Local(end_id)
        };
        let body = self.lower_block(body, ctx, Tail::Discard);
        out.push(GpuStmt::For {
            init: Some(Box::new(GpuStmt::Let { id, name, ty, init, mutable: true })),
            cond: GpuExpr::Binary {
                op: if *inclusive { GpuBinaryOp::Le } else { GpuBinaryOp::Lt },
                lhs: Box::new(GpuExpr::Local(id)),
                rhs: Box::new(end),
            },
            step: Some(Box::new(GpuStmt::Assign {
                target: GpuPlace::local(id),
                value: GpuExpr::Binary {
                    op: GpuBinaryOp::Add,
                    lhs: Box::new(GpuExpr::Local(id)),
                    rhs: Box::new(GpuExpr::Literal(one)),
                },
            })),
            body,
        });
    }

    /// `match` on a scalar with literal, range and `_` patterns, as a chain of tests.
    fn lower_match(
        &mut self,
        scrutinee: &HirExpr,
        arms: &[HirMatchArm],
        ctx: &mut FnCtx,
        tail: Tail,
        out: &mut Vec<GpuStmt>,
    ) {
        let Some(ty @ GpuType::Scalar(_)) = self.expr_ty(scrutinee) else {
            self.unsupported(scrutinee.span, "`match` on anything but a number or `bool`");
            return;
        };
        let init = self.lower_expr(scrutinee, ctx);
        out.append(&mut ctx.hoisted);
        let id = ctx.alloc_synth_local();
        out.push(GpuStmt::Let { id, name: "matched".into(), ty: ty.clone(), init, mutable: false });
        let stmts = self.lower_arms(id, &ty, arms, ctx, tail);
        out.extend(stmts);
    }

    fn lower_arms(
        &mut self,
        id: u32,
        ty: &GpuType,
        arms: &[HirMatchArm],
        ctx: &mut FnCtx,
        tail: Tail,
    ) -> Vec<GpuStmt> {
        let Some((arm, rest)) = arms.split_first() else {
            return Vec::new();
        };
        if let HirPatternKind::Binding { local, .. } = &arm.pattern.kind {
            ctx.local_index.insert(*local, id);
        }
        let mut test = self.pattern_test(id, ty, &arm.pattern);
        let mut out = Vec::new();
        if let Some(guard) = &arm.guard {
            let g = self.lower_expr(guard, ctx);
            out.append(&mut ctx.hoisted);
            test = Some(match test {
                Some(t) => GpuExpr::Binary {
                    op: GpuBinaryOp::And,
                    lhs: Box::new(t),
                    rhs: Box::new(g),
                },
                None => g,
            });
        }
        let mut body = Vec::new();
        self.lower_tail(&arm.body, ctx, tail, &mut body);
        // The last arm is reached only when it matches: `match` is exhaustive.
        match test {
            Some(cond) if !rest.is_empty() => {
                let else_body = self.lower_arms(id, ty, rest, ctx, tail);
                out.push(GpuStmt::If { cond, then_body: body, else_body });
            }
            _ => out.extend(body),
        }
        out
    }

    /// The condition under which `pat` matches local `id`; `None` when it always does.
    fn pattern_test(&mut self, id: u32, ty: &GpuType, pat: &HirPattern) -> Option<GpuExpr> {
        let cmp = |op, v| GpuExpr::Binary {
            op,
            lhs: Box::new(GpuExpr::Local(id)),
            rhs: Box::new(v),
        };
        match &pat.kind {
            HirPatternKind::Wildcard | HirPatternKind::Binding { subpattern: None, .. } => None,
            HirPatternKind::Literal { lit, negated } => {
                Some(cmp(GpuBinaryOp::Eq, literal_value(lit, *negated, Some(ty))))
            }
            HirPatternKind::Range { start, end, inclusive } => {
                let mut test = None;
                for (p, op) in [
                    (start, GpuBinaryOp::Ge),
                    (end, if *inclusive { GpuBinaryOp::Le } else { GpuBinaryOp::Lt }),
                ] {
                    let Some(p) = p else { continue };
                    let HirPatternKind::Literal { lit, negated } = &p.kind else {
                        return Some(self.unsupported(pat.span, "this pattern"));
                    };
                    let t = cmp(op, literal_value(lit, *negated, Some(ty)));
                    test = Some(match test {
                        Some(prev) => GpuExpr::Binary {
                            op: GpuBinaryOp::And,
                            lhs: Box::new(prev),
                            rhs: Box::new(t),
                        },
                        None => t,
                    });
                }
                test
            }
            _ => Some(self.unsupported(pat.span, "this pattern")),
        }
    }

    fn lower_stmt(&mut self, stmt: &HirStmt, ctx: &mut FnCtx, out: &mut Vec<GpuStmt>) {
        match &stmt.kind {
            HirStmtKind::Let { is_mut, pattern, init, .. } => {
                let (local, name) = match &pattern.kind {
                    HirPatternKind::Binding { local, name, .. } => (Some(*local), name.clone()),
                    HirPatternKind::Wildcard => (None, "unused".to_owned()),
                    _ => {
                        self.unsupported(pattern.span, "destructuring `let`");
                        return;
                    }
                };
                let init_expr = self.lower_expr(init, ctx);
                let Some(ty) = self.expr_ty(init) else {
                    self.unsupported(init.span, "a value of this type");
                    return;
                };
                out.append(&mut ctx.hoisted);
                let id = match local {
                    Some(l) => ctx.alloc_local(l),
                    None => ctx.alloc_synth_local(),
                };
                out.push(GpuStmt::Let { id, name, ty, init: init_expr, mutable: *is_mut });
            }
            HirStmtKind::Assign { target, op, value } => {
                let rhs = self.lower_expr(value, ctx);
                let Some(place) = self.lower_place(target, ctx) else {
                    self.unsupported(target.span, "assigning to this");
                    return;
                };
                let val = if matches!(op, AssignOp::Assign) {
                    rhs
                } else {
                    let bop = match op {
                        AssignOp::Assign | AssignOp::AddAssign => GpuBinaryOp::Add,
                        AssignOp::SubAssign => GpuBinaryOp::Sub,
                        AssignOp::MulAssign => GpuBinaryOp::Mul,
                        AssignOp::DivAssign => GpuBinaryOp::Div,
                        AssignOp::RemAssign => GpuBinaryOp::Rem,
                        AssignOp::BitAndAssign => GpuBinaryOp::BitAnd,
                        AssignOp::BitOrAssign => GpuBinaryOp::BitOr,
                        AssignOp::BitXorAssign => GpuBinaryOp::BitXor,
                        AssignOp::ShlAssign => GpuBinaryOp::Shl,
                        AssignOp::ShrAssign => GpuBinaryOp::Shr,
                    };
                    let cur = self.lower_expr(target, ctx);
                    let (tt, vt) = (self.expr_ty(target), self.expr_ty(value));
                    binary(bop, cur, tt, rhs, vt)
                };
                out.append(&mut ctx.hoisted);
                out.push(GpuStmt::Assign { target: place, value: val });
            }
            HirStmtKind::Expr { expr, .. } => self.lower_tail(expr, ctx, Tail::Discard, out),
            HirStmtKind::Item => {}
        }
    }

    fn expr_ty(&mut self, e: &HirExpr) -> Option<GpuType> {
        let t = self.check.expr_types.get(&e.id).cloned()?;
        self.lower_checked_ty(&t)
    }

    /// The name after `gpu_` when `callee` is a declared shader intrinsic: a function whose
    /// name starts with `gpu_`, possibly mangled behind its package's name. A trailing digit
    /// only tells overloads apart (`gpu_fract`, `gpu_fract2`).
    fn intrinsic_name(&self, callee: &HirExpr) -> Option<&'a str> {
        let HirExprKind::Path { res: Resolution::Def(id), .. } = &callee.kind else {
            return None;
        };
        let hir: &'a HirModule = self.hir;
        let name = &hir.fns.get(id)?.name;
        let short = name.rsplit("__").next()?.strip_prefix("gpu_")?;
        if short == "atan2" {
            return Some(short);
        }
        Some(short.trim_end_matches(|c: char| c.is_ascii_digit()))
    }

    /// `u32` value of a literal or a constant: texture slots must be known at compile time.
    fn const_slot(&self, e: &HirExpr) -> Option<u32> {
        match &e.kind {
            HirExprKind::Literal(Literal::Int { text, base, .. }) => {
                u32::from_str_radix(&text.replace('_', ""), base.radix()).ok()
            }
            HirExprKind::Path { res: Resolution::Def(id), .. } => {
                self.const_slot(self.hir.consts.get(id)?.value.as_ref()?)
            }
            _ => None,
        }
    }

    /// Lowers a call to `gpu_<name>`; `None` when `name` isn't an intrinsic.
    fn lower_intrinsic(
        &mut self,
        name: &str,
        expr: &HirExpr,
        args: &[slime_hir::HirCallArg],
        ctx: &mut FnCtx,
    ) -> Option<GpuExpr> {
        let (kind, comparison, mode) = match name {
            "tex" => (GpuTextureKind::Float2d, false, GpuSampleMode::Auto),
            "tex_lod" => (GpuTextureKind::Float2d, false, GpuSampleMode::Level),
            "cube" => (GpuTextureKind::FloatCube, false, GpuSampleMode::Auto),
            "cube_lod" => (GpuTextureKind::FloatCube, false, GpuSampleMode::Level),
            "shadow" => (GpuTextureKind::Depth2d, true, GpuSampleMode::Compare),
            _ => {
                let func = map_math_fn(name)?;
                let mut gargs = Vec::new();
                for a in args {
                    gargs.push((self.lower_expr(&a.value, ctx), self.expr_ty(&a.value)));
                }
                return Some(math(func, gargs));
            }
        };
        let want = if mode == GpuSampleMode::Auto { 3 } else { 4 };
        let slots = (args.len() == want)
            .then(|| Some((self.const_slot(&args[0].value)?, self.const_slot(&args[1].value)?)))
            .flatten();
        let Some((slot, samp)) = slots else {
            return Some(self.unsupported(
                expr.span,
                "a texture call whose slot and sampler aren't literals or constants",
            ));
        };
        let texture = self.handle_global(1, slot, GpuType::Texture(kind));
        let sampler = self.handle_global(2, samp, GpuType::Sampler { comparison });
        let args = args[2..].iter().map(|a| self.lower_expr(&a.value, ctx)).collect();
        Some(GpuExpr::Sample { texture, sampler, mode, args })
    }

    /// Runs `expr` as statements ahead of the current one and yields the local with its value.
    fn hoist(&mut self, expr: &HirExpr, ctx: &mut FnCtx) -> GpuExpr {
        let Some(ty) = self.expr_ty(expr) else {
            return self.unsupported(expr.span, "a value of this type");
        };
        let id = ctx.alloc_synth_local();
        let init = self.zero_expr(&ty);
        let mut stmts = std::mem::take(&mut ctx.hoisted);
        stmts.push(GpuStmt::Let { id, name: "value".into(), ty, init, mutable: true });
        self.lower_tail(expr, ctx, Tail::Into(id), &mut stmts);
        ctx.hoisted = stmts;
        GpuExpr::Local(id)
    }

    fn zero_expr(&mut self, ty: &GpuType) -> GpuExpr {
        match ty {
            GpuType::Struct(sid) => {
                let tys: Vec<GpuType> =
                    self.module.structs[sid.0 as usize].fields.iter().map(|f| f.ty.clone()).collect();
                GpuExpr::StructCompose {
                    struct_id: *sid,
                    args: tys.iter().map(|t| self.zero_expr(t)).collect(),
                }
            }
            GpuType::Array { elem, len } => GpuExpr::ArrayCompose {
                elem: (**elem).clone(),
                args: (0..*len).map(|_| self.zero_expr(elem)).collect(),
            },
            GpuType::Matrix { cols, rows } => GpuExpr::MatrixCompose {
                cols: *cols,
                rows: *rows,
                columns: (0..cols.count())
                    .map(|_| {
                        self.zero_expr(&GpuType::Vector { size: *rows, scalar: GpuScalar::F32 })
                    })
                    .collect(),
            },
            other => zero_expr_for_type(other),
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
                    let fidx = if let Some(Ty::Vec(..)) = self.check.expr_types.get(&base.id) {
                        // Only one component at a time can be stored to.
                        let [c] = swizzle_components(field)[..] else { return None };
                        u32::from(c)
                    } else {
                        self.field_index_for_expr(base.id, field)?
                    };
                    projs.push(GpuPlaceProj::Field(fidx));
                    cur = base;
                }
                _ => return None,
            }
        }
    }

    fn lower_expr(&mut self, expr: &HirExpr, ctx: &mut FnCtx) -> GpuExpr {
        match &expr.kind {
            HirExprKind::Literal(lit) => {
                if matches!(lit, Literal::Bool(_) | Literal::Int { .. } | Literal::Float { .. }) {
                    let ty = self.expr_ty(expr);
                    literal_value(lit, false, ty.as_ref())
                } else {
                    self.unsupported(expr.span, "this literal")
                }
            }
            HirExprKind::Path {
                res: Resolution::Local(lid),
                ..
            } => {
                if let Some((pname, def)) = ctx.vert_param_struct.get(lid).cloned() {
                    // The whole vertex is used, so every column is.
                    for f in self.hir.structs.get(&def).map(|s| s.fields.as_slice()).unwrap_or(&[]) {
                        ctx.used_vert_fields.insert((pname.clone(), f.name.clone()));
                    }
                }
                if let Some(&gid) = self.global_by_param.get(lid) {
                    GpuExpr::Global(gid)
                } else if let Some(&lidx) = ctx.local_index.get(lid) {
                    GpuExpr::Local(lidx)
                } else if let Some(&pidx) = ctx.param_index.get(lid) {
                    GpuExpr::Param(pidx)
                } else {
                    self.unsupported(expr.span, "this name")
                }
            }
            HirExprKind::Path { res: Resolution::Def(id), .. } => {
                let konst = self.hir.consts.get(id).cloned();
                match konst.as_ref().and_then(|c| Some((c.value.as_ref()?, &c.ty))) {
                    Some((value, cty)) => match &value.kind {
                        // A constant's literal takes the constant's declared type.
                        HirExprKind::Literal(lit) => {
                            let ty = self.lower_hir_type(cty, expr.span);
                            literal_value(lit, false, ty.as_ref())
                        }
                        HirExprKind::Unary { op: UnaryOp::Neg, expr: inner } => match &inner.kind {
                            HirExprKind::Literal(lit) => {
                                let ty = self.lower_hir_type(cty, expr.span);
                                literal_value(lit, true, ty.as_ref())
                            }
                            _ => self.lower_expr(value, ctx),
                        },
                        _ => self.lower_expr(value, ctx),
                    },
                    None => self.unsupported(expr.span, "this name"),
                }
            }
            HirExprKind::Path { .. } => self.unsupported(expr.span, "this name"),
            HirExprKind::If { cond, then_branch, else_branch } => {
                // Two cheap values pick branchlessly; anything else runs as statements first.
                if let Some(HirExpr { kind: HirExprKind::Block(eb), .. }) = else_branch.as_deref() {
                    if let (Some(a), Some(b)) = (cheap_tail(then_branch), cheap_tail(eb)) {
                        if matches!(self.expr_ty(expr), Some(GpuType::Scalar(_))) {
                            return GpuExpr::Select {
                                cond: Box::new(self.lower_expr(cond, ctx)),
                                then_val: Box::new(self.lower_expr(a, ctx)),
                                else_val: Box::new(self.lower_expr(b, ctx)),
                            };
                        }
                    }
                }
                self.hoist(expr, ctx)
            }
            HirExprKind::Match { .. } | HirExprKind::Block(_) => self.hoist(expr, ctx),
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
                let (lt, rt) = (self.expr_ty(lhs), self.expr_ty(rhs));
                binary(gop, l, lt, r, rt)
            }
            HirExprKind::Field { base, field, .. } => {
                // Record vertex struct field access for zero-copy SoA column pruning!
                let vertex = match &base.kind {
                    HirExprKind::Path { res: Resolution::Local(lid), .. } => {
                        ctx.vert_param_struct.get(lid).cloned().zip(ctx.param_index.get(lid).copied())
                    }
                    _ => None,
                };
                let base_e = if let Some(((pname, _), idx)) = vertex {
                    ctx.used_vert_fields.insert((pname, field.clone()));
                    GpuExpr::Param(idx)
                } else {
                    self.lower_expr(base, ctx)
                };
                if let Some(Ty::Vec(_, _)) = self.check.expr_types.get(&base.id) {
                    let components = swizzle_components(field);
                    return GpuExpr::Swizzle {
                        base: Box::new(base_e),
                        components,
                    };
                }
                let Some(idx) = self.field_index_for_expr(base.id, field) else {
                    return self.unsupported(expr.span, "this field");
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
                    return self.unsupported(expr.span, "this struct");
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
                let bt = self.expr_ty(base);
                let base_e = self.lower_expr(base, ctx);
                if let Some(to) = cast_target(method) {
                    if args.is_empty() {
                        return GpuExpr::Cast { expr: Box::new(base_e), to };
                    }
                }
                let mut gargs = vec![(base_e, bt)];
                for a in args {
                    gargs.push((self.lower_expr(&a.value, ctx), self.expr_ty(&a.value)));
                }
                if let Some(mf) = map_math_fn(method) {
                    return math(mf, gargs);
                }
                // Shader integers always wrap.
                let wrapping = match method.as_str() {
                    "wrapping_add" => Some(GpuBinaryOp::Add),
                    "wrapping_sub" => Some(GpuBinaryOp::Sub),
                    "wrapping_mul" => Some(GpuBinaryOp::Mul),
                    _ => None,
                };
                if let (Some(op), Some((r, rt)), Some((l, lt))) = (wrapping, gargs.pop(), gargs.pop()) {
                    return binary(op, l, lt, r, rt);
                }
                self.unsupported(expr.span, &format!("`.{method}()`"))
            }
            HirExprKind::Call { callee, args, .. } => {
                if let Some(name) = self.intrinsic_name(callee) {
                    if let Some(e) = self.lower_intrinsic(name, expr, args, ctx) {
                        return e;
                    }
                }
                if let HirExprKind::Path {
                    segments,
                    res: Resolution::Builtin(sym),
                } = &callee.kind
                {
                    let mut gargs = Vec::new();
                    for a in args {
                        gargs.push((self.lower_expr(&a.value, ctx), self.expr_ty(&a.value)));
                    }
                    if let Some((size, scalar)) = builtin_vec_ctor(*sym) {
                        return GpuExpr::VectorCompose {
                            size,
                            scalar,
                            args: gargs.into_iter().map(|(e, _)| e).collect(),
                        };
                    }
                    let mat = match sym {
                        BuiltinSym::Mat2 => Some(GpuVecSize::Bi),
                        BuiltinSym::Mat3 => Some(GpuVecSize::Tri),
                        BuiltinSym::Mat4 => Some(GpuVecSize::Quad),
                        _ => None,
                    };
                    if let Some(n) = mat {
                        if gargs.len() == n.count() as usize {
                            return GpuExpr::MatrixCompose {
                                cols: n,
                                rows: n,
                                columns: gargs.into_iter().map(|(e, _)| e).collect(),
                            };
                        }
                    }
                    if let Some(mf) = segments.first().and_then(|n| map_math_fn(n)) {
                        return math(mf, gargs);
                    }
                }
                if let HirExprKind::Path {
                    res: Resolution::Def(def_id),
                    ..
                } = &callee.kind
                {
                    if let Some(fid) = self.ensure_helper(*def_id) {
                        let by_binding: Vec<bool> = self.hir.fns[def_id]
                            .params
                            .iter()
                            .map(|p| p.attrs.is_uniform)
                            .collect();
                        let mut gargs = Vec::new();
                        for (i, a) in args.iter().enumerate() {
                            // `@uniform` parameters of helpers read the binding itself.
                            if by_binding.get(i) == Some(&true) {
                                let passed = self.lower_expr(&a.value, ctx);
                                if !matches!(passed, GpuExpr::Global(_)) {
                                    self.unsupported(
                                        a.value.span,
                                        "passing anything but the uniform itself to a `@uniform` parameter",
                                    );
                                }
                                continue;
                            }
                            gargs.push(self.lower_expr(&a.value, ctx));
                        }
                        return GpuExpr::Call {
                            func: fid,
                            args: gargs,
                        };
                    }
                }
                self.unsupported(expr.span, "this call")
            }
            _ => self.unsupported(expr.span, "this expression"),
        }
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
            HirTypeKind::Named { res, name, .. } => match res {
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
            Ty::Array(elem, Some(len)) => Some(GpuType::array(self.lower_checked_ty(elem)?, *len as u32)),
            Ty::Slice(elem) => Some(GpuType::runtime_array(self.lower_checked_ty(elem)?)),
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
        "len_sq" => GpuMathFn::LengthSq,
        "normalize" => GpuMathFn::Normalize,
        "mix" | "lerp" => GpuMathFn::Mix,
        "smoothstep" => GpuMathFn::Smoothstep,
        "step" => GpuMathFn::Step,
        "sin" => GpuMathFn::Sin,
        "cos" => GpuMathFn::Cos,
        "tan" => GpuMathFn::Tan,
        "atan2" => GpuMathFn::Atan2,
        "pow" => GpuMathFn::Pow,
        "exp" => GpuMathFn::Exp,
        "log" => GpuMathFn::Log,
        "sqrt" => GpuMathFn::Sqrt,
        "abs" => GpuMathFn::Abs,
        "floor" => GpuMathFn::Floor,
        "ceil" => GpuMathFn::Ceil,
        "round" => GpuMathFn::Round,
        "fract" => GpuMathFn::Fract,
        "sign" => GpuMathFn::Sign,
        "reflect" => GpuMathFn::Reflect,
        "inverse_sqrt" => GpuMathFn::InverseSqrt,
        "ddx" => GpuMathFn::Dpdx,
        "ddy" => GpuMathFn::Dpdy,
        "fwidth" => GpuMathFn::Fwidth,
        _ => return None,
    })
}

fn cast_target(method: &str) -> Option<GpuScalar> {
    Some(match method {
        "to_f32" => GpuScalar::F32,
        "to_i32" | "trunc_i32" => GpuScalar::I32,
        "to_u32" | "trunc_u32" => GpuScalar::U32,
        _ => return None,
    })
}

fn swizzle_components(field: &str) -> Vec<u8> {
    field
        .chars()
        .filter_map(|c| match c {
            'x' | 'r' => Some(0),
            'y' | 'g' => Some(1),
            'z' | 'b' => Some(2),
            'w' | 'a' => Some(3),
            _ => None,
        })
        .collect()
}

/// A number or `bool` literal as the type the checker gave it.
fn literal_value(lit: &Literal, negated: bool, ty: Option<&GpuType>) -> GpuExpr {
    GpuExpr::Literal(match lit {
        Literal::Bool(b) => GpuLiteral::Bool(*b),
        Literal::Int { text, suffix, base } => {
            let v = i64::from_str_radix(&text.replace('_', ""), base.radix()).unwrap_or(0);
            let v = if negated { -v } else { v };
            match ty {
                Some(GpuType::Scalar(GpuScalar::F32)) => GpuLiteral::F32(v as f32),
                Some(GpuType::Scalar(GpuScalar::U32)) => GpuLiteral::U32(v as u32),
                Some(_) => GpuLiteral::I32(v as i32),
                None if suffix.as_deref() == Some("u32") => GpuLiteral::U32(v as u32),
                None => GpuLiteral::I32(v as i32),
            }
        }
        Literal::Float { text, .. } => {
            let v: f32 = text.replace('_', "").parse().unwrap_or(0.0);
            GpuLiteral::F32(if negated { -v } else { v })
        }
        _ => GpuLiteral::F32(0.0),
    })
}

/// The tail of a statement-free block when it is cheap enough to evaluate either way.
fn cheap_tail(b: &HirBlock) -> Option<&HirExpr> {
    fn cheap(e: &HirExpr) -> bool {
        match &e.kind {
            HirExprKind::Literal(_) | HirExprKind::Path { .. } => true,
            HirExprKind::Field { base, .. } => cheap(base),
            HirExprKind::Unary { expr, .. } => cheap(expr),
            HirExprKind::Binary { lhs, rhs, .. } => cheap(lhs) && cheap(rhs),
            _ => false,
        }
    }
    let t = b.tail.as_deref()?;
    (b.stmts.is_empty() && cheap(t)).then_some(t)
}

fn splat_to(e: GpuExpr, size: GpuVecSize, scalar: GpuScalar) -> GpuExpr {
    GpuExpr::VectorCompose { size, scalar, args: vec![e] }
}

/// Binary operator, widening a scalar operand of `+ - / %` to match a vector one.
fn binary(
    op: GpuBinaryOp,
    l: GpuExpr,
    lt: Option<GpuType>,
    r: GpuExpr,
    rt: Option<GpuType>,
) -> GpuExpr {
    let mut lhs = l;
    let mut rhs = r;
    if matches!(op, GpuBinaryOp::Add | GpuBinaryOp::Sub | GpuBinaryOp::Div | GpuBinaryOp::Rem) {
        match (&lt, &rt) {
            (Some(GpuType::Vector { size, scalar }), Some(GpuType::Scalar(_))) => {
                rhs = splat_to(rhs, *size, *scalar);
            }
            (Some(GpuType::Scalar(_)), Some(GpuType::Vector { size, scalar })) => {
                lhs = splat_to(lhs, *size, *scalar);
            }
            _ => {}
        }
    }
    GpuExpr::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) }
}

/// Math call, widening scalar arguments to match a vector first argument.
fn math(func: GpuMathFn, args: Vec<(GpuExpr, Option<GpuType>)>) -> GpuExpr {
    let widen = match (func, args.first()) {
        (GpuMathFn::Mix, _) => None,
        (_, Some((_, Some(GpuType::Vector { size, scalar })))) => Some((*size, *scalar)),
        _ => None,
    };
    GpuExpr::Math {
        func,
        args: args
            .into_iter()
            .map(|(e, t)| match (widen, t) {
                (Some((size, scalar)), Some(GpuType::Scalar(_))) => splat_to(e, size, scalar),
                _ => e,
            })
            .collect(),
    }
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
            GpuStmt::Return(None) | GpuStmt::Break | GpuStmt::Continue | GpuStmt::Discard => {}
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
        | GpuExpr::Sample { args, .. }
        | GpuExpr::Call { args, .. } => {
            for a in args {
                remap_expr_param_to_local(a, param_idx, local_id);
            }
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
        GpuExpr::Unary { expr: e, .. } | GpuExpr::Cast { expr: e, .. } => {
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
        GpuStmt::Return(None) | GpuStmt::Break | GpuStmt::Continue | GpuStmt::Discard => {}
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
        | GpuExpr::Sample { args, .. }
        | GpuExpr::Call { args, .. } => {
            for a in args {
                remap_params_expr(a, map);
            }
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
        GpuExpr::Unary { expr: e, .. } | GpuExpr::Cast { expr: e, .. } => remap_params_expr(e, map),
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
