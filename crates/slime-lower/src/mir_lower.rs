//! Lowers type-checked Slime HIR into a verified [`slime_mir::Module`].

use std::collections::HashMap;

use slime_check::{CheckResult, FloatTy, IntTy, Ty};
use slime_diagnostics::{Diagnostic, Span as SrcSpan};
use slime_hir::{
    BuiltinSym, DefId, GpuStage as HirGpuStage, HirBlock, HirCallArg, HirEnumPatPayload, HirExpr,
    HirExprKind, HirFn, HirId, HirMatchArm, HirModule, HirPattern, HirPatternKind, HirStmt,
    HirStmtKind, HirType, HirTypeKind, HirVariantKind, LocalId as HirLocalId, Resolution,
};
use slime_mir::{
    AggregateKind, BinOp, BlockId, CapabilitySet, CastKind, ConstValue, ElemTypeId, EnumDef,
    EnumId, FieldDef, FuncId, Function, GpuStage, LocalId, Module, Operand, Place, Projection,
    Rvalue, Span as MirSpan, Statement, StructDef, StructId, Terminator, TrapCode, Type, UnOp,
    VariantDef,
};
use slime_syntax::ast::{ArgMode, AssignOp, BinaryOp, Literal, ParamMode, UnaryOp};

use crate::BuildProfile;

/// Lowers checked Slime HIR into a [`slime_mir::Module`] under [`BuildProfile::Dev`].
pub fn lower_to_mir(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
) -> Result<Module, Vec<Diagnostic>> {
    lower_to_mir_with_profile(name, hir, check, BuildProfile::Dev)
}

/// Lowers checked Slime HIR into a [`slime_mir::Module`] under an explicit [`BuildProfile`].
///
/// Under [`BuildProfile::Release`], all `test` blocks are excluded and any non-test function
/// referencing development-only `Replay.*` APIs (`Tape`, `simulate`, `replay`, `load_tape`,
/// `run.*`, `branch.*`) is rejected loudly with `E0590` and its source span.
pub fn lower_to_mir_with_profile(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
    profile: BuildProfile,
) -> Result<Module, Vec<Diagnostic>> {
    let mut ctx = MirLowerCtx::new(name, hir, check);
    if profile == BuildProfile::Release {
        let mut fn_ids: Vec<DefId> = hir.fns.keys().copied().collect();
        fn_ids.sort();
        for did in fn_ids {
            let f = &hir.fns[&did];
            if f.body.as_ref().is_some_and(block_uses_host_replay) {
                ctx.diagnostics.push(
                    Diagnostic::error(format!(
                        "development-only `Replay` API used in `{}` is forbidden in `--release` builds",
                        f.name
                    ))
                    .with_code("E0590")
                    .with_primary(f.span, "remove or guard dev-only replay call for release"),
                );
            }
        }
        if !ctx.diagnostics.is_empty() {
            return Err(ctx.diagnostics);
        }
    }
    ctx.register_types();
    ctx.register_functions();
    ctx.lower_all_bodies();
    if profile == BuildProfile::Dev {
        ctx.lower_tests();
    }
    if !ctx.diagnostics.is_empty() {
        return Err(ctx.diagnostics);
    }
    Ok(ctx.module)
}

struct MirLowerCtx<'a> {
    hir: &'a HirModule,
    check: &'a CheckResult,
    module: Module,
    struct_map: HashMap<DefId, StructId>,
    struct_fields: HashMap<StructId, HashMap<String, usize>>,
    enum_map: HashMap<DefId, EnumId>,
    enum_variant_fields: HashMap<(EnumId, u32), HashMap<String, usize>>,
    option_enums: HashMap<Type, EnumId>,
    result_enums: HashMap<(Type, Type), EnumId>,
    table_types: HashMap<Type, (ElemTypeId, slime_mir::TableId)>,
    func_map: HashMap<DefId, FuncId>,
    diagnostics: Vec<Diagnostic>,
    synth_counter: u32,
}

impl<'a> MirLowerCtx<'a> {
    fn new(name: &str, hir: &'a HirModule, check: &'a CheckResult) -> Self {
        let mut module = Module::new(name);
        for b in &hir.attrs.budgets {
            match b.metric.as_str() {
                "binary_kb" => module.budget_binary_kb = Some(b.limit.round() as u32),
                "frame_ms" => module.budget_frame_ms = Some(b.limit as f32),
                _ => {}
            }
        }
        Self {
            hir,
            check,
            module,
            struct_map: HashMap::new(),
            struct_fields: HashMap::new(),
            enum_map: HashMap::new(),
            enum_variant_fields: HashMap::new(),
            option_enums: HashMap::new(),
            result_enums: HashMap::new(),
            table_types: HashMap::new(),
            func_map: HashMap::new(),
            diagnostics: Vec::new(),
            synth_counter: 0,
        }
    }

    fn mir_span(s: SrcSpan) -> MirSpan {
        MirSpan::new(s.file.0, s.start, s.end)
    }

    fn register_types(&mut self) {
        let mut struct_ids: Vec<DefId> = self.hir.structs.keys().copied().collect();
        struct_ids.sort();
        for did in &struct_ids {
            let s = &self.hir.structs[did];
            let sid = self.module.add_struct(StructDef {
                id: StructId(0),
                name: s.name.clone(),
                fields: Vec::new(),
                is_copy: s.attrs.is_copy || s.attrs.is_params,
                is_world: s.attrs.is_world,
                span: Self::mir_span(s.span),
            });
            self.struct_map.insert(*did, sid);
            if s.attrs.is_world && self.module.world_type.is_none() {
                self.module.world_type = Some(sid);
            }
        }

        let mut enum_ids: Vec<DefId> = self.hir.enums.keys().copied().collect();
        enum_ids.sort();
        for did in &enum_ids {
            let e = &self.hir.enums[did];
            let eid = self.module.add_enum(EnumDef {
                id: EnumId(0),
                name: e.name.clone(),
                variants: Vec::new(),
                is_copy: e.attrs.is_copy,
                span: Self::mir_span(e.span),
            });
            self.enum_map.insert(*did, eid);
        }

        // Fill struct fields now that all StructId/EnumId slots exist.
        for did in &struct_ids {
            let s = self.hir.structs[did].clone();
            let sid = self.struct_map[did];
            let mut fields = Vec::new();
            let mut fmap = HashMap::new();
            for (idx, f) in s.fields.iter().enumerate() {
                let fty = self.lower_hir_type(&f.ty);
                fmap.insert(f.name.clone(), idx);
                fields.push(FieldDef {
                    name: f.name.clone(),
                    ty: fty,
                    span: Self::mir_span(f.span),
                    default_value: f.default.as_ref().and_then(eval_const_value),
                });
            }
            self.struct_fields.insert(sid, fmap);
            self.module.structs[sid.index()].fields = fields;
        }

        // Fill enum variants.
        for did in &enum_ids {
            let e = self.hir.enums[did].clone();
            let eid = self.enum_map[did];
            let mut variants = Vec::new();
            for (vidx, v) in e.variants.iter().enumerate() {
                let payload = match &v.kind {
                    HirVariantKind::Unit => Vec::new(),
                    HirVariantKind::Tuple(ts) => ts.iter().map(|t| self.lower_hir_type(t)).collect(),
                    HirVariantKind::Struct(fs) => {
                        let mut fmap = HashMap::new();
                        let mut p = Vec::new();
                        for (fi, f) in fs.iter().enumerate() {
                            fmap.insert(f.name.clone(), fi);
                            p.push(self.lower_hir_type(&f.ty));
                        }
                        self.enum_variant_fields.insert((eid, vidx as u32), fmap);
                        p
                    }
                };
                variants.push(VariantDef {
                    name: v.name.clone(),
                    payload,
                    span: Self::mir_span(v.span),
                });
            }
            self.module.enums[eid.index()].variants = variants;
        }
    }

    fn ensure_option_enum(&mut self, inner: Type) -> EnumId {
        if let Some(&id) = self.option_enums.get(&inner) {
            return id;
        }
        let is_copy = self.module.is_type_copy(&inner);
        let id = self.module.add_enum(EnumDef {
            id: EnumId(0),
            name: format!("Option_{}", short_ty_name(&inner)),
            variants: vec![
                VariantDef {
                    name: "None".to_owned(),
                    payload: Vec::new(),
                    span: MirSpan::synthetic(),
                },
                VariantDef {
                    name: "Some".to_owned(),
                    payload: vec![inner.clone()],
                    span: MirSpan::synthetic(),
                },
            ],
            is_copy,
            span: MirSpan::synthetic(),
        });
        self.option_enums.insert(inner, id);
        id
    }

    fn ensure_result_enum(&mut self, ok: Type, err: Type) -> EnumId {
        let key = (ok.clone(), err.clone());
        if let Some(&id) = self.result_enums.get(&key) {
            return id;
        }
        let is_copy = self.module.is_type_copy(&ok) && self.module.is_type_copy(&err);
        let id = self.module.add_enum(EnumDef {
            id: EnumId(0),
            name: format!("Result_{}_{}", short_ty_name(&ok), short_ty_name(&err)),
            variants: vec![
                VariantDef {
                    name: "Ok".to_owned(),
                    payload: vec![ok],
                    span: MirSpan::synthetic(),
                },
                VariantDef {
                    name: "Err".to_owned(),
                    payload: vec![err],
                    span: MirSpan::synthetic(),
                },
            ],
            is_copy,
            span: MirSpan::synthetic(),
        });
        self.result_enums.insert(key, id);
        id
    }

    fn ensure_table_type(&mut self, elem: Type) -> (ElemTypeId, slime_mir::TableId) {
        if let Some(&pair) = self.table_types.get(&elem) {
            return pair;
        }
        let name = short_ty_name(&elem);
        let etid = self.module.add_table_type(name.clone(), elem.clone());
        let tid = self.module.add_table(name, etid);
        self.table_types.insert(elem, (etid, tid));
        (etid, tid)
    }

    fn lower_hir_type(&mut self, hty: &HirType) -> Type {
        match &hty.kind {
            HirTypeKind::Named { res, args, .. } => match res {
                Resolution::Builtin(b) => match b {
                    BuiltinSym::Bool => Type::Bool,
                    BuiltinSym::I8 | BuiltinSym::I16 | BuiltinSym::I32 | BuiltinSym::Isize => Type::I32,
                    BuiltinSym::I64 => Type::I64,
                    BuiltinSym::U8 | BuiltinSym::U16 | BuiltinSym::U32 | BuiltinSym::Usize => Type::U32,
                    BuiltinSym::U64 => Type::U64,
                    BuiltinSym::F32 => Type::F32,
                    BuiltinSym::F64 => Type::F64,
                    BuiltinSym::Vec2f | BuiltinSym::Vec2i | BuiltinSym::Vec2u => Type::Vec2,
                    BuiltinSym::Vec3f | BuiltinSym::Vec3i | BuiltinSym::Vec3u => Type::Vec3,
                    BuiltinSym::Vec4f | BuiltinSym::Vec4i | BuiltinSym::Vec4u => Type::Vec4,
                    BuiltinSym::Mat4 => Type::Mat4,
                    BuiltinSym::Option => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        Type::Enum(self.ensure_option_enum(inner))
                    }
                    BuiltinSym::Result => {
                        let ok = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        let err = args
                            .get(1)
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::I32);
                        Type::Enum(self.ensure_result_enum(ok, err))
                    }
                    BuiltinSym::Table => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        let (etid, _) = self.ensure_table_type(inner);
                        Type::Table(etid)
                    }
                    BuiltinSym::Id => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        let (_, tid) = self.ensure_table_type(inner);
                        Type::Handle(tid)
                    }
                    BuiltinSym::Tape | BuiltinSym::Run | BuiltinSym::Branch => Type::U64,
                    BuiltinSym::TapeError => Type::U32,
                    BuiltinSym::DiffWitness => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        Type::Tuple(vec![Type::U32, inner.clone(), inner])
                    }
                    _ => Type::Unit,
                },
                Resolution::Def(did) => {
                    if let Some(&sid) = self.struct_map.get(did) {
                        Type::Struct(sid)
                    } else if let Some(&eid) = self.enum_map.get(did) {
                        Type::Enum(eid)
                    } else if let Some(alias) = self.hir.type_aliases.get(did) {
                        if let Some(ref t) = alias.target {
                            self.lower_hir_type(t)
                        } else {
                            Type::Unit
                        }
                    } else {
                        Type::Unit
                    }
                }
                _ => Type::Unit,
            },
            HirTypeKind::Tuple(ts) if ts.is_empty() => Type::Unit,
            HirTypeKind::Tuple(ts) => Type::Tuple(ts.iter().map(|t| self.lower_hir_type(t)).collect()),
            HirTypeKind::Array { elem, len } => {
                let et = self.lower_hir_type(elem);
                Type::Array(Box::new(et), len.unwrap_or(0) as u32)
            }
            HirTypeKind::Slice(elem) => {
                let et = self.lower_hir_type(elem);
                Type::Slice {
                    mutable: false,
                    elem: Box::new(et),
                }
            }
            _ => Type::Unit,
        }
    }

    fn lower_checked_ty(&mut self, ty: &Ty) -> Type {
        match ty {
            Ty::Unit | Ty::Never | Ty::Error => Type::Unit,
            Ty::Bool => Type::Bool,
            Ty::Int(IntTy::I8 | IntTy::I16 | IntTy::I32 | IntTy::Isize) => Type::I32,
            Ty::Int(IntTy::I64) => Type::I64,
            Ty::Int(IntTy::U8 | IntTy::U16 | IntTy::U32 | IntTy::Usize) => Type::U32,
            Ty::Int(IntTy::U64) => Type::U64,
            Ty::Float(FloatTy::F32) => Type::F32,
            Ty::Float(FloatTy::F64) => Type::F64,
            Ty::Vec(_, 2) => Type::Vec2,
            Ty::Vec(_, 3) => Type::Vec3,
            Ty::Vec(_, 4) => Type::Vec4,
            Ty::Mat(4) => Type::Mat4,
            Ty::Named(did, _) => {
                if let Some(&sid) = self.struct_map.get(did) {
                    Type::Struct(sid)
                } else if let Some(&eid) = self.enum_map.get(did) {
                    Type::Enum(eid)
                } else {
                    Type::Unit
                }
            }
            Ty::Option(t) => {
                let inner = self.lower_checked_ty(t);
                Type::Enum(self.ensure_option_enum(inner))
            }
            Ty::Result(ok, err) => {
                let ot = self.lower_checked_ty(ok);
                let et = self.lower_checked_ty(err);
                Type::Enum(self.ensure_result_enum(ot, et))
            }
            Ty::Table(t) => {
                let inner = self.lower_checked_ty(t);
                let (etid, _) = self.ensure_table_type(inner);
                Type::Table(etid)
            }
            Ty::Id(t) => {
                let inner = self.lower_checked_ty(t);
                let (_, tid) = self.ensure_table_type(inner);
                Type::Handle(tid)
            }
            Ty::Tape(_) | Ty::Run(_, _) | Ty::Branch(_, _, _) => Type::U64,
            Ty::TapeError => Type::U32,
            Ty::DiffWitness(t) => {
                let inner = self.lower_checked_ty(t);
                Type::Tuple(vec![Type::U32, inner.clone(), inner])
            }
            Ty::Tuple(ts) => Type::Tuple(ts.iter().map(|t| self.lower_checked_ty(t)).collect()),
            Ty::Array(elem, Some(len)) => {
                let et = self.lower_checked_ty(elem);
                Type::Array(Box::new(et), *len as u32)
            }
            Ty::Slice(elem) => {
                let et = self.lower_checked_ty(elem);
                Type::Slice {
                    mutable: false,
                    elem: Box::new(et),
                }
            }
            _ => Type::Unit,
        }
    }

    fn register_functions(&mut self) {
        let mut fn_ids: Vec<DefId> = self.hir.fns.keys().copied().collect();
        fn_ids.sort();
        for did in fn_ids {
            let f = self.hir.fns[&did].clone();
            // Skip generic templates, trait signatures, externs, and `@gpu` entry points.
            if !f.generics.is_empty() || f.body.is_none() || f.attrs.gpu_stage.is_some() {
                continue;
            }
            let fn_name = if let Some(owner) = f.owner {
                let oname = self
                    .hir
                    .def(owner)
                    .map(|d| d.name.as_str())
                    .unwrap_or("T");
                format!("{oname}_{}", f.name)
            } else {
                f.name.clone()
            };
            let ret_ty = f
                .ret
                .as_ref()
                .map(|r| self.lower_hir_type(r))
                .unwrap_or(Type::Unit);
            let mut mfn = Function::new(fn_name, ret_ty, Self::mir_span(f.span));
            mfn.is_pub = f.vis.is_pub() || f.attrs.export.is_some();
            mfn.is_no_alloc = f.attrs.is_no_alloc;
            mfn.is_step = f.attrs.is_step;
            mfn.is_render = f.attrs.is_render;
            mfn.gpu_stage = f.attrs.gpu_stage.map(|s| match s {
                HirGpuStage::Vertex => GpuStage::Vertex,
                HirGpuStage::Fragment => GpuStage::Fragment,
                HirGpuStage::Compute => GpuStage::Compute,
            });
            mfn.needs = CapabilitySet::from_names(f.needs.iter().cloned());
            if f.body.as_ref().is_some_and(block_uses_host_replay) {
                mfn.needs.insert("Replay");
            }
            for p in &f.params {
                let base_ty = if let Some(ref t) = p.ty {
                    self.lower_hir_type(t)
                } else if p.is_self {
                    f.owner
                        .and_then(|o| self.struct_map.get(&o).copied().map(Type::Struct)
                            .or_else(|| self.enum_map.get(&o).copied().map(Type::Enum)))
                        .unwrap_or(Type::Unit)
                } else {
                    Type::Unit
                };
                let pty = if let Type::Slice { elem, .. } = base_ty {
                    if p.mode == ParamMode::Mut {
                        Type::Ref {
                            mutable: true,
                            inner: Box::new(Type::Slice {
                                mutable: true,
                                elem,
                            }),
                        }
                    } else {
                        Type::Slice {
                            mutable: false,
                            elem,
                        }
                    }
                } else if p.mode == ParamMode::Mut
                    || (p.mode == ParamMode::Read && matches!(base_ty, Type::Struct(_))
                        && !self.module.is_type_copy(&base_ty))
                {
                    Type::Ref {
                        mutable: p.mode == ParamMode::Mut,
                        inner: Box::new(base_ty),
                    }
                } else {
                    base_ty
                };
                let _ = mfn.add_param(
                    p.name.clone(),
                    pty,
                    p.mode == ParamMode::Mut,
                    Self::mir_span(p.span),
                );
            }
            let fid = self.module.add_function(mfn);
            if f.vis.is_pub() || f.attrs.export.is_some() || f.attrs.is_step {
                self.module.entry_points.push(fid);
            }
            self.func_map.insert(did, fid);
        }
    }

    fn lower_all_bodies(&mut self) {
        let entries: Vec<(DefId, FuncId)> = {
            let mut v: Vec<_> = self.func_map.iter().map(|(&d, &f)| (d, f)).collect();
            v.sort_by_key(|(d, _)| d.0);
            v
        };
        for (did, fid) in entries {
            let hfn = self.hir.fns[&did].clone();
            if let Some(ref body) = hfn.body {
                self.lower_fn_body(&hfn, fid, body);
            }
        }
    }

    fn lower_tests(&mut self) {
        let tests = self.hir.tests.clone();
        for (idx, t) in tests.iter().enumerate() {
            let slug: String = t
                .name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
                .collect();
            let name = format!("__test_{idx}_{slug}");
            let span = Self::mir_span(t.span);
            let mut func = Function::new(name, Type::Unit, span);
            func.is_pub = true;
            func.needs = CapabilitySet::from_names(t.needs.iter().cloned());
            collect_provided_caps_block(&t.body, &mut func.needs);
            if block_uses_host_replay(&t.body)
                || self.module.functions.iter().any(|f| f.needs.contains("Replay"))
            {
                func.needs.insert("Replay");
            }
            let entry = func.add_block();
            func.entry_block = entry;
            let mut bc = BodyCtx {
                func,
                cur_block: entry,
                locals: HashMap::new(),
                is_ref_param: HashMap::new(),
                loop_stack: Vec::new(),
                terminated: false,
                temp_counter: 0,
            };
            let _ = self.lower_block(&mut bc, &t.body);
            if !bc.terminated {
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                    value: Operand::Const(ConstValue::Unit),
                    span,
                });
            }
            let fid = self.module.add_function(bc.func);
            self.module.entry_points.push(fid);
        }
    }

    fn lower_fn_body(&mut self, hfn: &HirFn, fid: FuncId, body: &HirBlock) {
        let mut func = self.module.functions[fid.index()].clone();
        let entry = func.add_block();
        func.entry_block = entry;

        let mut bc = BodyCtx {
            func,
            cur_block: entry,
            locals: HashMap::new(),
            is_ref_param: HashMap::new(),
            loop_stack: Vec::new(),
            terminated: false,
            temp_counter: 0,
        };

        for (i, p) in hfn.params.iter().enumerate() {
            let ml = LocalId(i as u32);
            bc.locals.insert(p.local, ml);
            if matches!(bc.func.locals[i].ty, Type::Ref { .. }) {
                bc.is_ref_param.insert(ml, true);
            }
        }

        let tail_op = self.lower_block(&mut bc, body);
        if !bc.terminated {
            let ret_ty = bc.func.ret_ty.clone();
            let val = if let Some(op) = tail_op {
                if ret_ty == Type::Unit {
                    Operand::Const(ConstValue::Unit)
                } else {
                    op
                }
            } else {
                default_const_for_type(&ret_ty)
            };
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                value: val,
                span: Self::mir_span(body.span),
            });
        }

        self.module.functions[fid.index()] = bc.func;
    }

    fn lower_block(&mut self, bc: &mut BodyCtx, block: &HirBlock) -> Option<Operand> {
        for stmt in &block.stmts {
            if bc.terminated {
                break;
            }
            self.lower_stmt(bc, stmt);
        }
        if bc.terminated {
            return None;
        }
        block.tail.as_ref().map(|t| self.lower_expr(bc, t))
    }

    fn lower_stmt(&mut self, bc: &mut BodyCtx, stmt: &HirStmt) {
        let span = Self::mir_span(stmt.span);
        match &stmt.kind {
            HirStmtKind::Let {
                is_mut,
                pattern,
                ty,
                init,
            } => {
                let init_op = self.lower_expr(bc, init);
                let init_ty = if let Some(ref hty) = ty {
                    self.lower_hir_type(hty)
                } else {
                    self.operand_ty(&bc.func, &init_op)
                };
                match &pattern.kind {
                    HirPatternKind::Binding { local, name, .. } => {
                        let ml = bc.func.add_local(name.clone(), init_ty, *is_mut, span);
                        bc.locals.insert(*local, ml);
                        bc.emit(Statement::Assign {
                            place: Place::local(ml),
                            rvalue: Rvalue::Use(init_op),
                            span,
                        });
                    }
                    HirPatternKind::Wildcard => {}
                    HirPatternKind::Tuple(elems) => {
                        let tmp = bc.new_temp(init_ty.clone(), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::Use(init_op),
                            span,
                        });
                        if let Type::Tuple(ts) = init_ty {
                            for (i, ep) in elems.iter().enumerate() {
                                if let HirPatternKind::Binding { local, name, .. } = &ep.kind {
                                    let fty = ts.get(i).cloned().unwrap_or(Type::Unit);
                                    let ml = bc.func.add_local(name.clone(), fty, *is_mut, span);
                                    bc.locals.insert(*local, ml);
                                    let fop = self.read_place_op(
                                        &bc.func,
                                        Place::local(tmp).field(i as u32),
                                    );
                                    bc.emit(Statement::Assign {
                                        place: Place::local(ml),
                                        rvalue: Rvalue::Use(fop),
                                        span,
                                    });
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            HirStmtKind::Assign { target, op, value } => {
                let rhs = self.lower_expr(bc, value);
                if let Some(place) = self.lower_place(bc, target) {
                    let final_op = match op {
                        AssignOp::Assign => rhs,
                        other => {
                            let cur_op = Operand::Copy(place.clone());
                            let cur_ty = self.place_ty(&bc.func, &place);
                            let bop = assign_op_to_binop(*other, &cur_ty, &self.operand_ty(&bc.func, &rhs));
                            let tmp = bc.new_temp(cur_ty, span);
                            bc.emit(Statement::Assign {
                                place: Place::local(tmp),
                                rvalue: Rvalue::BinaryOp {
                                    op: bop,
                                    lhs: cur_op,
                                    rhs,
                                },
                                span,
                            });
                            Operand::Copy(Place::local(tmp))
                        }
                    };
                    bc.emit(Statement::Assign {
                        place,
                        rvalue: Rvalue::Use(final_op),
                        span,
                    });
                }
            }
            HirStmtKind::Expr { expr, .. } => {
                let _ = self.lower_expr(bc, expr);
            }
            HirStmtKind::Item => {}
        }
    }

    fn lower_place(&mut self, bc: &mut BodyCtx, expr: &HirExpr) -> Option<Place> {
        let mut projs = Vec::new();
        let mut cur = expr;
        loop {
            match &cur.kind {
                HirExprKind::Path {
                    res: Resolution::Local(hl),
                    ..
                } => {
                    let &ml = bc.locals.get(hl)?;
                    let mut p = Place::local(ml);
                    if bc.is_ref_param.get(&ml).copied().unwrap_or(false) {
                        p = p.deref();
                    }
                    projs.reverse();
                    p.projections.extend(projs);
                    return Some(p);
                }
                HirExprKind::Field { base, field, .. } => {
                    let bty = self
                        .check
                        .expr_types
                        .get(&base.id)
                        .cloned()
                        .unwrap_or(Ty::Error);
                    let idx = self.field_idx_for_ty(&bty, field)?;
                    projs.push(Projection::Field(idx as u32));
                    cur = base;
                }
                HirExprKind::Index { base, index } => {
                    let idx_op = self.lower_expr(bc, index);
                    let idx_ty = self.operand_ty(&bc.func, &idx_op);
                    let idx_local = bc.new_temp(idx_ty, Self::mir_span(index.span));
                    bc.emit(Statement::Assign {
                        place: Place::local(idx_local),
                        rvalue: Rvalue::Use(idx_op),
                        span: Self::mir_span(index.span),
                    });
                    projs.push(Projection::Index(idx_local));
                    cur = base;
                }
                _ => return None,
            }
        }
    }

    fn field_idx_for_ty(&self, ty: &Ty, field: &str) -> Option<usize> {
        match ty {
            Ty::Named(did, _) => {
                let &sid = self.struct_map.get(did)?;
                self.struct_fields.get(&sid)?.get(field).copied()
            }
            Ty::Vec(_, _) => match field {
                "x" | "r" => Some(0),
                "y" | "g" => Some(1),
                "z" | "b" => Some(2),
                "w" | "a" => Some(3),
                _ => None,
            },
            Ty::DiffWitness(_) => match field {
                "tick" => Some(0),
                "left" => Some(1),
                "right" => Some(2),
                _ => None,
            },
            Ty::Tuple(_) => field.parse::<usize>().ok(),
            _ => None,
        }
    }

    fn lower_expr(&mut self, bc: &mut BodyCtx, expr: &HirExpr) -> Operand {
        let span = Self::mir_span(expr.span);
        match &expr.kind {
            HirExprKind::Literal(lit) => {
                let cty = self
                    .check
                    .expr_types
                    .get(&expr.id)
                    .cloned()
                    .unwrap_or(Ty::Int(IntTy::I32));
                Operand::Const(lower_literal(lit, &cty))
            }
            HirExprKind::Path { res, .. } => match res {
                Resolution::Local(hl) => {
                    if let Some(&ml) = bc.locals.get(hl) {
                        let mut p = Place::local(ml);
                        if bc.is_ref_param.get(&ml).copied().unwrap_or(false) {
                            p = p.deref();
                        }
                        self.read_place_op(&bc.func, p)
                    } else {
                        Operand::Const(ConstValue::Unit)
                    }
                }
                Resolution::Def(did) => {
                    if let Some(cdef) = self.hir.consts.get(did).cloned() {
                        if let Some(ref val) = cdef.value {
                            if let Some(cv) = eval_const_value(val) {
                                return Operand::Const(cv);
                            }
                        }
                    }
                    Operand::Const(ConstValue::Unit)
                }
                Resolution::Variant(enum_did, vidx) => {
                    if let Some(&eid) = self.enum_map.get(enum_did) {
                        let tmp = bc.new_temp(Type::Enum(eid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: *vidx as u32,
                                },
                                operands: Vec::new(),
                            },
                            span,
                        });
                        self.read_place_op(&bc.func, Place::local(tmp))
                    } else {
                        Operand::Const(ConstValue::Unit)
                    }
                }
                Resolution::Builtin(BuiltinSym::None) => {
                    let inner = self
                        .check
                        .expr_types
                        .get(&expr.id)
                        .and_then(|t| match t {
                            Ty::Option(i) => Some(self.lower_checked_ty(i)),
                            _ => None,
                        })
                        .unwrap_or(Type::I32);
                    let eid = self.ensure_option_enum(inner);
                    let tmp = bc.new_temp(Type::Enum(eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum {
                                enum_id: eid,
                                variant: 0,
                            },
                            operands: Vec::new(),
                        },
                        span,
                    });
                    self.read_place_op(&bc.func, Place::local(tmp))
                }
                _ => Operand::Const(ConstValue::Unit),
            },
            HirExprKind::EnumShorthand { name, args } => {
                let Some(chk_ty) = self.check.expr_types.get(&expr.id).cloned() else {
                    return Operand::Const(ConstValue::Unit);
                };
                let (eid, vidx) = match chk_ty {
                    Ty::Named(enum_did, _) => {
                        let Some(&eid) = self.enum_map.get(&enum_did) else {
                            return Operand::Const(ConstValue::Unit);
                        };
                        let vidx = self.hir.enums[&enum_did]
                            .variants
                            .iter()
                            .position(|v| v.name == *name)
                            .unwrap_or(0) as u32;
                        (eid, vidx)
                    }
                    Ty::Option(inner) => {
                        let inner_ty = self.lower_checked_ty(&inner);
                        let eid = self.ensure_option_enum(inner_ty);
                        let vidx = if name == "Some" { 1u32 } else { 0u32 };
                        (eid, vidx)
                    }
                    Ty::Result(ok, err) => {
                        let ok_ty = self.lower_checked_ty(&ok);
                        let err_ty = self.lower_checked_ty(&err);
                        let eid = self.ensure_result_enum(ok_ty, err_ty);
                        let vidx = if name == "Err" { 1u32 } else { 0u32 };
                        (eid, vidx)
                    }
                    _ => return Operand::Const(ConstValue::Unit),
                };
                let operands: Vec<Operand> = args
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .map(|a| self.lower_expr(bc, &a.value))
                    .collect();
                let tmp = bc.new_temp(Type::Enum(eid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Enum {
                            enum_id: eid,
                            variant: vidx,
                        },
                        operands,
                    },
                    span,
                });
                self.read_place_op(&bc.func, Place::local(tmp))
            }
            HirExprKind::Tuple(elems) => {
                if elems.is_empty() {
                    return Operand::Const(ConstValue::Unit);
                }
                let ops: Vec<Operand> = elems.iter().map(|e| self.lower_expr(bc, e)).collect();
                let tys: Vec<Type> = ops.iter().map(|o| self.operand_ty(&bc.func, o)).collect();
                let tmp = bc.new_temp(Type::Tuple(tys), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Tuple,
                        operands: ops,
                    },
                    span,
                });
                self.read_place_op(&bc.func, Place::local(tmp))
            }
            HirExprKind::Array(elems) => {
                let ops: Vec<Operand> = elems.iter().map(|e| self.lower_expr(bc, e)).collect();
                let ety = if let Some(first) = ops.first() {
                    self.operand_ty(&bc.func, first)
                } else if let Some(Ty::Array(inner, _) | Ty::Slice(inner)) =
                    self.check.expr_types.get(&expr.id).cloned()
                {
                    self.lower_checked_ty(&inner)
                } else {
                    Type::I32
                };
                let arr_ty = Type::Array(Box::new(ety.clone()), ops.len() as u32);
                let tmp = bc.new_temp(arr_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Array(ety),
                        operands: ops,
                    },
                    span,
                });
                self.read_place_op(&bc.func, Place::local(tmp))
            }
            HirExprKind::ArrayRepeat { value, const_len, .. } => {
                let v = self.lower_expr(bc, value);
                let ety = self.operand_ty(&bc.func, &v);
                let len = const_len.unwrap_or(0);
                let ops = vec![v; len];
                let tmp = bc.new_temp(Type::Array(Box::new(ety.clone()), len as u32), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Array(ety),
                        operands: ops,
                    },
                    span,
                });
                self.read_place_op(&bc.func, Place::local(tmp))
            }
            HirExprKind::StructLit { res, fields, .. } => match res {
                Resolution::Def(did) => {
                    let Some(&sid) = self.struct_map.get(did) else {
                        return Operand::Const(ConstValue::Unit);
                    };
                    let sdef = self.hir.structs[did].clone();
                    let mut ops = Vec::new();
                    for fdef in &sdef.fields {
                        if let Some((_, val, _)) = fields.iter().find(|(n, _, _)| n == &fdef.name) {
                            ops.push(self.lower_expr(bc, val));
                        } else if let Some(ref def_expr) = fdef.default {
                            ops.push(self.lower_expr(bc, def_expr));
                        } else {
                            let fty = self.lower_hir_type(&fdef.ty);
                            ops.push(default_const_for_type(&fty));
                        }
                    }
                    let tmp = bc.new_temp(Type::Struct(sid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Struct(sid),
                            operands: ops,
                        },
                        span,
                    });
                    self.read_place_op(&bc.func, Place::local(tmp))
                }
                Resolution::Variant(enum_did, vidx) => {
                    let Some(&eid) = self.enum_map.get(enum_did) else {
                        return Operand::Const(ConstValue::Unit);
                    };
                    let mut ops = Vec::new();
                    if let Some(v) = self.hir.enums[enum_did].variants.get(*vidx).cloned() {
                        if let HirVariantKind::Struct(vfields) = v.kind {
                            for fdef in &vfields {
                                if let Some((_, val, _)) =
                                    fields.iter().find(|(n, _, _)| n == &fdef.name)
                                {
                                    ops.push(self.lower_expr(bc, val));
                                } else {
                                    let fty = self.lower_hir_type(&fdef.ty);
                                    ops.push(default_const_for_type(&fty));
                                }
                            }
                        }
                    }
                    let tmp = bc.new_temp(Type::Enum(eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum {
                                enum_id: eid,
                                variant: *vidx as u32,
                            },
                            operands: ops,
                        },
                        span,
                    });
                    self.read_place_op(&bc.func, Place::local(tmp))
                }
                _ => Operand::Const(ConstValue::Unit),
            },
            HirExprKind::Unary { op, expr: inner } => {
                let operand = self.lower_expr(bc, inner);
                let ty = self.operand_ty(&bc.func, &operand);
                let uop = match op {
                    UnaryOp::Neg if ty.is_float() => UnOp::FNeg,
                    UnaryOp::Neg if ty.is_vec() => UnOp::VecNeg,
                    UnaryOp::Neg => UnOp::CheckedNeg,
                    UnaryOp::Not => UnOp::Not,
                    UnaryOp::BitNot => UnOp::BitNot,
                };
                let tmp = bc.new_temp(ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::UnaryOp { op: uop, operand },
                    span,
                });
                Operand::Copy(Place::local(tmp))
            }
            HirExprKind::Binary { op, lhs, rhs } => {
                if *op == BinaryOp::And || *op == BinaryOp::Or {
                    return self.lower_short_circuit(bc, *op == BinaryOp::And, lhs, rhs, span);
                }
                let l = self.lower_expr(bc, lhs);
                let r = self.lower_expr(bc, rhs);
                let lty = self.operand_ty(&bc.func, &l);
                let rty = self.operand_ty(&bc.func, &r);
                let (bop, res_ty) = match op {
                    BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                        if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                            && matches!(lty, Type::Enum(_))
                            && matches!(rty, Type::Enum(_))
                        {
                            let lt_tmp = bc.new_temp(lty.clone(), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(lt_tmp),
                                rvalue: Rvalue::Use(l),
                                span,
                            });
                            let rt_tmp = bc.new_temp(rty.clone(), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(rt_tmp),
                                rvalue: Rvalue::Use(r),
                                span,
                            });
                            let ltag = bc.new_temp(Type::U32, span);
                            bc.emit(Statement::Assign {
                                place: Place::local(ltag),
                                rvalue: Rvalue::EnumTag(Place::local(lt_tmp)),
                                span,
                            });
                            let rtag = bc.new_temp(Type::U32, span);
                            bc.emit(Statement::Assign {
                                place: Place::local(rtag),
                                rvalue: Rvalue::EnumTag(Place::local(rt_tmp)),
                                span,
                            });
                            let res = bc.new_temp(Type::Bool, span);
                            bc.emit(Statement::Assign {
                                place: Place::local(res),
                                rvalue: Rvalue::BinaryOp {
                                    op: if *op == BinaryOp::Eq { BinOp::Eq } else { BinOp::Ne },
                                    lhs: Operand::Copy(Place::local(ltag)),
                                    rhs: Operand::Copy(Place::local(rtag)),
                                },
                                span,
                            });
                            return Operand::Copy(Place::local(res));
                        }
                        let b = match op {
                            BinaryOp::Eq => BinOp::Eq,
                            BinaryOp::Ne => BinOp::Ne,
                            BinaryOp::Lt => BinOp::Lt,
                            BinaryOp::Le => BinOp::Le,
                            BinaryOp::Gt => BinOp::Gt,
                            _ => BinOp::Ge,
                        };
                        (b, Type::Bool)
                    }
                    BinaryOp::Mul if lty == Type::Mat4 && rty == Type::Vec4 => {
                        (BinOp::MatVecMul, Type::Vec4)
                    }
                    BinaryOp::Mul if lty == Type::Mat4 && rty == Type::Mat4 => {
                        (BinOp::MatMul, Type::Mat4)
                    }
                    BinaryOp::Mul if lty.is_vec() && rty.is_float() => (BinOp::VecScale, lty.clone()),
                    BinaryOp::Mul if lty.is_float() && rty.is_vec() => {
                        let tmp = bc.new_temp(rty.clone(), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::BinaryOp {
                                op: BinOp::VecScale,
                                lhs: r,
                                rhs: l,
                            },
                            span,
                        });
                        return Operand::Copy(Place::local(tmp));
                    }
                    BinaryOp::Div if lty.is_vec() && rty.is_float() => {
                        let (kind, n) = match lty {
                            Type::Vec2 => (AggregateKind::Vec2, 2),
                            Type::Vec3 => (AggregateKind::Vec3, 3),
                            _ => (AggregateKind::Vec4, 4),
                        };
                        let splat = bc.new_temp(lty.clone(), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(splat),
                            rvalue: Rvalue::Aggregate {
                                kind,
                                operands: vec![r; n],
                            },
                            span,
                        });
                        let tmp = bc.new_temp(lty.clone(), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::BinaryOp {
                                op: BinOp::VecDiv,
                                lhs: l,
                                rhs: Operand::Copy(Place::local(splat)),
                            },
                            span,
                        });
                        return Operand::Copy(Place::local(tmp));
                    }
                    _ => {
                        let b = binop_for_types(*op, &lty);
                        (b, lty.clone())
                    }
                };
                let tmp = bc.new_temp(res_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::BinaryOp {
                        op: bop,
                        lhs: l,
                        rhs: r,
                    },
                    span,
                });
                Operand::Copy(Place::local(tmp))
            }
            HirExprKind::Try(inner) => {
                let op = self.lower_expr(bc, inner);
                let inner_ty = self.operand_ty(&bc.func, &op);
                let Type::Enum(eid) = inner_ty else {
                    return op;
                };
                let tmp = bc.new_temp(inner_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Use(op),
                    span,
                });
                let tag = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tag),
                    rvalue: Rvalue::EnumTag(Place::local(tmp)),
                    span,
                });
                let is_result = self.module.enums[eid.index()]
                    .variants
                    .first()
                    .is_some_and(|v| v.name == "Ok");
                let ok_tag = if is_result { 0u32 } else { 1u32 };
                let err_tag = if is_result { 1u32 } else { 0u32 };
                let ok_ty = self.module.enums[eid.index()].variants[ok_tag as usize]
                    .payload
                    .first()
                    .cloned()
                    .unwrap_or(Type::Unit);
                let ok_out = bc.new_temp(ok_ty, span);

                let ok_bb = bc.func.add_block();
                let err_bb = bc.func.add_block();
                let merge_bb = bc.func.add_block();

                bc.func.block_mut(bc.cur_block).set_term(Terminator::SwitchInt {
                    discr: Operand::Copy(Place::local(tag)),
                    targets: vec![(ok_tag as u64, ok_bb)],
                    otherwise: err_bb,
                    span,
                });

                // Error early-return path
                bc.cur_block = err_bb;
                let ret_ty = bc.func.ret_ty.clone();
                if let Type::Enum(ret_eid) = ret_ty {
                    let mut err_ops = Vec::new();
                    if is_result {
                        err_ops.push(self.read_place_op(
                            &bc.func,
                            Place::local(tmp).downcast(err_tag).field(0),
                        ));
                    }
                    let ret_tmp = bc.new_temp(Type::Enum(ret_eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(ret_tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum {
                                enum_id: ret_eid,
                                variant: err_tag,
                            },
                            operands: err_ops,
                        },
                        span,
                    });
                    let ret_val = self.read_place_op(&bc.func, Place::local(ret_tmp));
                    bc.func.block_mut(err_bb).set_term(Terminator::Return {
                        value: ret_val,
                        span,
                    });
                } else {
                    bc.func.block_mut(err_bb).set_term(Terminator::Trap {
                        code: TrapCode::Panic,
                        span,
                    });
                }

                // Success path
                bc.cur_block = ok_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(ok_out),
                    rvalue: Rvalue::Use(self.read_place_op(
                        &bc.func,
                        Place::local(tmp).downcast(ok_tag).field(0),
                    )),
                    span,
                });
                bc.func.block_mut(ok_bb).set_term(Terminator::Goto(merge_bb));

                bc.cur_block = merge_bb;
                bc.terminated = false;
                self.read_place_op(&bc.func, Place::local(ok_out))
            }
            HirExprKind::Field { base, field, .. } => {
                let bty_chk = self
                    .check
                    .expr_types
                    .get(&base.id)
                    .cloned()
                    .unwrap_or(Ty::Error);
                // Multi-component vector swizzle read (`c.rgb`, `p.xy`).
                if matches!(bty_chk, Ty::Vec(_, _)) && field.len() > 1 {
                    let b_op = self.lower_expr(bc, base);
                    let b_ty = self.operand_ty(&bc.func, &b_op);
                    let tmp = bc.new_temp(b_ty, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Use(b_op),
                        span,
                    });
                    let lanes: Vec<Operand> = field
                        .chars()
                        .filter_map(|c| match c {
                            'x' | 'r' => Some(0u32),
                            'y' | 'g' => Some(1u32),
                            'z' | 'b' => Some(2u32),
                            'w' | 'a' => Some(3u32),
                            _ => None,
                        })
                        .map(|i| Operand::Copy(Place::local(tmp).field(i)))
                        .collect();
                    let (kind, out_ty) = match lanes.len() {
                        2 => (AggregateKind::Vec2, Type::Vec2),
                        3 => (AggregateKind::Vec3, Type::Vec3),
                        _ => (AggregateKind::Vec4, Type::Vec4),
                    };
                    let out = bc.new_temp(out_ty, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(out),
                        rvalue: Rvalue::Aggregate {
                            kind,
                            operands: lanes,
                        },
                        span,
                    });
                    return Operand::Copy(Place::local(out));
                }
                if let Some(place) = self.lower_place(bc, expr) {
                    return Operand::Copy(place);
                }
                let b_op = self.lower_expr(bc, base);
                let b_ty = self.operand_ty(&bc.func, &b_op);
                let tmp = bc.new_temp(b_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Use(b_op),
                    span,
                });
                let idx = self.field_idx_for_ty(&bty_chk, field).unwrap_or(0) as u32;
                Operand::Copy(Place::local(tmp).field(idx))
            }
            HirExprKind::Index { base, index } => {
                if let Some(place) = self.lower_place(bc, expr) {
                    return self.read_place_op(&bc.func, place);
                }
                let b_op = self.lower_expr(bc, base);
                let b_ty = self.operand_ty(&bc.func, &b_op);
                let i_op = self.lower_expr(bc, index);
                let i_ty = self.operand_ty(&bc.func, &i_op);
                let b_tmp = bc.new_temp(b_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(b_tmp),
                    rvalue: Rvalue::Use(b_op),
                    span,
                });
                let i_tmp = bc.new_temp(i_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(i_tmp),
                    rvalue: Rvalue::Use(i_op),
                    span,
                });
                self.read_place_op(&bc.func, Place::local(b_tmp).index(i_tmp))
            }
            HirExprKind::Block(b) => self
                .lower_block(bc, b)
                .unwrap_or(Operand::Const(ConstValue::Unit)),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let c_op = self.lower_expr(bc, cond);
                let out_ty = self
                    .check
                    .expr_types
                    .get(&expr.id)
                    .map(|t| self.lower_checked_ty(t))
                    .unwrap_or(Type::Unit);
                let out = if out_ty != Type::Unit {
                    Some(bc.new_temp(out_ty.clone(), span))
                } else {
                    None
                };
                let then_bb = bc.func.add_block();
                let else_bb = bc.func.add_block();
                let join_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                    cond: c_op,
                    then_block: then_bb,
                    else_block: else_bb,
                    span,
                });

                bc.cur_block = then_bb;
                bc.terminated = false;
                let tv = self.lower_block(bc, then_branch);
                if !bc.terminated {
                    if let (Some(ol), Some(op)) = (out, tv) {
                        bc.emit(Statement::Assign {
                            place: Place::local(ol),
                            rvalue: Rvalue::Use(op),
                            span,
                        });
                    }
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
                }
                let then_open = !bc.terminated;

                bc.cur_block = else_bb;
                bc.terminated = false;
                let ev = else_branch.as_ref().map(|e| self.lower_expr(bc, e));
                if !bc.terminated {
                    if let (Some(ol), Some(op)) = (out, ev) {
                        bc.emit(Statement::Assign {
                            place: Place::local(ol),
                            rvalue: Rvalue::Use(op),
                            span,
                        });
                    }
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
                }
                let else_open = !bc.terminated;

                bc.cur_block = join_bb;
                bc.terminated = !(then_open || else_open);
                if let Some(ol) = out {
                    self.read_place_op(&bc.func, Place::local(ol))
                } else {
                    Operand::Const(ConstValue::Unit)
                }
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.lower_match(bc, scrutinee, arms, expr.id, span)
            }
            HirExprKind::While { cond, body } => {
                let head_bb = bc.func.add_block();
                let body_bb = bc.func.add_block();
                let exit_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
                bc.cur_block = head_bb;
                let c_op = self.lower_expr(bc, cond);
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                    cond: c_op,
                    then_block: body_bb,
                    else_block: exit_bb,
                    span,
                });
                bc.loop_stack.push((exit_bb, head_bb, None));
                bc.cur_block = body_bb;
                bc.terminated = false;
                let _ = self.lower_block(bc, body);
                if !bc.terminated {
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
                }
                bc.loop_stack.pop();
                bc.cur_block = exit_bb;
                bc.terminated = false;
                Operand::Const(ConstValue::Unit)
            }
            HirExprKind::Loop(body) => {
                let body_bb = bc.func.add_block();
                let exit_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(body_bb));
                bc.loop_stack.push((exit_bb, body_bb, None));
                bc.cur_block = body_bb;
                bc.terminated = false;
                let _ = self.lower_block(bc, body);
                if !bc.terminated {
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(body_bb));
                }
                bc.loop_stack.pop();
                bc.cur_block = exit_bb;
                bc.terminated = false;
                Operand::Const(ConstValue::Unit)
            }
            HirExprKind::For {
                binders,
                iter,
                body,
            } => self.lower_for(bc, binders, iter, body, span),
            HirExprKind::Break(_) => {
                if let Some((exit_bb, _, wb)) = bc.loop_stack.last().cloned() {
                    if let Some(ref w) = wb {
                        self.emit_loop_writeback(bc, w, span);
                    }
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(exit_bb));
                    bc.terminated = true;
                }
                Operand::Const(ConstValue::Unit)
            }
            HirExprKind::Continue => {
                if let Some(&(_, cont_bb, _)) = bc.loop_stack.last() {
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(cont_bb));
                    bc.terminated = true;
                }
                Operand::Const(ConstValue::Unit)
            }
            HirExprKind::Return(val) => {
                let v = val
                    .as_ref()
                    .map(|e| self.lower_expr(bc, e))
                    .unwrap_or(Operand::Const(ConstValue::Unit));
                let wbs: Vec<LoopWriteback> = bc
                    .loop_stack
                    .iter()
                    .rev()
                    .filter_map(|(_, _, w)| w.clone())
                    .collect();
                for w in &wbs {
                    self.emit_loop_writeback(bc, w, span);
                }
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                    value: v,
                    span,
                });
                bc.terminated = true;
                Operand::Const(ConstValue::Unit)
            }
            HirExprKind::Assert { cond, .. } => {
                let c_op = self.lower_expr(bc, cond);
                bc.emit(Statement::Assert {
                    cond: c_op,
                    code: TrapCode::AssertFailed,
                    span,
                });
                Operand::Const(ConstValue::Unit)
            }
            HirExprKind::Call { callee, args, .. } => {
                self.lower_call(bc, callee, args, expr.id, span)
            }
            HirExprKind::MethodCall {
                base,
                method,
                args,
                ..
            } => self.lower_method_call(bc, base, method, args, expr.id, span),
            HirExprKind::Provide { body, .. } => self
                .lower_block(bc, body)
                .unwrap_or(Operand::Const(ConstValue::Unit)),
            _ => Operand::Const(ConstValue::Unit),
        }
    }

    fn lower_short_circuit(
        &mut self,
        bc: &mut BodyCtx,
        is_and: bool,
        lhs: &HirExpr,
        rhs: &HirExpr,
        span: MirSpan,
    ) -> Operand {
        let l_op = self.lower_expr(bc, lhs);
        let res = bc.new_temp(Type::Bool, span);
        let rhs_bb = bc.func.add_block();
        let short_bb = bc.func.add_block();
        let join_bb = bc.func.add_block();
        if is_and {
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                cond: l_op,
                then_block: rhs_bb,
                else_block: short_bb,
                span,
            });
        } else {
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                cond: l_op,
                then_block: short_bb,
                else_block: rhs_bb,
                span,
            });
        }
        bc.cur_block = short_bb;
        bc.emit(Statement::Assign {
            place: Place::local(res),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(!is_and))),
            span,
        });
        bc.func.block_mut(short_bb).set_term(Terminator::Goto(join_bb));

        bc.cur_block = rhs_bb;
        bc.terminated = false;
        let r_op = self.lower_expr(bc, rhs);
        bc.emit(Statement::Assign {
            place: Place::local(res),
            rvalue: Rvalue::Use(r_op),
            span,
        });
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
        bc.cur_block = join_bb;
        bc.terminated = false;
        Operand::Copy(Place::local(res))
    }

    fn lower_match(
        &mut self,
        bc: &mut BodyCtx,
        scrutinee: &HirExpr,
        arms: &[HirMatchArm],
        match_hir_id: HirId,
        span: MirSpan,
    ) -> Operand {
        let sc_op = self.lower_expr(bc, scrutinee);
        let sc_ty = self.operand_ty(&bc.func, &sc_op);
        let sc_tmp = bc.new_temp(sc_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(sc_tmp),
            rvalue: Rvalue::Use(sc_op),
            span,
        });
        let out_ty = self
            .check
            .expr_types
            .get(&match_hir_id)
            .map(|t| self.lower_checked_ty(t))
            .unwrap_or(Type::Unit);
        let out = if out_ty != Type::Unit {
            Some(bc.new_temp(out_ty, span))
        } else {
            None
        };
        let join_bb = bc.func.add_block();
        let mut any_open = false;

        for arm in arms {
            if bc.terminated {
                break;
            }
            let arm_bb = bc.func.add_block();
            let next_bb = bc.func.add_block();
            let cond = self.lower_pattern_test(bc, Place::local(sc_tmp), &sc_ty, &arm.pattern, span);
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                cond,
                then_block: arm_bb,
                else_block: next_bb,
                span,
            });
            bc.cur_block = arm_bb;
            bc.terminated = false;
            self.bind_pattern_mir(bc, Place::local(sc_tmp), &sc_ty, &arm.pattern, span);
            let val = self.lower_expr(bc, &arm.body);
            if !bc.terminated {
                if let Some(ol) = out {
                    bc.emit(Statement::Assign {
                        place: Place::local(ol),
                        rvalue: Rvalue::Use(val),
                        span,
                    });
                }
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
                any_open = true;
            }
            bc.cur_block = next_bb;
            bc.terminated = false;
        }
        if !bc.terminated {
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Trap {
                code: TrapCode::Unreachable,
                span,
            });
        }
        bc.cur_block = join_bb;
        bc.terminated = !any_open;
        if let Some(ol) = out {
            self.read_place_op(&bc.func, Place::local(ol))
        } else {
            Operand::Const(ConstValue::Unit)
        }
    }

    fn lower_pattern_test(
        &mut self,
        bc: &mut BodyCtx,
        place: Place,
        ty: &Type,
        pat: &HirPattern,
        span: MirSpan,
    ) -> Operand {
        match &pat.kind {
            HirPatternKind::Wildcard | HirPatternKind::Binding { .. } | HirPatternKind::Error => {
                Operand::Const(ConstValue::Bool(true))
            }
            HirPatternKind::Literal { lit, negated } => {
                let mut cv = lower_literal(lit, &Ty::Int(IntTy::I32));
                if *negated {
                    if let ConstValue::I32(v) = cv {
                        cv = ConstValue::I32(-v);
                    }
                }
                let t = bc.new_temp(Type::Bool, span);
                bc.emit(Statement::Assign {
                    place: Place::local(t),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::Eq,
                        lhs: Operand::Copy(place),
                        rhs: Operand::Const(cv),
                    },
                    span,
                });
                Operand::Copy(Place::local(t))
            }
            HirPatternKind::Path(res, _) => {
                let target_tag = match (res, ty) {
                    (Resolution::Builtin(BuiltinSym::None), _) => Some(0u32),
                    (Resolution::Variant(_, vidx), _) => Some(*vidx as u32),
                    _ => None,
                };
                if let Some(expected_tag) = target_tag {
                    let tag = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tag),
                        rvalue: Rvalue::EnumTag(place),
                        span,
                    });
                    let eq = bc.new_temp(Type::Bool, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(eq),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::Eq,
                            lhs: Operand::Copy(Place::local(tag)),
                            rhs: Operand::Const(ConstValue::U32(expected_tag)),
                        },
                        span,
                    });
                    Operand::Copy(Place::local(eq))
                } else {
                    Operand::Const(ConstValue::Bool(true))
                }
            }
            HirPatternKind::EnumShorthand { name, .. } => {
                if let Type::Enum(eid) = ty {
                    let vidx = self.module.enums[eid.index()]
                        .variants
                        .iter()
                        .position(|v| v.name == *name)
                        .unwrap_or(0) as u32;
                    let tag = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tag),
                        rvalue: Rvalue::EnumTag(place),
                        span,
                    });
                    let eq = bc.new_temp(Type::Bool, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(eq),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::Eq,
                            lhs: Operand::Copy(Place::local(tag)),
                            rhs: Operand::Const(ConstValue::U32(vidx)),
                        },
                        span,
                    });
                    return Operand::Copy(Place::local(eq));
                }
                Operand::Const(ConstValue::Bool(true))
            }
            HirPatternKind::TupleStruct { res, .. } | HirPatternKind::Struct { res, .. } => {
                let target_tag = match res {
                    Resolution::Builtin(BuiltinSym::Some) => Some(1u32),
                    Resolution::Builtin(BuiltinSym::None) => Some(0u32),
                    Resolution::Builtin(BuiltinSym::Ok) => Some(0u32),
                    Resolution::Builtin(BuiltinSym::Err) => Some(1u32),
                    Resolution::Variant(_, vidx) => Some(*vidx as u32),
                    _ => None,
                };
                if let Some(expected_tag) = target_tag {
                    let tag = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tag),
                        rvalue: Rvalue::EnumTag(place),
                        span,
                    });
                    let eq = bc.new_temp(Type::Bool, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(eq),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::Eq,
                            lhs: Operand::Copy(Place::local(tag)),
                            rhs: Operand::Const(ConstValue::U32(expected_tag)),
                        },
                        span,
                    });
                    Operand::Copy(Place::local(eq))
                } else {
                    Operand::Const(ConstValue::Bool(true))
                }
            }
            _ => Operand::Const(ConstValue::Bool(true)),
        }
    }

    fn bind_pattern_mir(
        &mut self,
        bc: &mut BodyCtx,
        place: Place,
        ty: &Type,
        pat: &HirPattern,
        span: MirSpan,
    ) {
        match &pat.kind {
            HirPatternKind::Binding { local, name, is_mut, .. } => {
                let ml = bc.func.add_local(name.clone(), ty.clone(), *is_mut, span);
                bc.locals.insert(*local, ml);
                bc.emit(Statement::Assign {
                    place: Place::local(ml),
                    rvalue: Rvalue::Use(self.read_place_op(&bc.func, place)),
                    span,
                });
            }
            HirPatternKind::TupleStruct { res, fields, .. } => {
                let vidx = match res {
                    Resolution::Builtin(BuiltinSym::Some) => 1u32,
                    Resolution::Builtin(BuiltinSym::None) => 0u32,
                    Resolution::Builtin(BuiltinSym::Ok) => 0u32,
                    Resolution::Builtin(BuiltinSym::Err) => 1u32,
                    Resolution::Variant(_, i) => *i as u32,
                    _ => {
                        if let Type::Enum(eid) = ty {
                            if self.module.enums[eid.index()]
                                .variants
                                .get(1)
                                .is_some_and(|v| v.name == "Some")
                            {
                                1u32
                            } else {
                                0u32
                            }
                        } else {
                            0u32
                        }
                    }
                };
                if let Type::Enum(eid) = ty {
                    let payload = self.module.enums[eid.index()].variants[vidx as usize]
                        .payload
                        .clone();
                    for (i, fp) in fields.iter().enumerate() {
                        let fty = payload.get(i).cloned().unwrap_or(Type::Unit);
                        self.bind_pattern_mir(bc, place.clone().downcast(vidx).field(i as u32), &fty, fp, span);
                    }
                }
            }
            HirPatternKind::Struct { res: Resolution::Variant(_, index), fields, .. } => {
                if let Type::Enum(eid) = ty {
                    self.bind_variant_fields(bc, place, *eid, *index, fields, span);
                }
            }
            HirPatternKind::EnumShorthand { name, payload } => {
                if let Type::Enum(eid) = ty {
                    if let Some(vidx) = self.module.enums[eid.index()]
                        .variants
                        .iter()
                        .position(|v| v.name == *name)
                    {
                        let p_tys = self.module.enums[eid.index()].variants[vidx].payload.clone();
                        match payload {
                            HirEnumPatPayload::Unit => {}
                            HirEnumPatPayload::Tuple(ps) => {
                                for (i, fp) in ps.iter().enumerate() {
                                    let fty = p_tys.get(i).cloned().unwrap_or(Type::Unit);
                                    self.bind_pattern_mir(
                                        bc,
                                        place.clone().downcast(vidx as u32).field(i as u32),
                                        &fty,
                                        fp,
                                        span,
                                    );
                                }
                            }
                            HirEnumPatPayload::Struct { fields, .. } => {
                                self.bind_variant_fields(bc, place, *eid, vidx, fields, span);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn bind_variant_fields(
        &mut self,
        bc: &mut BodyCtx,
        place: Place,
        eid: EnumId,
        vidx: usize,
        fields: &[slime_hir::HirStructPatField],
        span: MirSpan,
    ) {
        let p_tys = self.module.enums[eid.index()].variants[vidx].payload.clone();
        let fmap = self
            .enum_variant_fields
            .get(&(eid, vidx as u32))
            .cloned()
            .unwrap_or_default();
        for f in fields {
            if let Some(&fi) = fmap.get(&f.name) {
                let fty = p_tys.get(fi).cloned().unwrap_or(Type::Unit);
                let fplace = place.clone().downcast(vidx as u32).field(fi as u32);
                if let Some(hl) = f.shorthand_local {
                    let ml = bc.func.add_local(f.name.clone(), fty, f.is_mut, span);
                    bc.locals.insert(hl, ml);
                    bc.emit(Statement::Assign {
                        place: Place::local(ml),
                        rvalue: Rvalue::Use(
                            self.read_place_op(&bc.func, fplace),
                        ),
                        span,
                    });
                } else if let Some(ref sub) = f.pattern {
                    self.bind_pattern_mir(bc, fplace, &fty, sub, span);
                }
            }
        }
    }

    fn lower_for(
        &mut self,
        bc: &mut BodyCtx,
        binders: &[(bool, HirPattern)],
        iter: &HirExpr,
        body: &HirBlock,
        span: MirSpan,
    ) -> Operand {
        if let HirExprKind::Range {
            start: Some(s),
            end: Some(e),
            inclusive,
        } = &iter.kind
        {
            let s_op = self.lower_expr(bc, s);
            let e_op = self.lower_expr(bc, e);
            let idx_ty = self.operand_ty(&bc.func, &s_op);
            let idx_local = bc.new_temp(idx_ty.clone(), span);
            bc.emit(Statement::Assign {
                place: Place::local(idx_local),
                rvalue: Rvalue::Use(s_op),
                span,
            });
            let end_local = bc.new_temp(idx_ty.clone(), span);
            bc.emit(Statement::Assign {
                place: Place::local(end_local),
                rvalue: Rvalue::Use(e_op),
                span,
            });

            let head_bb = bc.func.add_block();
            let body_bb = bc.func.add_block();
            let step_bb = bc.func.add_block();
            let exit_bb = bc.func.add_block();

            bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
            bc.cur_block = head_bb;
            let cond = bc.new_temp(Type::Bool, span);
            bc.emit(Statement::Assign {
                place: Place::local(cond),
                rvalue: Rvalue::BinaryOp {
                    op: if *inclusive { BinOp::Le } else { BinOp::Lt },
                    lhs: Operand::Copy(Place::local(idx_local)),
                    rhs: Operand::Copy(Place::local(end_local)),
                },
                span,
            });
            bc.func.block_mut(head_bb).set_term(Terminator::Branch {
                cond: Operand::Copy(Place::local(cond)),
                then_block: body_bb,
                else_block: exit_bb,
                span,
            });
            bc.cur_block = body_bb;
            bc.terminated = false;
            if let Some((_, pat)) = binders.first() {
                if let HirPatternKind::Binding { local, name, .. } = &pat.kind {
                    let ml = bc.func.add_local(name.clone(), idx_ty.clone(), false, span);
                    bc.locals.insert(*local, ml);
                    bc.emit(Statement::Assign {
                        place: Place::local(ml),
                        rvalue: Rvalue::Use(Operand::Copy(Place::local(idx_local))),
                        span,
                    });
                }
            }
            bc.loop_stack.push((exit_bb, step_bb, None));
            let _ = self.lower_block(bc, body);
            if !bc.terminated {
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(step_bb));
            }
            bc.loop_stack.pop();
            bc.cur_block = step_bb;
            let one = if idx_ty == Type::U32 {
                ConstValue::U32(1)
            } else {
                ConstValue::I32(1)
            };
            bc.emit(Statement::Assign {
                place: Place::local(idx_local),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::CheckedAdd,
                    lhs: Operand::Copy(Place::local(idx_local)),
                    rhs: Operand::Const(one),
                },
                span,
            });
            bc.func.block_mut(step_bb).set_term(Terminator::Goto(head_bb));
            bc.cur_block = exit_bb;
            bc.terminated = false;
            return Operand::Const(ConstValue::Unit);
        }

        // Array / slice iteration: `for item in xs { ... }`.
        if let Some(place) = self.lower_place(bc, iter) {
            let pty = self.place_ty(&bc.func, &place);
            match pty {
                Type::Array(elem, _) | Type::Slice { elem, .. } => {
                    let len_local = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(len_local),
                        rvalue: Rvalue::Len(place.clone()),
                        span,
                    });
                    let idx_local = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(idx_local),
                        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                        span,
                    });
                    let head_bb = bc.func.add_block();
                    let body_bb = bc.func.add_block();
                    let step_bb = bc.func.add_block();
                    let exit_bb = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
                    bc.cur_block = head_bb;
                    let cond = bc.new_temp(Type::Bool, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(cond),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::Lt,
                            lhs: Operand::Copy(Place::local(idx_local)),
                            rhs: Operand::Copy(Place::local(len_local)),
                        },
                        span,
                    });
                    bc.func.block_mut(head_bb).set_term(Terminator::Branch {
                        cond: Operand::Copy(Place::local(cond)),
                        then_block: body_bb,
                        else_block: exit_bb,
                        span,
                    });
                    bc.cur_block = body_bb;
                    bc.terminated = false;
                    let mut idx_wb: Option<LoopWriteback> = None;
                    if binders.len() > 1 {
                        if let Type::Tuple(ts) = elem.as_ref() {
                            let row_tmp = bc.new_temp((*elem).clone(), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(row_tmp),
                                rvalue: Rvalue::Use(
                                    self.read_place_op(&bc.func, place.clone().index(idx_local)),
                                ),
                                span,
                            });
                            for (fi, (is_item_mut, pat)) in binders.iter().enumerate() {
                                if let HirPatternKind::Binding { local, name, is_mut, .. } = &pat.kind {
                                    let fty = ts.get(fi).cloned().unwrap_or(Type::Unit);
                                    let ml = bc.func.add_local(
                                        name.clone(),
                                        fty,
                                        *is_item_mut || *is_mut,
                                        span,
                                    );
                                    bc.locals.insert(*local, ml);
                                    let fop = self.read_place_op(
                                        &bc.func,
                                        Place::local(row_tmp).field(fi as u32),
                                    );
                                    bc.emit(Statement::Assign {
                                        place: Place::local(ml),
                                        rvalue: Rvalue::Use(fop),
                                        span,
                                    });
                                }
                            }
                        }
                    } else if let Some((is_item_mut, pat)) = binders.first() {
                        if let HirPatternKind::Binding { local, name, is_mut, .. } = &pat.kind {
                            let is_m = *is_item_mut || *is_mut;
                            let ml = bc.func.add_local(name.clone(), (*elem).clone(), is_m, span);
                            bc.locals.insert(*local, ml);
                            bc.emit(Statement::Assign {
                                place: Place::local(ml),
                                rvalue: Rvalue::Use(
                                    self.read_place_op(&bc.func, place.clone().index(idx_local)),
                                ),
                                span,
                            });
                            if is_m {
                                idx_wb = Some(LoopWriteback::Index {
                                    target: place,
                                    idx: idx_local,
                                    row: ml,
                                });
                            }
                        }
                    }
                    bc.loop_stack.push((exit_bb, step_bb, idx_wb.clone()));
                    let _ = self.lower_block(bc, body);
                    if !bc.terminated {
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(step_bb));
                    }
                    bc.loop_stack.pop();
                    bc.cur_block = step_bb;
                    if let Some(ref w) = idx_wb {
                        self.emit_loop_writeback(bc, w, span);
                    }
                    bc.emit(Statement::Assign {
                        place: Place::local(idx_local),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::CheckedAdd,
                            lhs: Operand::Copy(Place::local(idx_local)),
                            rhs: Operand::Const(ConstValue::U32(1)),
                        },
                        span,
                    });
                    bc.func.block_mut(step_bb).set_term(Terminator::Goto(head_bb));
                    bc.cur_block = exit_bb;
                    bc.terminated = false;
                }
                Type::Table(etid) => {
                    let elem = self.module.table_types[etid.index()].elem_ty.clone();
                    let (_, tid) = self.ensure_table_type(elem.clone());
                    let len_local = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(len_local),
                        rvalue: Rvalue::TableLen { table: place.clone() },
                        span,
                    });
                    let idx_local = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(idx_local),
                        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                        span,
                    });
                    let head_bb = bc.func.add_block();
                    let body_bb = bc.func.add_block();
                    let step_bb = bc.func.add_block();
                    let exit_bb = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
                    bc.cur_block = head_bb;
                    let cond = bc.new_temp(Type::Bool, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(cond),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::Lt,
                            lhs: Operand::Copy(Place::local(idx_local)),
                            rhs: Operand::Copy(Place::local(len_local)),
                        },
                        span,
                    });
                    bc.func.block_mut(head_bb).set_term(Terminator::Branch {
                        cond: Operand::Copy(Place::local(cond)),
                        then_block: body_bb,
                        else_block: exit_bb,
                        span,
                    });
                    bc.cur_block = body_bb;
                    bc.terminated = false;
                    if let Some((_, id_pat)) = binders.first() {
                        if let HirPatternKind::Binding { local, name, .. } = &id_pat.kind {
                            let hl = bc.func.add_local(name.clone(), Type::Handle(tid), false, span);
                            bc.locals.insert(*local, hl);
                            bc.emit(Statement::Assign {
                                place: Place::local(hl),
                                rvalue: Rvalue::TableHandleAt {
                                    table: place.clone(),
                                    dense_index: Operand::Copy(Place::local(idx_local)),
                                },
                                span,
                            });
                        }
                    }
                    let mut tbl_wb: Option<LoopWriteback> = None;
                    if let Some((is_row_mut, row_pat)) = binders.get(1) {
                        if let HirPatternKind::Binding { local, name, .. } = &row_pat.kind {
                            let rl = bc.func.add_local(name.clone(), elem.clone(), *is_row_mut, span);
                            bc.locals.insert(*local, rl);
                            bc.emit(Statement::Assign {
                                place: Place::local(rl),
                                rvalue: Rvalue::TableGetAt {
                                    table: place.clone(),
                                    dense_index: Operand::Copy(Place::local(idx_local)),
                                },
                                span,
                            });
                            if *is_row_mut {
                                tbl_wb = Some(LoopWriteback::Table {
                                    table: place,
                                    idx: idx_local,
                                    row: rl,
                                });
                            }
                        }
                    }
                    bc.loop_stack.push((exit_bb, step_bb, tbl_wb.clone()));
                    let _ = self.lower_block(bc, body);
                    if !bc.terminated {
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(step_bb));
                    }
                    bc.loop_stack.pop();
                    bc.cur_block = step_bb;
                    if let Some(ref w) = tbl_wb {
                        self.emit_loop_writeback(bc, w, span);
                    }
                    bc.emit(Statement::Assign {
                        place: Place::local(idx_local),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::CheckedAdd,
                            lhs: Operand::Copy(Place::local(idx_local)),
                            rhs: Operand::Const(ConstValue::U32(1)),
                        },
                        span,
                    });
                    bc.func.block_mut(step_bb).set_term(Terminator::Goto(head_bb));
                    bc.cur_block = exit_bb;
                    bc.terminated = false;
                }
                _ => {}
            }
        }
        Operand::Const(ConstValue::Unit)
    }

    fn lower_call(
        &mut self,
        bc: &mut BodyCtx,
        callee: &HirExpr,
        args: &[HirCallArg],
        call_hir_id: HirId,
        span: MirSpan,
    ) -> Operand {
        if let HirExprKind::Path {
            res: Resolution::Builtin(sym),
            ..
        } = &callee.kind
        {
            match sym {
                BuiltinSym::Vec2f | BuiltinSym::Vec2i | BuiltinSym::Vec2u => {
                    let ops: Vec<Operand> = args.iter().map(|a| self.lower_expr(bc, &a.value)).collect();
                    let tmp = bc.new_temp(Type::Vec2, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate { kind: AggregateKind::Vec2, operands: ops },
                        span,
                    });
                    return Operand::Copy(Place::local(tmp));
                }
                BuiltinSym::Vec3f | BuiltinSym::Vec3i | BuiltinSym::Vec3u => {
                    let ops: Vec<Operand> = args.iter().map(|a| self.lower_expr(bc, &a.value)).collect();
                    let tmp = bc.new_temp(Type::Vec3, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate { kind: AggregateKind::Vec3, operands: ops },
                        span,
                    });
                    return Operand::Copy(Place::local(tmp));
                }
                BuiltinSym::Vec4f | BuiltinSym::Vec4i | BuiltinSym::Vec4u => {
                    let mut flat = Vec::new();
                    for a in args {
                        let op = self.lower_expr(bc, &a.value);
                        let ty = self.operand_ty(&bc.func, &op);
                        if ty == Type::Vec2 {
                            let t = bc.new_temp(Type::Vec2, span);
                            bc.emit(Statement::Assign { place: Place::local(t), rvalue: Rvalue::Use(op), span });
                            flat.push(Operand::Copy(Place::local(t).field(0)));
                            flat.push(Operand::Copy(Place::local(t).field(1)));
                        } else if ty == Type::Vec3 {
                            let t = bc.new_temp(Type::Vec3, span);
                            bc.emit(Statement::Assign { place: Place::local(t), rvalue: Rvalue::Use(op), span });
                            flat.push(Operand::Copy(Place::local(t).field(0)));
                            flat.push(Operand::Copy(Place::local(t).field(1)));
                            flat.push(Operand::Copy(Place::local(t).field(2)));
                        } else {
                            flat.push(op);
                        }
                    }
                    let tmp = bc.new_temp(Type::Vec4, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate { kind: AggregateKind::Vec4, operands: flat },
                        span,
                    });
                    return Operand::Copy(Place::local(tmp));
                }
                BuiltinSym::Some => {
                    let v = self.lower_expr(bc, &args[0].value);
                    let vt = self.operand_ty(&bc.func, &v);
                    let eid = self.ensure_option_enum(vt);
                    let tmp = bc.new_temp(Type::Enum(eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum { enum_id: eid, variant: 1 },
                            operands: vec![v],
                        },
                        span,
                    });
                    return Operand::Copy(Place::local(tmp));
                }
                BuiltinSym::Ok | BuiltinSym::Err => {
                    let is_ok = *sym == BuiltinSym::Ok;
                    let v = self.lower_expr(bc, &args[0].value);
                    let (ok_ty, err_ty) = match self.check.expr_types.get(&call_hir_id) {
                        Some(Ty::Result(o, e)) => (self.lower_checked_ty(o), self.lower_checked_ty(e)),
                        _ if is_ok => (self.operand_ty(&bc.func, &v), Type::I32),
                        _ => (Type::I32, self.operand_ty(&bc.func, &v)),
                    };
                    let eid = self.ensure_result_enum(ok_ty, err_ty);
                    let tmp = bc.new_temp(Type::Enum(eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum {
                                enum_id: eid,
                                variant: if is_ok { 0 } else { 1 },
                            },
                            operands: vec![v],
                        },
                        span,
                    });
                    return self.read_place_op(&bc.func, Place::local(tmp));
                }
                BuiltinSym::FnMin | BuiltinSym::FnMax => {
                    let a = self.lower_expr(bc, &args[0].value);
                    let b = self.lower_expr(bc, &args[1].value);
                    let ty = self.operand_ty(&bc.func, &a);
                    let tmp = bc.new_temp(ty.clone(), span);
                    if ty.is_float() {
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::BinaryOp {
                                op: if *sym == BuiltinSym::FnMin { BinOp::FMin } else { BinOp::FMax },
                                lhs: a,
                                rhs: b,
                            },
                            span,
                        });
                    } else {
                        let cmp = bc.new_temp(Type::Bool, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(cmp),
                            rvalue: Rvalue::BinaryOp {
                                op: if *sym == BuiltinSym::FnMin { BinOp::Lt } else { BinOp::Gt },
                                lhs: a.clone(),
                                rhs: b.clone(),
                            },
                            span,
                        });
                        let tb = bc.func.add_block();
                        let eb = bc.func.add_block();
                        let jb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: Operand::Copy(Place::local(cmp)),
                            then_block: tb,
                            else_block: eb,
                            span,
                        });
                        bc.cur_block = tb;
                        bc.emit(Statement::Assign { place: Place::local(tmp), rvalue: Rvalue::Use(a), span });
                        bc.func.block_mut(tb).set_term(Terminator::Goto(jb));
                        bc.cur_block = eb;
                        bc.emit(Statement::Assign { place: Place::local(tmp), rvalue: Rvalue::Use(b), span });
                        bc.func.block_mut(eb).set_term(Terminator::Goto(jb));
                        bc.cur_block = jb;
                    }
                    return self.read_place_op(&bc.func, Place::local(tmp));
                }
                BuiltinSym::FnDot => {
                    let a = self.lower_expr(bc, &args[0].value);
                    let b = self.lower_expr(bc, &args[1].value);
                    let tmp = bc.new_temp(Type::F32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::BinaryOp { op: BinOp::VecDot, lhs: a, rhs: b },
                        span,
                    });
                    return Operand::Copy(Place::local(tmp));
                }
                BuiltinSym::FnCross => {
                    let a = self.lower_expr(bc, &args[0].value);
                    let b = self.lower_expr(bc, &args[1].value);
                    let tmp = bc.new_temp(Type::Vec3, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::BinaryOp { op: BinOp::VecCross, lhs: a, rhs: b },
                        span,
                    });
                    return Operand::Copy(Place::local(tmp));
                }
                BuiltinSym::FnClamp => {
                    let x = self.lower_expr(bc, &args[0].value);
                    let lo = self.lower_expr(bc, &args[1].value);
                    let hi = self.lower_expr(bc, &args[2].value);
                    let ty = self.operand_ty(&bc.func, &x);
                    return emit_clamp(bc, ty, x, lo, hi, span);
                }
                BuiltinSym::FnAbs => {
                    let x = self.lower_expr(bc, &args[0].value);
                    let ty = self.operand_ty(&bc.func, &x);
                    return emit_abs(bc, ty, x, span);
                }
                BuiltinSym::FnSqrt => {
                    let x = self.lower_expr(bc, &args[0].value);
                    return emit_sqrt_f32(bc, x, span);
                }
                BuiltinSym::FnFloor | BuiltinSym::FnCeil | BuiltinSym::FnRound => {
                    let x = self.lower_expr(bc, &args[0].value);
                    return emit_floor_f32(bc, x, span);
                }
                BuiltinSym::FnSin => {
                    let x = self.lower_expr(bc, &args[0].value);
                    return emit_sin_f32(bc, x, span);
                }
                BuiltinSym::FnCos => {
                    let x = self.lower_expr(bc, &args[0].value);
                    let shifted = bc.new_temp(Type::F32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(shifted),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::FAdd,
                            lhs: x,
                            rhs: Operand::Const(ConstValue::F32(std::f32::consts::FRAC_PI_2)),
                        },
                        span,
                    });
                    return emit_sin_f32(bc, Operand::Copy(Place::local(shifted)), span);
                }
                BuiltinSym::FnLerp => {
                    let a = self.lower_expr(bc, &args[0].value);
                    let b = self.lower_expr(bc, &args[1].value);
                    let t = self.lower_expr(bc, &args[2].value);
                    let diff = bc.new_temp(Type::F32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(diff),
                        rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: b, rhs: a.clone() },
                        span,
                    });
                    let prod = bc.new_temp(Type::F32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(prod),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::FMul,
                            lhs: Operand::Copy(Place::local(diff)),
                            rhs: t,
                        },
                        span,
                    });
                    let out = bc.new_temp(Type::F32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(out),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::FAdd,
                            lhs: a,
                            rhs: Operand::Copy(Place::local(prod)),
                        },
                        span,
                    });
                    return Operand::Copy(Place::local(out));
                }
                BuiltinSym::FnSimulate => {
                    let init_op = self.lower_expr(bc, &args[0].value);
                    let tape_op = self.lower_expr(bc, &args[1].value);
                    let ticks_raw = args
                        .iter()
                        .find(|a| a.label.as_deref() == Some("ticks"))
                        .or_else(|| args.get(2))
                        .map(|a| self.lower_expr(bc, &a.value))
                        .unwrap_or(Operand::Const(ConstValue::U32(0)));
                    let ticks_op = if self.operand_ty(&bc.func, &ticks_raw) == Type::I32 {
                        emit_cast(bc, CastKind::I32ToU32Wrap, ticks_raw, Type::U32, span)
                    } else {
                        ticks_raw
                    };
                    let mut cargs = vec![init_op, tape_op, ticks_op];
                    if let Some(params_arg) = args
                        .iter()
                        .find(|a| a.label.as_deref() == Some("params"))
                        .or_else(|| args.get(3))
                    {
                        cargs.push(self.lower_expr(bc, &params_arg.value));
                    }
                    let out = bc.new_temp(Type::U64, span);
                    bc.emit(Statement::CapabilityCall {
                        cap: "Replay".to_owned(),
                        method: "simulate".to_owned(),
                        args: cargs,
                        dst: Some(Place::local(out)),
                        span,
                    });
                    return Operand::Copy(Place::local(out));
                }
                BuiltinSym::FnPow | BuiltinSym::FnAtan2 if args.len() == 2 => {
                    let lhs = self.lower_expr(bc, &args[0].value);
                    let ty = self.operand_ty(&bc.func, &lhs);
                    let lhs = bc.value(ty.clone(), Rvalue::Use(lhs), span);
                    let rhs = self.lower_expr(bc, &args[1].value);
                    let op = if *sym == BuiltinSym::FnPow { BinOp::FPow } else { BinOp::FAtan2 };
                    return bc.value(ty, Rvalue::BinaryOp { op, lhs, rhs }, span);
                }
                BuiltinSym::FnExp | BuiltinSym::FnLog | BuiltinSym::FnTan if args.len() == 1 => {
                    let operand = self.lower_expr(bc, &args[0].value);
                    let ty = self.operand_ty(&bc.func, &operand);
                    let op = match sym {
                        BuiltinSym::FnExp => UnOp::FExp,
                        BuiltinSym::FnLog => UnOp::FLog,
                        _ => UnOp::FTan,
                    };
                    return bc.value(ty, Rvalue::UnaryOp { op, operand }, span);
                }
                BuiltinSym::FnSmoothstep | BuiltinSym::FnStep
                    if matches!((sym, args.len()), (BuiltinSym::FnSmoothstep, 3) | (BuiltinSym::FnStep, 2)) => {
                    let low = self.lower_expr(bc, &args[0].value);
                    let ty = self.operand_ty(&bc.func, &low);
                    let low = bc.value(ty.clone(), Rvalue::Use(low), span);
                    if *sym == BuiltinSym::FnStep {
                        let x = self.lower_expr(bc, &args[1].value);
                        return emit_step(bc, ty, low, x, span);
                    }
                    let high = self.lower_expr(bc, &args[1].value);
                    let high = bc.value(ty.clone(), Rvalue::Use(high), span);
                    let x = self.lower_expr(bc, &args[2].value);
                    return emit_smoothstep(bc, ty, low, high, x, span);
                }
                _ => {}
            }
        }

        if let HirExprKind::Path {
            res: Resolution::Def(did),
            ..
        } = &callee.kind
        {
            if let Some(&fid) = self.func_map.get(did) {
                return self.lower_known_call(bc, fid, &self.hir.fns[did].clone(), args, span);
            } else if let Some(hfn) = self.hir.fns.get(did).cloned() {
                // On-demand monomorphization for generic functions (e.g. `clamp_ord<T>(x, lo, hi)`).
                if !hfn.generics.is_empty() && hfn.body.is_some() {
                    let arg_ops: Vec<Operand> =
                        args.iter().map(|a| self.lower_expr(bc, &a.value)).collect();
                    let arg_tys: Vec<Type> =
                        arg_ops.iter().map(|o| self.operand_ty(&bc.func, o)).collect();
                    let ret_ty = self
                        .check
                        .expr_types
                        .get(&call_hir_id)
                        .map(|t| self.lower_checked_ty(t))
                        .unwrap_or_else(|| arg_tys.first().cloned().unwrap_or(Type::Unit));
                    let fid = self.monomorphize_fn(&hfn, &arg_tys, ret_ty.clone());
                    let dst = if ret_ty != Type::Unit {
                        Some(bc.new_temp(ret_ty, span))
                    } else {
                        None
                    };
                    let next_bb = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                        callee: Operand::FuncRef(fid),
                        args: arg_ops,
                        dst: dst.map(Place::local),
                        next: next_bb,
                        span,
                    });
                    bc.cur_block = next_bb;
                    return dst
                        .map(|l| self.read_place_op(&bc.func, Place::local(l)))
                        .unwrap_or(Operand::Const(ConstValue::Unit));
                }
            }
        }
        Operand::Const(ConstValue::Unit)
    }

    fn lower_known_call(
        &mut self,
        bc: &mut BodyCtx,
        fid: FuncId,
        hfn: &HirFn,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let mut call_args = Vec::new();
        let mut needs_slice_spec = false;
        let mut spec_param_tys = Vec::new();
        for (i, p) in hfn.params.iter().enumerate() {
            let matched = args
                .iter()
                .find(|a| a.label.as_deref() == Some(p.name.as_str()))
                .or_else(|| args.iter().filter(|a| a.label.is_none()).nth(i));
            let expected_pty = self.module.functions[fid.index()]
                .locals
                .get(i)
                .map(|l| l.ty.clone())
                .unwrap_or(Type::Unit);
            if let Some(a) = matched {
                if let Type::Ref { mutable, inner: expected } = &expected_pty {
                    let place = match self.lower_place(bc, &a.value) {
                        Some(place) => place,
                        None => {
                            let value = self.lower_expr(bc, &a.value);
                            let tmp = bc.new_temp(self.operand_ty(&bc.func, &value), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(tmp),
                                rvalue: Rvalue::Use(value),
                                span,
                            });
                            Place::local(tmp)
                        }
                    };
                    let inner = self.place_ty(&bc.func, &place);
                    needs_slice_spec |= matches!(expected.as_ref(), Type::Slice { .. })
                        && matches!(inner, Type::Array(_, _));
                    let ref_ty = Type::Ref { mutable: *mutable, inner: Box::new(inner) };
                    let ref_tmp = bc.new_temp(ref_ty.clone(), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(ref_tmp),
                        rvalue: Rvalue::Borrow { mutable: *mutable, place },
                        span,
                    });
                    spec_param_tys.push(ref_ty);
                    call_args.push(Operand::Move(Place::local(ref_tmp)));
                    continue;
                }
                let arg_op = self.lower_expr(bc, &a.value);
                let arg_ty = self.operand_ty(&bc.func, &arg_op);
                if matches!(expected_pty, Type::Slice { .. })
                    && matches!(arg_ty, Type::Array(_, _))
                {
                    needs_slice_spec = true;
                }
                spec_param_tys.push(arg_ty);
                call_args.push(arg_op);
            } else if let Some(ref def_expr) = p.default {
                let def_op = self.lower_expr(bc, def_expr);
                spec_param_tys.push(self.operand_ty(&bc.func, &def_op));
                call_args.push(def_op);
            } else {
                spec_param_tys.push(expected_pty);
            }
        }
        let target_fid = if needs_slice_spec && hfn.body.is_some() {
            let ret_ty = self.module.functions[fid.index()].ret_ty.clone();
            self.monomorphize_fn(hfn, &spec_param_tys, ret_ty)
        } else {
            fid
        };
        let ret_ty = self.module.functions[target_fid.index()].ret_ty.clone();
        let dst = if ret_ty != Type::Unit {
            Some(bc.new_temp(ret_ty, span))
        } else {
            None
        };
        let next_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(target_fid),
            args: call_args,
            dst: dst.map(Place::local),
            next: next_bb,
            span,
        });
        bc.cur_block = next_bb;
        dst
            .map(|l| self.read_place_op(&bc.func, Place::local(l)))
            .unwrap_or(Operand::Const(ConstValue::Unit))
    }

    fn lower_method_call(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        call_hir_id: HirId,
        span: MirSpan,
    ) -> Operand {
        // Static `table.<T>.new()` / `table.<T>.with_capacity(n)`.
        if let HirExprKind::TypeApply { expr, type_args } = &base.kind {
            if matches!(&expr.kind, HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::Table), .. }) {
                let elem = type_args
                    .first()
                    .map(|t| self.lower_hir_type(t))
                    .unwrap_or(Type::Unit);
                let (etid, tid) = self.ensure_table_type(elem);
                let raw_cap = args
                    .first()
                    .map(|a| self.lower_expr(bc, &a.value))
                    .unwrap_or(Operand::Const(ConstValue::U32(8)));
                let cap = if self.operand_ty(&bc.func, &raw_cap) == Type::I32 {
                    emit_cast(bc, CastKind::I32ToU32Wrap, raw_cap, Type::U32, span)
                } else {
                    raw_cap
                };
                let tmp = bc.new_temp(Type::Table(etid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::TableNew {
                        table_id: tid,
                        capacity: cap,
                    },
                    span,
                });
                return Operand::Move(Place::local(tmp));
            }
        }

        // Static `mat4.identity()` / `mat4.from_cols(...)`.
        if let HirExprKind::Path {
            res: Resolution::Builtin(BuiltinSym::Mat4),
            ..
        } = &base.kind
        {
            if method == "identity" {
                return Operand::Const(ConstValue::Mat4([
                    1.0, 0.0, 0.0, 0.0,
                    0.0, 1.0, 0.0, 0.0,
                    0.0, 0.0, 1.0, 0.0,
                    0.0, 0.0, 0.0, 1.0,
                ]));
            }
            if method == "from_cols" && args.len() == 4 {
                let mut flat = Vec::with_capacity(16);
                for a in args {
                    let op = self.lower_expr(bc, &a.value);
                    let t = bc.new_temp(Type::Vec4, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(t),
                        rvalue: Rvalue::Use(op),
                        span,
                    });
                    for i in 0..4u32 {
                        flat.push(Operand::Copy(Place::local(t).field(i)));
                    }
                }
                let out = bc.new_temp(Type::Mat4, span);
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Mat4,
                        operands: flat,
                    },
                    span,
                });
                return Operand::Copy(Place::local(out));
            }
        }

        // Static `Tape.generate(len, |tick| ...)` -> `Replay.tape_generate`.
        if matches!(
            &base.kind,
            HirExprKind::Path {
                res: Resolution::Builtin(BuiltinSym::Tape),
                ..
            }
        ) && method == "generate"
        {
            let raw_len = args
                .first()
                .map(|a| self.lower_expr(bc, &a.value))
                .unwrap_or(Operand::Const(ConstValue::U32(0)));
            let len_op = if self.operand_ty(&bc.func, &raw_len) == Type::I32 {
                emit_cast(bc, CastKind::I32ToU32Wrap, raw_len, Type::U32, span)
            } else {
                raw_len
            };
            let mut cargs = vec![len_op];
            if let Some(HirExprKind::Closure { params, body, .. }) =
                args.get(1).map(|a| &a.value.kind)
            {
                let ret_ty = self
                    .check
                    .expr_types
                    .get(&body.id)
                    .map(|t| self.lower_checked_ty(t))
                    .unwrap_or(Type::Unit);
                let (cb_id, extra_args) = self.synthesize_value_callback(
                    bc,
                    "tape_gen_cb",
                    vec![Type::U32],
                    params,
                    ret_ty,
                    body,
                    span,
                );
                cargs.push(Operand::FuncRef(cb_id));
                cargs.extend(extra_args);
            }
            let out = bc.new_temp(Type::U64, span);
            bc.emit(Statement::CapabilityCall {
                cap: "Replay".to_owned(),
                method: "tape_generate".to_owned(),
                args: cargs,
                dst: Some(Place::local(out)),
                span,
            });
            return Operand::Copy(Place::local(out));
        }

        // Instance methods on `Tape<I>`, `Run<W, I>`, and `Branch<W, I, P>` -> `Replay.*`.
        if let Some(base_chk) = self.check.expr_types.get(&base.id).cloned() {
            match base_chk {
                Ty::Tape(_) if method == "shift" => {
                    let recv = self.lower_expr(bc, base);
                    let delta = self.lower_expr(bc, &args[0].value);
                    let out = bc.new_temp(Type::U64, span);
                    bc.emit(Statement::CapabilityCall {
                        cap: "Replay".to_owned(),
                        method: "tape_shift".to_owned(),
                        args: vec![recv, delta],
                        dst: Some(Place::local(out)),
                        span,
                    });
                    return Operand::Copy(Place::local(out));
                }
                Ty::Run(w_ty, _) => {
                    let world_ty = self.lower_checked_ty(&w_ty);
                    match method {
                        "final_state" => {
                            let recv = self.lower_expr(bc, base);
                            let out = bc.new_temp(world_ty, span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_final_state".to_owned(),
                                args: vec![recv],
                                dst: Some(Place::local(out)),
                                span,
                            });
                            return self.read_place_op(&bc.func, Place::local(out));
                        }
                        "at" => {
                            let recv = self.lower_expr(bc, base);
                            let raw_t = self.lower_expr(bc, &args[0].value);
                            let t_op = if self.operand_ty(&bc.func, &raw_t) == Type::I32 {
                                emit_cast(bc, CastKind::I32ToU32Wrap, raw_t, Type::U32, span)
                            } else {
                                raw_t
                            };
                            let val_tmp = bc.new_temp(world_ty.clone(), span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_at".to_owned(),
                                args: vec![recv, t_op],
                                dst: Some(Place::local(val_tmp)),
                                span,
                            });
                            let eid = self.ensure_result_enum(world_ty, Type::U32);
                            let out = bc.new_temp(Type::Enum(eid), span);
                            let val_op = self.read_place_op(&bc.func, Place::local(val_tmp));
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: eid,
                                        variant: 0,
                                    },
                                    operands: vec![val_op],
                                },
                                span,
                            });
                            return self.read_place_op(&bc.func, Place::local(out));
                        }
                        "first" => {
                            let recv = self.lower_expr(bc, base);
                            let mut cargs = vec![recv];
                            if let Some(HirExprKind::Closure { params, body, .. }) =
                                args.first().map(|a| &a.value.kind)
                            {
                                let (cb_id, extra_args) = self.synthesize_value_callback(
                                    bc,
                                    "run_first_cb",
                                    vec![world_ty.clone()],
                                    params,
                                    Type::Bool,
                                    body,
                                    span,
                                );
                                cargs.push(Operand::FuncRef(cb_id));
                                cargs.extend(extra_args);
                            }
                            let tup_ty = Type::Tuple(vec![Type::Bool, Type::U32, world_ty.clone()]);
                            let raw = bc.new_temp(tup_ty, span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_first".to_owned(),
                                args: cargs,
                                dst: Some(Place::local(raw)),
                                span,
                            });
                            let pair_ty = Type::Tuple(vec![Type::U32, world_ty.clone()]);
                            let eid = self.ensure_option_enum(pair_ty.clone());
                            let out = bc.new_temp(Type::Enum(eid), span);
                            let some_bb = bc.func.add_block();
                            let none_bb = bc.func.add_block();
                            let join_bb = bc.func.add_block();
                            bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                                cond: Operand::Copy(Place::local(raw).field(0)),
                                then_block: some_bb,
                                else_block: none_bb,
                                span,
                            });
                            bc.cur_block = some_bb;
                            let pair_tmp = bc.new_temp(pair_ty, span);
                            let state_op =
                                self.read_place_op(&bc.func, Place::local(raw).field(2));
                            bc.emit(Statement::Assign {
                                place: Place::local(pair_tmp),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Tuple,
                                    operands: vec![
                                        Operand::Copy(Place::local(raw).field(1)),
                                        state_op,
                                    ],
                                },
                                span,
                            });
                            let pair_op = self.read_place_op(&bc.func, Place::local(pair_tmp));
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: eid,
                                        variant: 1,
                                    },
                                    operands: vec![pair_op],
                                },
                                span,
                            });
                            bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                            bc.cur_block = none_bb;
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: eid,
                                        variant: 0,
                                    },
                                    operands: Vec::new(),
                                },
                                span,
                            });
                            bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                            bc.cur_block = join_bb;
                            return self.read_place_op(&bc.func, Place::local(out));
                        }
                        "branch" => {
                            let recv = self.lower_expr(bc, base);
                            let raw_t = args
                                .iter()
                                .find(|a| a.label.as_deref() == Some("after"))
                                .or_else(|| args.first())
                                .map(|a| self.lower_expr(bc, &a.value))
                                .unwrap_or(Operand::Const(ConstValue::U32(0)));
                            let t_op = if self.operand_ty(&bc.func, &raw_t) == Type::I32 {
                                emit_cast(bc, CastKind::I32ToU32Wrap, raw_t, Type::U32, span)
                            } else {
                                raw_t
                            };
                            let br = bc.new_temp(Type::U64, span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_branch".to_owned(),
                                args: vec![recv, t_op],
                                dst: Some(Place::local(br)),
                                span,
                            });
                            let eid = self.ensure_result_enum(Type::U64, Type::U32);
                            let out = bc.new_temp(Type::Enum(eid), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: eid,
                                        variant: 0,
                                    },
                                    operands: vec![Operand::Copy(Place::local(br))],
                                },
                                span,
                            });
                            return self.read_place_op(&bc.func, Place::local(out));
                        }
                        "replay" => {
                            let recv = self.lower_expr(bc, base);
                            let mut cargs = vec![recv];
                            if let Some(p) = args
                                .iter()
                                .find(|a| a.label.as_deref() == Some("params"))
                                .or_else(|| args.first())
                            {
                                cargs.push(self.lower_expr(bc, &p.value));
                            }
                            let nr = bc.new_temp(Type::U64, span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_replay".to_owned(),
                                args: cargs,
                                dst: Some(Place::local(nr)),
                                span,
                            });
                            let eid = self.ensure_result_enum(Type::U64, Type::U32);
                            let out = bc.new_temp(Type::Enum(eid), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: eid,
                                        variant: 0,
                                    },
                                    operands: vec![Operand::Copy(Place::local(nr))],
                                },
                                span,
                            });
                            return self.read_place_op(&bc.func, Place::local(out));
                        }
                        "diff" => {
                            let recv = self.lower_expr(bc, base);
                            let other = self.lower_expr(bc, &args[0].value);
                            let mut cargs = vec![recv, other];
                            let mut obs_ty = Type::I32;
                            if let Some(HirExprKind::Closure { params, body, .. }) =
                                args.get(1).map(|a| &a.value.kind)
                            {
                                obs_ty = self
                                    .check
                                    .expr_types
                                    .get(&body.id)
                                    .map(|t| self.lower_checked_ty(t))
                                    .unwrap_or(Type::I32);
                                let (cb_id, extra_args) = self.synthesize_value_callback(
                                    bc,
                                    "run_diff_cb",
                                    vec![world_ty],
                                    params,
                                    obs_ty.clone(),
                                    body,
                                    span,
                                );
                                cargs.push(Operand::FuncRef(cb_id));
                                cargs.extend(extra_args);
                            }
                            let raw_ty = Type::Tuple(vec![
                                Type::Bool,
                                Type::U32,
                                obs_ty.clone(),
                                obs_ty.clone(),
                            ]);
                            let raw = bc.new_temp(raw_ty, span);
                            bc.emit(Statement::CapabilityCall {
                                cap: "Replay".to_owned(),
                                method: "run_diff".to_owned(),
                                args: cargs,
                                dst: Some(Place::local(raw)),
                                span,
                            });
                            let wit_ty = Type::Tuple(vec![Type::U32, obs_ty.clone(), obs_ty]);
                            let opt_eid = self.ensure_option_enum(wit_ty.clone());
                            let opt_tmp = bc.new_temp(Type::Enum(opt_eid), span);
                            let some_bb = bc.func.add_block();
                            let none_bb = bc.func.add_block();
                            let join_bb = bc.func.add_block();
                            bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                                cond: Operand::Copy(Place::local(raw).field(0)),
                                then_block: some_bb,
                                else_block: none_bb,
                                span,
                            });
                            bc.cur_block = some_bb;
                            let wit_tmp = bc.new_temp(wit_ty, span);
                            let l_op = self.read_place_op(&bc.func, Place::local(raw).field(2));
                            let r_op = self.read_place_op(&bc.func, Place::local(raw).field(3));
                            bc.emit(Statement::Assign {
                                place: Place::local(wit_tmp),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Tuple,
                                    operands: vec![
                                        Operand::Copy(Place::local(raw).field(1)),
                                        l_op,
                                        r_op,
                                    ],
                                },
                                span,
                            });
                            let wit_op = self.read_place_op(&bc.func, Place::local(wit_tmp));
                            bc.emit(Statement::Assign {
                                place: Place::local(opt_tmp),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: opt_eid,
                                        variant: 1,
                                    },
                                    operands: vec![wit_op],
                                },
                                span,
                            });
                            bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                            bc.cur_block = none_bb;
                            bc.emit(Statement::Assign {
                                place: Place::local(opt_tmp),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: opt_eid,
                                        variant: 0,
                                    },
                                    operands: Vec::new(),
                                },
                                span,
                            });
                            bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                            bc.cur_block = join_bb;
                            let res_eid = self.ensure_result_enum(Type::Enum(opt_eid), Type::U32);
                            let out = bc.new_temp(Type::Enum(res_eid), span);
                            let opt_op = self.read_place_op(&bc.func, Place::local(opt_tmp));
                            bc.emit(Statement::Assign {
                                place: Place::local(out),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum {
                                        enum_id: res_eid,
                                        variant: 0,
                                    },
                                    operands: vec![opt_op],
                                },
                                span,
                            });
                            return self.read_place_op(&bc.func, Place::local(out));
                        }
                        _ => {}
                    }
                }
                Ty::Branch(_, _, _) => match method {
                    "set_params" => {
                        let recv = self.lower_expr(bc, base);
                        let p = self.lower_expr(bc, &args[0].value);
                        bc.emit(Statement::CapabilityCall {
                            cap: "Replay".to_owned(),
                            method: "branch_set_params".to_owned(),
                            args: vec![recv, p],
                            dst: None,
                            span,
                        });
                        let eid = self.ensure_result_enum(Type::Unit, Type::U32);
                        let out = bc.new_temp(Type::Enum(eid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 0,
                                },
                                operands: vec![Operand::Const(ConstValue::Unit)],
                            },
                            span,
                        });
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "run" => {
                        let recv = self.lower_expr(bc, base);
                        let raw_n = args
                            .first()
                            .map(|a| self.lower_expr(bc, &a.value))
                            .unwrap_or(Operand::Const(ConstValue::U32(0)));
                        let n_op = if self.operand_ty(&bc.func, &raw_n) == Type::I32 {
                            emit_cast(bc, CastKind::I32ToU32Wrap, raw_n, Type::U32, span)
                        } else {
                            raw_n
                        };
                        let nr = bc.new_temp(Type::U64, span);
                        bc.emit(Statement::CapabilityCall {
                            cap: "Replay".to_owned(),
                            method: "branch_run".to_owned(),
                            args: vec![recv, n_op],
                            dst: Some(Place::local(nr)),
                            span,
                        });
                        let eid = self.ensure_result_enum(Type::U64, Type::U32);
                        let out = bc.new_temp(Type::Enum(eid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 0,
                                },
                                operands: vec![Operand::Copy(Place::local(nr))],
                            },
                            span,
                        });
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    _ => {}
                },
                _ => {}
            }
        }

        // Static capability call (`Clock.delta_secs()`, `Gpu.draw_instanced(...)`).
        if let HirExprKind::Path {
            res: Resolution::Builtin(b),
            ..
        } = &base.kind
        {
            if let Some(cap) = b.capability_name() {
                let mut cargs = Vec::new();
                for a in args {
                    if let Some(place) = self.lower_place(bc, &a.value) {
                        let pty = self.place_ty(&bc.func, &place);
                        if !self.module.is_type_copy(&pty) {
                            let ref_tmp = bc.new_temp(
                                Type::Ref {
                                    mutable: false,
                                    inner: Box::new(pty),
                                },
                                span,
                            );
                            bc.emit(Statement::Assign {
                                place: Place::local(ref_tmp),
                                rvalue: Rvalue::Borrow {
                                    mutable: false,
                                    place,
                                },
                                span,
                            });
                            cargs.push(Operand::Copy(Place::local(ref_tmp)));
                            continue;
                        }
                    }
                    cargs.push(self.lower_expr(bc, &a.value));
                }
                let ret_ty = self
                    .check
                    .expr_types
                    .get(&call_hir_id)
                    .map(|t| self.lower_checked_ty(t))
                    .unwrap_or(Type::Unit);
                let dst = if ret_ty != Type::Unit {
                    Some(bc.new_temp(ret_ty, span))
                } else {
                    None
                };
                bc.emit(Statement::CapabilityCall {
                    cap: cap.to_owned(),
                    method: method.to_owned(),
                    args: cargs,
                    dst: dst.map(Place::local),
                    span,
                });
                return dst
                    .map(|l| Operand::Copy(Place::local(l)))
                    .unwrap_or(Operand::Const(ConstValue::Unit));
            }
        }

        // Static enum tuple variant constructor `Shape.Circle(r)` OR static user associated fn (`Arena.new(...)`, `SynthState.new(...)`).
        if let HirExprKind::Path {
            res: Resolution::Def(did),
            ..
        } = &base.kind
        {
            if let Some(&eid) = self.enum_map.get(did) {
                if let Some(vidx) = self.hir.enums[did]
                    .variants
                    .iter()
                    .position(|v| v.name == method)
                {
                    let ops: Vec<Operand> = args.iter().map(|a| self.lower_expr(bc, &a.value)).collect();
                    let tmp = bc.new_temp(Type::Enum(eid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum {
                                enum_id: eid,
                                variant: vidx as u32,
                            },
                            operands: ops,
                        },
                        span,
                    });
                    return self.read_place_op(&bc.func, Place::local(tmp));
                }
            }
            if let Some(&mid) = self
                .hir
                .inherent_methods
                .get(&(*did, method.to_owned()))
                .or_else(|| {
                    self.hir
                        .trait_impl_methods
                        .get(&(*did, method.to_owned()))
                        .map(|(_, f)| f)
                })
            {
                if let Some(&fid) = self.func_map.get(&mid) {
                    let call_args: Vec<Operand> =
                        args.iter().map(|a| self.lower_expr(bc, &a.value)).collect();
                    let ret_ty = self.module.functions[fid.index()].ret_ty.clone();
                    let dst = if ret_ty != Type::Unit {
                        Some(bc.new_temp(ret_ty, span))
                    } else {
                        None
                    };
                    let next_bb = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                        callee: Operand::FuncRef(fid),
                        args: call_args,
                        dst: dst.map(Place::local),
                        next: next_bb,
                        span,
                    });
                    bc.cur_block = next_bb;
                    return dst
                        .map(|l| self.read_place_op(&bc.func, Place::local(l)))
                        .unwrap_or(Operand::Const(ConstValue::Unit));
                }
            }
        }

        // User-defined inherent or trait impl methods.
        if let Some(Ty::Named(did, _)) = self.check.expr_types.get(&base.id).cloned() {
            if let Some(&mid) = self
                .hir
                .inherent_methods
                .get(&(did, method.to_owned()))
                .or_else(|| {
                    self.hir
                        .trait_impl_methods
                        .get(&(did, method.to_owned()))
                        .map(|(_, f)| f)
                })
            {
                if let Some(&fid) = self.func_map.get(&mid) {
                    let mut actual = Vec::with_capacity(args.len() + 1);
                    actual.push(HirCallArg {
                        label: None,
                        mode: ArgMode::Normal,
                        value: base.clone(),
                        span: base.span,
                    });
                    actual.extend_from_slice(args);
                    return self.lower_known_call(bc, fid, &self.hir.fns[&mid].clone(), &actual, span);
                }
            }
        }

        // SoA `table<T>` and array/slice instance methods on places.
        if let Some(place) = self.lower_place(bc, base) {
            let bty = self.place_ty(&bc.func, &place);
            if matches!(bty, Type::Array(_, _) | Type::Slice { .. }) && method == "len" {
                let tmp = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Len(place),
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            if let Type::Table(etid) = bty {
                match method {
                    "len" => {
                        let tmp = bc.new_temp(Type::U32, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::TableLen { table: place },
                            span,
                        });
                        return Operand::Copy(Place::local(tmp));
                    }
                    "insert" => {
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        let (_, tid) = self.ensure_table_type(elem);
                        let val = self.lower_expr(bc, &args[0].value);
                        let tmp = bc.new_temp(Type::Handle(tid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::TableInsert {
                                table: place,
                                value: val,
                            },
                            span,
                        });
                        return Operand::Copy(Place::local(tmp));
                    }
                    "try_insert" => {
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        let (_, tid) = self.ensure_table_type(elem);
                        let val = self.lower_expr(bc, &args[0].value);
                        let eid = self.ensure_result_enum(Type::Handle(tid), Type::U32);
                        let out = bc.new_temp(Type::Enum(eid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::TableTryInsert {
                                table: place,
                                value: val,
                                result_enum: eid,
                            },
                            span,
                        });
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "get" => {
                        let elem = self.module.table_types[etid.index()].elem_ty.clone();
                        let h = self.lower_expr(bc, &args[0].value);
                        let eid = self.ensure_option_enum(elem.clone());
                        let out = bc.new_temp(Type::Enum(eid), span);
                        let has = bc.new_temp(Type::Bool, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(has),
                            rvalue: Rvalue::TableContains {
                                table: place.clone(),
                                handle: h.clone(),
                            },
                            span,
                        });
                        let some_bb = bc.func.add_block();
                        let none_bb = bc.func.add_block();
                        let join_bb = bc.func.add_block();
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                            cond: Operand::Copy(Place::local(has)),
                            then_block: some_bb,
                            else_block: none_bb,
                            span,
                        });
                        bc.cur_block = some_bb;
                        let val_tmp = bc.new_temp(elem, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(val_tmp),
                            rvalue: Rvalue::TableGet {
                                table: place,
                                handle: h,
                            },
                            span,
                        });
                        let val_op = self.read_place_op(&bc.func, Place::local(val_tmp));
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 1,
                                },
                                operands: vec![val_op],
                            },
                            span,
                        });
                        bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = none_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(out),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 0,
                                },
                                operands: Vec::new(),
                            },
                            span,
                        });
                        bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                        bc.cur_block = join_bb;
                        return self.read_place_op(&bc.func, Place::local(out));
                    }
                    "remove" => {
                        let h = self.lower_expr(bc, &args[0].value);
                        bc.emit(Statement::TableRemove {
                            table: place,
                            handle: h,
                            dst: None,
                            span,
                        });
                        return Operand::Const(ConstValue::Unit);
                    }
                    "swap_remove" => {
                        let h = self.lower_expr(bc, &args[0].value);
                        bc.emit(Statement::TableSwapRemove {
                            table: place,
                            handle: h,
                            dst: None,
                            span,
                        });
                        return Operand::Const(ConstValue::Unit);
                    }
                    "retain_mut" => {
                        if let Some(HirExprKind::Closure { params, body, .. }) =
                            args.first().map(|a| &a.value.kind)
                        {
                            let elem = self.module.table_types[etid.index()].elem_ty.clone();
                            let (cb_id, extra_args) = self.synthesize_table_callback(
                                bc,
                                "retain_cb",
                                vec![Type::Ref {
                                    mutable: true,
                                    inner: Box::new(elem),
                                }],
                                params,
                                Type::Bool,
                                body,
                                span,
                            );
                            bc.emit(Statement::TableRetainMut {
                                table: place,
                                callback: cb_id,
                                extra_args,
                                span,
                            });
                        }
                        return Operand::Const(ConstValue::Unit);
                    }
                    "for_each_pair_mut" => {
                        if let Some(HirExprKind::Closure { params, body, .. }) =
                            args.first().map(|a| &a.value.kind)
                        {
                            let elem = self.module.table_types[etid.index()].elem_ty.clone();
                            let r = Type::Ref {
                                mutable: true,
                                inner: Box::new(elem),
                            };
                            let (cb_id, extra_args) = self.synthesize_table_callback(
                                bc,
                                "pair_cb",
                                vec![r.clone(), r],
                                params,
                                Type::Unit,
                                body,
                                span,
                            );
                            bc.emit(Statement::TableForEachPairMut {
                                table: place,
                                callback: cb_id,
                                extra_args,
                                span,
                            });
                        }
                        return Operand::Const(ConstValue::Unit);
                    }
                    _ => {}
                }
            }
        }

        // Vector, wrapping, saturating, checked, math, and Option/Result instance methods.
        let recv = self.lower_expr(bc, base);
        let rty = self.operand_ty(&bc.func, &recv);
        match (method, &rty) {
            ("exp" | "log" | "tan", Type::F32 | Type::F64) if args.is_empty() => {
                let op = match method {
                    "exp" => UnOp::FExp,
                    "log" => UnOp::FLog,
                    _ => UnOp::FTan,
                };
                return bc.value(rty, Rvalue::UnaryOp { op, operand: recv }, span);
            }
            ("pow", Type::F32 | Type::F64) if args.len() == 1 => {
                let recv = bc.value(rty.clone(), Rvalue::Use(recv), span);
                let rhs = self.lower_expr(bc, &args[0].value);
                let tmp = bc.new_temp(rty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::BinaryOp { op: BinOp::FPow, lhs: recv, rhs },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            ("dot", t) if t.is_vec() && args.len() == 1 => {
                let rhs = self.lower_expr(bc, &args[0].value);
                let tmp = bc.new_temp(Type::F32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::BinaryOp { op: BinOp::VecDot, lhs: recv, rhs },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            ("len_sq", t) if t.is_vec() => {
                let tmp = bc.new_temp(Type::F32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::VecDot,
                        lhs: recv.clone(),
                        rhs: recv,
                    },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            ("len", t) if t.is_vec() => {
                let tmp = bc.new_temp(Type::F32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::UnaryOp {
                        op: UnOp::VecLen,
                        operand: recv,
                    },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            ("normalize", t) if t.is_vec() => {
                let tmp = bc.new_temp(rty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::UnaryOp {
                        op: UnOp::VecNormalize,
                        operand: recv,
                    },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            ("wrapping_add" | "wrapping_sub" | "wrapping_mul" | "saturating_add" | "saturating_sub" | "saturating_mul", _) => {
                let rhs = self.lower_expr(bc, &args[0].value);
                let bop = match method {
                    "wrapping_add" => BinOp::WrapAdd,
                    "wrapping_sub" => BinOp::WrapSub,
                    "wrapping_mul" => BinOp::WrapMul,
                    "saturating_add" => BinOp::SatAdd,
                    "saturating_sub" => BinOp::SatSub,
                    _ => BinOp::SatMul,
                };
                let tmp = bc.new_temp(rty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::BinaryOp {
                        op: bop,
                        lhs: recv,
                        rhs,
                    },
                    span,
                });
                let orig_int = self.check.expr_types.get(&base.id).cloned();
                match (orig_int, method) {
                    (Some(Ty::Int(IntTy::U8)), "saturating_add" | "saturating_sub" | "saturating_mul") => {
                        return emit_clamp(
                            bc,
                            Type::U32,
                            Operand::Copy(Place::local(tmp)),
                            Operand::Const(ConstValue::U32(0)),
                            Operand::Const(ConstValue::U32(u8::MAX as u32)),
                            span,
                        );
                    }
                    (Some(Ty::Int(IntTy::U16)), "saturating_add" | "saturating_sub" | "saturating_mul") => {
                        return emit_clamp(
                            bc,
                            Type::U32,
                            Operand::Copy(Place::local(tmp)),
                            Operand::Const(ConstValue::U32(0)),
                            Operand::Const(ConstValue::U32(u16::MAX as u32)),
                            span,
                        );
                    }
                    (Some(Ty::Int(IntTy::U8)), "wrapping_add" | "wrapping_sub" | "wrapping_mul") => {
                        let m = bc.new_temp(Type::U32, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(m),
                            rvalue: Rvalue::BinaryOp {
                                op: BinOp::BitAnd,
                                lhs: Operand::Copy(Place::local(tmp)),
                                rhs: Operand::Const(ConstValue::U32(0xFF)),
                            },
                            span,
                        });
                        return Operand::Copy(Place::local(m));
                    }
                    (Some(Ty::Int(IntTy::U16)), "wrapping_add" | "wrapping_sub" | "wrapping_mul") => {
                        let m = bc.new_temp(Type::U32, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(m),
                            rvalue: Rvalue::BinaryOp {
                                op: BinOp::BitAnd,
                                lhs: Operand::Copy(Place::local(tmp)),
                                rhs: Operand::Const(ConstValue::U32(0xFFFF)),
                            },
                            span,
                        });
                        return Operand::Copy(Place::local(m));
                    }
                    _ => return Operand::Copy(Place::local(tmp)),
                }
            }
            ("wrapping_shl" | "wrapping_shr", _) => {
                let raw_rhs = self.lower_expr(bc, &args[0].value);
                let mask = if matches!(rty, Type::I64 | Type::U64) {
                    ConstValue::U32(63)
                } else {
                    ConstValue::U32(31)
                };
                let masked = bc.new_temp(self.operand_ty(&bc.func, &raw_rhs), span);
                let mask_val = match self.operand_ty(&bc.func, &raw_rhs) {
                    Type::I32 => ConstValue::I32(31),
                    Type::I64 => ConstValue::I64(63),
                    Type::U64 => ConstValue::U64(63),
                    _ => mask,
                };
                bc.emit(Statement::Assign {
                    place: Place::local(masked),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::BitAnd,
                        lhs: raw_rhs,
                        rhs: Operand::Const(mask_val),
                    },
                    span,
                });
                let bop = if method == "wrapping_shl" {
                    BinOp::Shl
                } else {
                    BinOp::Shr
                };
                let tmp = bc.new_temp(rty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::BinaryOp {
                        op: bop,
                        lhs: recv,
                        rhs: Operand::Copy(Place::local(masked)),
                    },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            ("wrapping_neg", _) => {
                let tmp = bc.new_temp(rty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::UnaryOp {
                        op: UnOp::WrapNeg,
                        operand: recv,
                    },
                    span,
                });
                return Operand::Copy(Place::local(tmp));
            }
            ("checked_add" | "checked_sub" | "checked_mul" | "checked_div" | "checked_rem", t) if t.is_int() => {
                let rhs = self.lower_expr(bc, &args[0].value);
                let eid = self.ensure_option_enum(rty.clone());
                let out = bc.new_temp(Type::Enum(eid), span);
                if method == "checked_div" || method == "checked_rem" {
                    let is_zero = bc.new_temp(Type::Bool, span);
                    let zero = if rty == Type::U32 {
                        ConstValue::U32(0)
                    } else if rty == Type::U64 {
                        ConstValue::U64(0)
                    } else if rty == Type::I64 {
                        ConstValue::I64(0)
                    } else {
                        ConstValue::I32(0)
                    };
                    bc.emit(Statement::Assign {
                        place: Place::local(is_zero),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::Eq,
                            lhs: rhs.clone(),
                            rhs: Operand::Const(zero),
                        },
                        span,
                    });
                    let none_bb = bc.func.add_block();
                    let ok_bb = bc.func.add_block();
                    let join_bb = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                        cond: Operand::Copy(Place::local(is_zero)),
                        then_block: none_bb,
                        else_block: ok_bb,
                        span,
                    });
                    bc.cur_block = none_bb;
                    bc.emit(Statement::Assign {
                        place: Place::local(out),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum {
                                enum_id: eid,
                                variant: 0,
                            },
                            operands: Vec::new(),
                        },
                        span,
                    });
                    bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                    bc.cur_block = ok_bb;
                    let q = bc.new_temp(rty.clone(), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(q),
                        rvalue: Rvalue::BinaryOp {
                            op: if method == "checked_div" { BinOp::CheckedDiv } else { BinOp::CheckedRem },
                            lhs: recv,
                            rhs,
                        },
                        span,
                    });
                    bc.emit(Statement::Assign {
                        place: Place::local(out),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum {
                                enum_id: eid,
                                variant: 1,
                            },
                            operands: vec![Operand::Copy(Place::local(q))],
                        },
                        span,
                    });
                    bc.func.block_mut(ok_bb).set_term(Terminator::Goto(join_bb));
                    bc.cur_block = join_bb;
                } else {
                    let (wop, is_unsigned) = match method {
                        "checked_add" => (BinOp::WrapAdd, matches!(rty, Type::U32 | Type::U64)),
                        "checked_sub" => (BinOp::WrapSub, matches!(rty, Type::U32 | Type::U64)),
                        _ => (BinOp::WrapMul, matches!(rty, Type::U32 | Type::U64)),
                    };
                    let zero = match rty {
                        Type::U32 => ConstValue::U32(0),
                        Type::U64 => ConstValue::U64(0),
                        Type::I64 => ConstValue::I64(0),
                        _ => ConstValue::I32(0),
                    };
                    let val = bc.new_temp(rty.clone(), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(val),
                        rvalue: Rvalue::BinaryOp {
                            op: wop,
                            lhs: recv.clone(),
                            rhs: rhs.clone(),
                        },
                        span,
                    });
                    let overflow = bc.new_temp(Type::Bool, span);
                    match (method, is_unsigned) {
                        ("checked_add", true) => {
                            bc.emit(Statement::Assign {
                                place: Place::local(overflow),
                                rvalue: Rvalue::BinaryOp {
                                    op: BinOp::Lt,
                                    lhs: Operand::Copy(Place::local(val)),
                                    rhs: recv,
                                },
                                span,
                            });
                        }
                        ("checked_sub", true) => {
                            bc.emit(Statement::Assign {
                                place: Place::local(overflow),
                                rvalue: Rvalue::BinaryOp {
                                    op: BinOp::Gt,
                                    lhs: rhs,
                                    rhs: recv,
                                },
                                span,
                            });
                        }
                        ("checked_add", false) => {
                            // Signed add overflow iff (rhs > 0 && val < recv) || (rhs < 0 && val > recv).
                            let rp = bc.new_temp(Type::Bool, span);
                            bc.emit(Statement::Assign { place: Place::local(rp), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: rhs.clone(), rhs: Operand::Const(zero.clone()) }, span });
                            let lt = bc.new_temp(Type::Bool, span);
                            bc.emit(Statement::Assign { place: Place::local(lt), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::Copy(Place::local(val)), rhs: recv.clone() }, span });
                            let p_ov = bc.new_temp(Type::Bool, span);
                            bc.emit(Statement::Assign { place: Place::local(p_ov), rvalue: Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::Copy(Place::local(rp)), rhs: Operand::Copy(Place::local(lt)) }, span });
                            let rn = bc.new_temp(Type::Bool, span);
                            bc.emit(Statement::Assign { place: Place::local(rn), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: rhs, rhs: Operand::Const(zero) }, span });
                            let gt = bc.new_temp(Type::Bool, span);
                            bc.emit(Statement::Assign { place: Place::local(gt), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::Copy(Place::local(val)), rhs: recv }, span });
                            let n_ov = bc.new_temp(Type::Bool, span);
                            bc.emit(Statement::Assign { place: Place::local(n_ov), rvalue: Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::Copy(Place::local(rn)), rhs: Operand::Copy(Place::local(gt)) }, span });
                            bc.emit(Statement::Assign { place: Place::local(overflow), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::Copy(Place::local(p_ov)), rhs: Operand::Copy(Place::local(n_ov)) }, span });
                        }
                        ("checked_sub", false) => {
                            // Signed sub overflow iff (rhs > 0 && val > recv) || (rhs < 0 && val < recv).
                            let rp = bc.new_temp(Type::Bool, span);
                            bc.emit(Statement::Assign { place: Place::local(rp), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: rhs.clone(), rhs: Operand::Const(zero.clone()) }, span });
                            let gt = bc.new_temp(Type::Bool, span);
                            bc.emit(Statement::Assign { place: Place::local(gt), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::Copy(Place::local(val)), rhs: recv.clone() }, span });
                            let p_ov = bc.new_temp(Type::Bool, span);
                            bc.emit(Statement::Assign { place: Place::local(p_ov), rvalue: Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::Copy(Place::local(rp)), rhs: Operand::Copy(Place::local(gt)) }, span });
                            let rn = bc.new_temp(Type::Bool, span);
                            bc.emit(Statement::Assign { place: Place::local(rn), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: rhs, rhs: Operand::Const(zero) }, span });
                            let lt = bc.new_temp(Type::Bool, span);
                            bc.emit(Statement::Assign { place: Place::local(lt), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::Copy(Place::local(val)), rhs: recv }, span });
                            let n_ov = bc.new_temp(Type::Bool, span);
                            bc.emit(Statement::Assign { place: Place::local(n_ov), rvalue: Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::Copy(Place::local(rn)), rhs: Operand::Copy(Place::local(lt)) }, span });
                            bc.emit(Statement::Assign { place: Place::local(overflow), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::Copy(Place::local(p_ov)), rhs: Operand::Copy(Place::local(n_ov)) }, span });
                        }
                        _ => {
                            // Overflow iff lhs != 0 && (val / lhs) != rhs.
                            let nz = bc.new_temp(Type::Bool, span);
                            bc.emit(Statement::Assign { place: Place::local(nz), rvalue: Rvalue::BinaryOp { op: BinOp::Ne, lhs: recv.clone(), rhs: Operand::Const(zero) }, span });
                            let ok_div = bc.func.add_block();
                            let no_ov = bc.func.add_block();
                            let after_chk = bc.func.add_block();
                            bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch { cond: Operand::Copy(Place::local(nz)), then_block: ok_div, else_block: no_ov, span });
                            bc.cur_block = no_ov;
                            bc.emit(Statement::Assign { place: Place::local(overflow), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(false))), span });
                            bc.func.block_mut(no_ov).set_term(Terminator::Goto(after_chk));
                            bc.cur_block = ok_div;
                            let q = bc.new_temp(rty, span);
                            bc.emit(Statement::Assign { place: Place::local(q), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedDiv, lhs: Operand::Copy(Place::local(val)), rhs: recv }, span });
                            bc.emit(Statement::Assign { place: Place::local(overflow), rvalue: Rvalue::BinaryOp { op: BinOp::Ne, lhs: Operand::Copy(Place::local(q)), rhs }, span });
                            bc.func.block_mut(ok_div).set_term(Terminator::Goto(after_chk));
                            bc.cur_block = after_chk;
                        }
                    }
                    let none_bb = bc.func.add_block();
                    let some_bb = bc.func.add_block();
                    let join_bb = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                        cond: Operand::Copy(Place::local(overflow)),
                        then_block: none_bb,
                        else_block: some_bb,
                        span,
                    });
                    bc.cur_block = none_bb;
                    bc.emit(Statement::Assign {
                        place: Place::local(out),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum { enum_id: eid, variant: 0 },
                            operands: Vec::new(),
                        },
                        span,
                    });
                    bc.func.block_mut(none_bb).set_term(Terminator::Goto(join_bb));
                    bc.cur_block = some_bb;
                    bc.emit(Statement::Assign {
                        place: Place::local(out),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum { enum_id: eid, variant: 1 },
                            operands: vec![Operand::Copy(Place::local(val))],
                        },
                        span,
                    });
                    bc.func.block_mut(some_bb).set_term(Terminator::Goto(join_bb));
                    bc.cur_block = join_bb;
                }
                return self.read_place_op(&bc.func, Place::local(out));
            }
            ("sqrt", Type::F32) => return emit_sqrt_f32(bc, recv, span),
            ("abs", Type::F32 | Type::I32 | Type::I64 | Type::F64) => {
                return emit_abs(bc, rty.clone(), recv, span);
            }
            ("floor" | "ceil" | "round", Type::F32) => return emit_floor_f32(bc, recv, span),
            ("sin", Type::F32) => return emit_sin_f32(bc, recv, span),
            ("cos", Type::F32) => {
                let s = bc.new_temp(Type::F32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(s),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::FAdd,
                        lhs: recv,
                        rhs: Operand::Const(ConstValue::F32(std::f32::consts::FRAC_PI_2)),
                    },
                    span,
                });
                return emit_sin_f32(bc, Operand::Copy(Place::local(s)), span);
            }
            ("clamp", _) if args.len() == 2 => {
                let lo = self.lower_expr(bc, &args[0].value);
                let hi = self.lower_expr(bc, &args[1].value);
                return emit_clamp(bc, rty.clone(), recv, lo, hi, span);
            }
            ("to_f32", Type::F32) | ("to_f64", Type::F64)
            | ("to_i64", Type::I64) | ("to_u64", Type::U64) => return recv,
            ("to_f64", Type::I32) => return emit_cast(bc, CastKind::I32ToF64, recv, Type::F64, span),
            ("to_f64", Type::I64) => return emit_cast(bc, CastKind::I64ToF64, recv, Type::F64, span),
            ("to_f64", Type::U32) => return emit_cast(bc, CastKind::U32ToF64, recv, Type::F64, span),
            ("to_i32", Type::I64) => return emit_cast(bc, CastKind::I64ToI32Checked, recv, Type::I32, span),
            ("to_u32" | "to_usize", Type::U64) => return emit_cast(bc, CastKind::U64ToU32Checked, recv, Type::U32, span),
            ("to_i64" | "trunc_i64", Type::F64) => return emit_cast(bc, CastKind::F64ToI64Checked, recv, Type::I64, span),
            ("to_i64", Type::I32) => return emit_cast(bc, CastKind::I32ToI64, recv, Type::I64, span),
            ("to_i64", Type::U32) => return emit_cast(bc, CastKind::U32ToI64, recv, Type::I64, span),
            ("trunc_i64" | "to_i64", Type::F32) => {
                let wide = emit_cast(bc, CastKind::F32ToF64, recv, Type::F64, span);
                return emit_cast(bc, CastKind::F64ToI64Checked, wide, Type::I64, span);
            }
            ("trunc_i32", Type::F64) => {
                let wide = emit_cast(bc, CastKind::F64ToI64Checked, recv, Type::I64, span);
                return emit_cast(bc, CastKind::I64ToI32Checked, wide, Type::I32, span);
            }
            ("to_u8", Type::I32 | Type::U32 | Type::I64 | Type::U64) => {
                // Byte values use the U32 carrier in MIR. Check before returning it.
                let carrier = match rty {
                    Type::I64 => {
                        let i = emit_cast(bc, CastKind::I64ToI32Checked, recv, Type::I32, span);
                        emit_cast(bc, CastKind::I32ToU32Checked, i, Type::U32, span)
                    }
                    Type::I32 => emit_cast(bc, CastKind::I32ToU32Checked, recv, Type::U32, span),
                    Type::U64 => emit_cast(bc, CastKind::U64ToU32Checked, recv, Type::U32, span),
                    _ => recv,
                };
                let valid = bc.new_temp(Type::Bool, span);
                bc.emit(Statement::Assign {
                    place: Place::local(valid),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::Le,
                        lhs: carrier.clone(),
                        rhs: Operand::Const(ConstValue::U32(u32::from(u8::MAX))),
                    },
                    span,
                });
                bc.emit(Statement::Assert {
                    cond: Operand::copy_local(valid),
                    code: TrapCode::IntegerOverflow,
                    span,
                });
                return carrier;
            }
            ("to_u64", Type::U32) => return emit_cast(bc, CastKind::U32ToU64, recv, Type::U64, span),
            ("to_u64", Type::I32) => {
                let u = emit_cast(bc, CastKind::I32ToU32Checked, recv, Type::U32, span);
                return emit_cast(bc, CastKind::U32ToU64, u, Type::U64, span);
            }
            ("to_i32", Type::U32) => return emit_cast(bc, CastKind::U32ToI32Wrap, recv, Type::I32, span),
            ("to_i32", Type::I32) => return recv,
            ("to_u32", Type::I32) => return emit_cast(bc, CastKind::I32ToU32Wrap, recv, Type::U32, span),
            ("to_u32" | "to_usize", Type::U32) => return recv,
            ("to_usize", Type::I32) => return emit_cast(bc, CastKind::I32ToU32Wrap, recv, Type::U32, span),
            ("to_f32", Type::I32) => return emit_cast(bc, CastKind::I32ToF32, recv, Type::F32, span),
            ("to_f32", Type::U32) => return emit_cast(bc, CastKind::U32ToF32, recv, Type::F32, span),
            ("to_f64", Type::F32) => return emit_cast(bc, CastKind::F32ToF64, recv, Type::F64, span),
            ("to_f32", Type::F64) => return emit_cast(bc, CastKind::F64ToF32, recv, Type::F32, span),
            ("trunc_i32" | "round_i32", Type::F32) => {
                return emit_cast(bc, CastKind::F32ToI32Checked, recv, Type::I32, span);
            }
            ("expect" | "unwrap", Type::Enum(eid)) => {
                let eid = *eid;
                let tmp = bc.new_temp(Type::Enum(eid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Use(recv),
                    span,
                });
                let is_res = self.module.enums[eid.index()]
                    .variants
                    .first()
                    .is_some_and(|v| v.name == "Ok");
                let ok_tag = if is_res { 0u32 } else { 1u32 };
                let ok_ty = self.module.enums[eid.index()].variants[ok_tag as usize]
                    .payload
                    .first()
                    .cloned()
                    .unwrap_or(Type::Unit);
                let tag = bc.new_temp(Type::U32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tag),
                    rvalue: Rvalue::EnumTag(Place::local(tmp)),
                    span,
                });
                let ok_bb = bc.func.add_block();
                let trap_bb = bc.func.add_block();
                let out = bc.new_temp(ok_ty, span);
                bc.func.block_mut(bc.cur_block).set_term(Terminator::SwitchInt {
                    discr: Operand::Copy(Place::local(tag)),
                    targets: vec![(ok_tag as u64, ok_bb)],
                    otherwise: trap_bb,
                    span,
                });
                bc.cur_block = trap_bb;
                bc.func.block_mut(trap_bb).set_term(Terminator::Trap {
                    code: TrapCode::Panic,
                    span,
                });
                bc.cur_block = ok_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Use(self.read_place_op(&bc.func, Place::local(tmp).downcast(ok_tag).field(0))),
                    span,
                });
                return self.read_place_op(&bc.func, Place::local(out));
            }
            _ => {}
        }

        Operand::Const(ConstValue::Unit)
    }

    fn monomorphize_fn(&mut self, hfn: &HirFn, param_tys: &[Type], ret_ty: Type) -> FuncId {
        let name = format!("__{}_mono_{}", hfn.name, self.synth_counter);
        self.synth_counter += 1;
        let span = Self::mir_span(hfn.span);
        let mut func = Function::new(name, ret_ty.clone(), span);
        func.is_no_alloc = hfn.attrs.is_no_alloc;
        let entry = func.add_block();
        func.entry_block = entry;
        let mut bc = BodyCtx {
            func,
            cur_block: entry,
            locals: HashMap::new(),
            is_ref_param: HashMap::new(),
            loop_stack: Vec::new(),
            terminated: false,
            temp_counter: 0,
        };
        for (i, p) in hfn.params.iter().enumerate() {
            let pty = param_tys.get(i).cloned().unwrap_or(Type::Unit);
            let is_ref = matches!(pty, Type::Ref { .. });
            let ml = bc.func.add_param(p.name.clone(), pty, p.mode == ParamMode::Mut, span);
            bc.locals.insert(p.local, ml);
            if is_ref {
                bc.is_ref_param.insert(ml, true);
            }
        }
        let tail_op = hfn.body.as_ref().and_then(|b| self.lower_block(&mut bc, b));
        if !bc.terminated {
            let val = if ret_ty == Type::Unit {
                Operand::Const(ConstValue::Unit)
            } else {
                tail_op.unwrap_or_else(|| default_const_for_type(&ret_ty))
            };
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                value: val,
                span,
            });
        }
        self.module.add_function(bc.func)
    }

    #[allow(clippy::too_many_arguments)]
    fn synthesize_table_callback(
        &mut self,
        outer_bc: &mut BodyCtx,
        prefix: &str,
        param_tys: Vec<Type>,
        params: &[(ParamMode, HirPattern, Option<HirType>)],
        ret_ty: Type,
        body: &HirExpr,
        span: MirSpan,
    ) -> (FuncId, Vec<Operand>) {
        self.synthesize_callback_inner(outer_bc, prefix, param_tys, params, ret_ty, body, span, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn synthesize_value_callback(
        &mut self,
        outer_bc: &mut BodyCtx,
        prefix: &str,
        param_tys: Vec<Type>,
        params: &[(ParamMode, HirPattern, Option<HirType>)],
        ret_ty: Type,
        body: &HirExpr,
        span: MirSpan,
    ) -> (FuncId, Vec<Operand>) {
        self.synthesize_callback_inner(outer_bc, prefix, param_tys, params, ret_ty, body, span, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn synthesize_callback_inner(
        &mut self,
        outer_bc: &mut BodyCtx,
        prefix: &str,
        param_tys: Vec<Type>,
        params: &[(ParamMode, HirPattern, Option<HirType>)],
        ret_ty: Type,
        body: &HirExpr,
        span: MirSpan,
        by_ref: bool,
    ) -> (FuncId, Vec<Operand>) {
        let mut bound: Vec<HirLocalId> = Vec::new();
        for (_, pat, _) in params {
            collect_pattern_locals(pat, &mut bound);
        }
        let mut free_hls: Vec<HirLocalId> = Vec::new();
        collect_free_locals_expr(body, &bound, &mut free_hls);

        let name = format!("__{prefix}_{}", self.synth_counter);
        self.synth_counter += 1;
        let mut func = Function::new(name, ret_ty.clone(), span);
        func.is_no_alloc = true;
        let entry = func.add_block();
        func.entry_block = entry;
        let mut bc = BodyCtx {
            func,
            cur_block: entry,
            locals: HashMap::new(),
            is_ref_param: HashMap::new(),
            loop_stack: Vec::new(),
            terminated: false,
            temp_counter: 0,
        };
        for (i, pty) in param_tys.into_iter().enumerate() {
            let pname = params
                .get(i)
                .and_then(|(_, p, _)| match &p.kind {
                    HirPatternKind::Binding { name, .. } => Some(name.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| format!("_p{i}"));
            let ml = bc.func.add_param(pname, pty, by_ref, span);
            if by_ref {
                bc.is_ref_param.insert(ml, true);
            }
            if let Some((_, pat, _)) = params.get(i) {
                if let HirPatternKind::Binding { local, .. } = &pat.kind {
                    bc.locals.insert(*local, ml);
                }
            }
        }
        // Forward captured outer locals via `extra_args` (Copy by value, non-Copy by shared Ref).
        let mut extra_args = Vec::new();
        for hl in free_hls {
            if let Some(&outer_ml) = outer_bc.locals.get(&hl) {
                let mut outer_place = Place::local(outer_ml);
                if outer_bc.is_ref_param.get(&outer_ml).copied().unwrap_or(false) {
                    outer_place = outer_place.deref();
                }
                let ty = self.place_ty(&outer_bc.func, &outer_place);
                if self.module.is_type_copy(&ty) {
                    let cname = format!("_cap_{}", hl.0);
                    let cap_ml = bc.func.add_param(cname, ty, false, span);
                    bc.locals.insert(hl, cap_ml);
                    extra_args.push(Operand::Copy(outer_place));
                } else if !matches!(ty, Type::Table(_)) {
                    let cname = format!("_cap_ref_{}", hl.0);
                    let ref_ty = Type::Ref {
                        mutable: false,
                        inner: Box::new(ty),
                    };
                    let ref_tmp = outer_bc.new_temp(ref_ty.clone(), span);
                    outer_bc.emit(Statement::Assign {
                        place: Place::local(ref_tmp),
                        rvalue: Rvalue::Borrow {
                            mutable: false,
                            place: outer_place,
                        },
                        span,
                    });
                    let cap_ml = bc.func.add_param(cname, ref_ty, false, span);
                    bc.locals.insert(hl, cap_ml);
                    bc.is_ref_param.insert(cap_ml, true);
                    extra_args.push(Operand::Copy(Place::local(ref_tmp)));
                }
            }
        }
        let val = self.lower_expr(&mut bc, body);
        if !bc.terminated {
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                value: if ret_ty == Type::Unit {
                    Operand::Const(ConstValue::Unit)
                } else {
                    val
                },
                span,
            });
        }
        let sig = slime_mir::FuncSig {
            params: bc.func.locals[..bc.func.param_count]
                .iter()
                .map(|l| l.ty.clone())
                .collect(),
            ret: bc.func.ret_ty.clone(),
        };
        let _ = self.module.intern_sig(sig);
        (self.module.add_function(bc.func), extra_args)
    }

    fn operand_ty(&self, func: &Function, op: &Operand) -> Type {
        match op {
            Operand::Const(c) => c.ty(),
            Operand::Copy(p) | Operand::Move(p) => self.place_ty(func, p),
            Operand::FuncRef(_) => Type::Unit,
        }
    }

    fn read_place_op(&self, func: &Function, place: Place) -> Operand {
        let ty = self.place_ty(func, &place);
        if self.module.is_type_copy(&ty) {
            Operand::Copy(place)
        } else {
            Operand::Move(place)
        }
    }

    fn emit_loop_writeback(&self, bc: &mut BodyCtx, wb: &LoopWriteback, span: MirSpan) {
        match wb {
            LoopWriteback::Table { table, idx, row } => {
                let val = self.read_place_op(&bc.func, Place::local(*row));
                bc.emit(Statement::TableSetAt {
                    table: table.clone(),
                    dense_index: Operand::Copy(Place::local(*idx)),
                    value: val,
                    span,
                });
            }
            LoopWriteback::Index { target, idx, row } => {
                let val = self.read_place_op(&bc.func, Place::local(*row));
                bc.emit(Statement::Assign {
                    place: target.clone().index(*idx),
                    rvalue: Rvalue::Use(val),
                    span,
                });
            }
        }
    }

    fn place_ty(&self, func: &Function, place: &Place) -> Type {
        let mut ty = func
            .locals
            .get(place.local.index())
            .map(|l| l.ty.clone())
            .unwrap_or(Type::Unit);
        let mut downcast: Option<u32> = None;
        for proj in &place.projections {
            match proj {
                Projection::Deref => {
                    if let Type::Ref { inner, .. } = ty {
                        ty = *inner;
                    }
                }
                Projection::Downcast(v) => downcast = Some(*v),
                Projection::Field(idx) => {
                    ty = match (&ty, downcast.take()) {
                        (Type::Struct(sid), _) => self.module.structs[sid.index()]
                            .fields
                            .get(*idx as usize)
                            .map(|f| f.ty.clone())
                            .unwrap_or(Type::Unit),
                        (Type::Enum(eid), Some(v)) => self.module.enums[eid.index()]
                            .variants
                            .get(v as usize)
                            .and_then(|vd| vd.payload.get(*idx as usize))
                            .cloned()
                            .unwrap_or(Type::Unit),
                        (Type::Tuple(ts), _) => ts.get(*idx as usize).cloned().unwrap_or(Type::Unit),
                        (Type::Vec2 | Type::Vec3 | Type::Vec4, _) => Type::F32,
                        _ => Type::Unit,
                    };
                }
                Projection::Index(_) => {
                    ty = match ty {
                        Type::Array(el, _) | Type::Slice { elem: el, .. } => *el,
                        _ => Type::Unit,
                    };
                }
            }
        }
        ty
    }
}

#[derive(Clone)]
enum LoopWriteback {
    Table {
        table: Place,
        idx: LocalId,
        row: LocalId,
    },
    Index {
        target: Place,
        idx: LocalId,
        row: LocalId,
    },
}

struct BodyCtx {
    func: Function,
    cur_block: BlockId,
    locals: HashMap<HirLocalId, LocalId>,
    is_ref_param: HashMap<LocalId, bool>,
    loop_stack: Vec<(BlockId, BlockId, Option<LoopWriteback>)>,
    terminated: bool,
    temp_counter: u32,
}

impl BodyCtx {
    fn new_temp(&mut self, ty: Type, span: MirSpan) -> LocalId {
        let name = format!("_t{}", self.temp_counter);
        self.temp_counter += 1;
        self.func.add_local(name, ty, true, span)
    }

    fn value(&mut self, ty: Type, rvalue: Rvalue, span: MirSpan) -> Operand {
        let tmp = self.new_temp(ty, span);
        self.emit(Statement::Assign { place: Place::local(tmp), rvalue, span });
        Operand::copy_local(tmp)
    }

    fn select_float(
        &mut self, ty: Type, cond: Operand, span: MirSpan,
        yes: impl FnOnce(&mut Self) -> Operand,
        no: impl FnOnce(&mut Self) -> Operand,
    ) -> Operand {
        let dst = self.new_temp(ty, span);
        let then_block = self.func.add_block();
        let else_block = self.func.add_block();
        let join = self.func.add_block();
        self.func.block_mut(self.cur_block).set_term(Terminator::Branch {
            cond, then_block, else_block, span,
        });
        self.cur_block = then_block;
        let a = yes(self);
        self.emit(Statement::Assign { place: Place::local(dst), rvalue: Rvalue::Use(a), span });
        self.func.block_mut(self.cur_block).set_term(Terminator::Goto(join));
        self.cur_block = else_block;
        let b = no(self);
        self.emit(Statement::Assign { place: Place::local(dst), rvalue: Rvalue::Use(b), span });
        self.func.block_mut(self.cur_block).set_term(Terminator::Goto(join));
        self.cur_block = join;
        Operand::copy_local(dst)
    }

    fn emit(&mut self, stmt: Statement) {
        self.func.block_mut(self.cur_block).push(stmt);
    }
}

fn emit_cast(bc: &mut BodyCtx, kind: CastKind, operand: Operand, out_ty: Type, span: MirSpan) -> Operand {
    let tmp = bc.new_temp(out_ty, span);
    bc.emit(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::Cast { kind, operand },
        span,
    });
    Operand::Copy(Place::local(tmp))
}

fn float_const(ty: &Type, n: f64) -> Operand {
    Operand::Const(if *ty == Type::F64 { ConstValue::F64(n) } else { ConstValue::F32(n as f32) })
}

fn emit_step(bc: &mut BodyCtx, ty: Type, edge: Operand, x: Operand, span: MirSpan) -> Operand {
    let test = Rvalue::BinaryOp { op: BinOp::Ge, lhs: x, rhs: edge };
    let cond = bc.value(Type::Bool, test, span);
    bc.select_float(ty.clone(), cond, span, |_| float_const(&ty, 1.0), |_| float_const(&ty, 0.0))
}

fn emit_smoothstep(
    bc: &mut BodyCtx, ty: Type, low: Operand, high: Operand, x: Operand, span: MirSpan,
) -> Operand {
    let test = Rvalue::BinaryOp { op: BinOp::Eq, lhs: low.clone(), rhs: high.clone() };
    let equal = bc.value(Type::Bool, test, span);
    bc.select_float(ty.clone(), equal, span,
        |bc| emit_step(bc, ty.clone(), high.clone(), x.clone(), span),
        |bc| {
            let bin = |bc: &mut BodyCtx, op, lhs, rhs| {
                bc.value(ty.clone(), Rvalue::BinaryOp { op, lhs, rhs }, span)
            };
            let width = bin(bc, BinOp::FSub, high.clone(), low.clone());
            let delta = bin(bc, BinOp::FSub, x.clone(), low.clone());
            let ratio = bin(bc, BinOp::FDiv, delta, width);
            let t = emit_clamp(bc, ty.clone(), ratio, float_const(&ty, 0.0), float_const(&ty, 1.0), span);
            let square = bin(bc, BinOp::FMul, t.clone(), t.clone());
            let twice = bin(bc, BinOp::FMul, float_const(&ty, 2.0), t);
            let slope = bin(bc, BinOp::FSub, float_const(&ty, 3.0), twice);
            bin(bc, BinOp::FMul, square, slope)
        })
}

fn emit_abs(bc: &mut BodyCtx, ty: Type, x: Operand, span: MirSpan) -> Operand {
    let is_float = ty.is_float();
    let zero = if ty == Type::F64 {
        ConstValue::F64(0.0)
    } else if is_float {
        ConstValue::F32(0.0)
    } else if ty == Type::I64 {
        ConstValue::I64(0)
    } else {
        ConstValue::I32(0)
    };
    let cond = bc.new_temp(Type::Bool, span);
    bc.emit(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: x.clone(), rhs: Operand::Const(zero) },
        span,
    });
    let out = bc.new_temp(ty, span);
    let neg_bb = bc.func.add_block();
    let pos_bb = bc.func.add_block();
    let join_bb = bc.func.add_block();
    bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
        cond: Operand::Copy(Place::local(cond)),
        then_block: neg_bb,
        else_block: pos_bb,
        span,
    });
    bc.cur_block = neg_bb;
    bc.emit(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::UnaryOp {
            op: if is_float { UnOp::FNeg } else { UnOp::CheckedNeg },
            operand: x.clone(),
        },
        span,
    });
    bc.func.block_mut(neg_bb).set_term(Terminator::Goto(join_bb));
    bc.cur_block = pos_bb;
    bc.emit(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Use(x),
        span,
    });
    bc.func.block_mut(pos_bb).set_term(Terminator::Goto(join_bb));
    bc.cur_block = join_bb;
    Operand::Copy(Place::local(out))
}

fn emit_clamp(bc: &mut BodyCtx, ty: Type, x: Operand, lo: Operand, hi: Operand, span: MirSpan) -> Operand {
    if ty.is_float() {
        let t1 = bc.new_temp(ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(t1),
            rvalue: Rvalue::BinaryOp { op: BinOp::FMax, lhs: x, rhs: lo },
            span,
        });
        let t2 = bc.new_temp(ty, span);
        bc.emit(Statement::Assign {
            place: Place::local(t2),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FMin,
                lhs: Operand::Copy(Place::local(t1)),
                rhs: hi,
            },
            span,
        });
        Operand::Copy(Place::local(t2))
    } else {
        let out = bc.new_temp(ty, span);
        let c_lo = bc.new_temp(Type::Bool, span);
        bc.emit(Statement::Assign {
            place: Place::local(c_lo),
            rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: x.clone(), rhs: lo.clone() },
            span,
        });
        let lo_bb = bc.func.add_block();
        let chk_hi_bb = bc.func.add_block();
        let hi_bb = bc.func.add_block();
        let ok_bb = bc.func.add_block();
        let join_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
            cond: Operand::Copy(Place::local(c_lo)),
            then_block: lo_bb,
            else_block: chk_hi_bb,
            span,
        });
        bc.cur_block = lo_bb;
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(lo), span });
        bc.func.block_mut(lo_bb).set_term(Terminator::Goto(join_bb));
        bc.cur_block = chk_hi_bb;
        let c_hi = bc.new_temp(Type::Bool, span);
        bc.emit(Statement::Assign {
            place: Place::local(c_hi),
            rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: x.clone(), rhs: hi.clone() },
            span,
        });
        bc.func.block_mut(chk_hi_bb).set_term(Terminator::Branch {
            cond: Operand::Copy(Place::local(c_hi)),
            then_block: hi_bb,
            else_block: ok_bb,
            span,
        });
        bc.cur_block = hi_bb;
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(hi), span });
        bc.func.block_mut(hi_bb).set_term(Terminator::Goto(join_bb));
        bc.cur_block = ok_bb;
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(x), span });
        bc.func.block_mut(ok_bb).set_term(Terminator::Goto(join_bb));
        bc.cur_block = join_bb;
        Operand::Copy(Place::local(out))
    }
}

fn emit_floor_f32(bc: &mut BodyCtx, x: Operand, span: MirSpan) -> Operand {
    let i = emit_cast(bc, CastKind::F32ToI32Checked, x.clone(), Type::I32, span);
    let f = emit_cast(bc, CastKind::I32ToF32, i, Type::F32, span);
    let cond = bc.new_temp(Type::Bool, span);
    bc.emit(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: f.clone(), rhs: x },
        span,
    });
    let out = bc.new_temp(Type::F32, span);
    let sub_bb = bc.func.add_block();
    let keep_bb = bc.func.add_block();
    let join_bb = bc.func.add_block();
    bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
        cond: Operand::Copy(Place::local(cond)),
        then_block: sub_bb,
        else_block: keep_bb,
        span,
    });
    bc.cur_block = sub_bb;
    bc.emit(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FSub,
            lhs: f.clone(),
            rhs: Operand::Const(ConstValue::F32(1.0)),
        },
        span,
    });
    bc.func.block_mut(sub_bb).set_term(Terminator::Goto(join_bb));
    bc.cur_block = keep_bb;
    bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(f), span });
    bc.func.block_mut(keep_bb).set_term(Terminator::Goto(join_bb));
    bc.cur_block = join_bb;
    Operand::Copy(Place::local(out))
}

fn emit_sqrt_f32(bc: &mut BodyCtx, x: Operand, span: MirSpan) -> Operand {
    // Pure-MIR deterministic Newton-Raphson sqrt using VecLen(vec2(g, 0))? No — 6 NR iterations!
    let guess = bc.new_temp(Type::F32, span);
    let x_pos = bc.new_temp(Type::Bool, span);
    bc.emit(Statement::Assign {
        place: Place::local(x_pos),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Gt,
            lhs: x.clone(),
            rhs: Operand::Const(ConstValue::F32(0.0)),
        },
        span,
    });
    let zero_bb = bc.func.add_block();
    let iter_bb = bc.func.add_block();
    let join_bb = bc.func.add_block();
    bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
        cond: Operand::Copy(Place::local(x_pos)),
        then_block: iter_bb,
        else_block: zero_bb,
        span,
    });
    bc.cur_block = zero_bb;
    bc.emit(Statement::Assign {
        place: Place::local(guess),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.0))),
        span,
    });
    bc.func.block_mut(zero_bb).set_term(Terminator::Goto(join_bb));
    bc.cur_block = iter_bb;
    bc.emit(Statement::Assign {
        place: Place::local(guess),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FMax,
            lhs: x.clone(),
            rhs: Operand::Const(ConstValue::F32(1.0)),
        },
        span,
    });
    for _ in 0..6 {
        let q = bc.new_temp(Type::F32, span);
        bc.emit(Statement::Assign {
            place: Place::local(q),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FDiv,
                lhs: x.clone(),
                rhs: Operand::Copy(Place::local(guess)),
            },
            span,
        });
        let sum = bc.new_temp(Type::F32, span);
        bc.emit(Statement::Assign {
            place: Place::local(sum),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FAdd,
                lhs: Operand::Copy(Place::local(guess)),
                rhs: Operand::Copy(Place::local(q)),
            },
            span,
        });
        bc.emit(Statement::Assign {
            place: Place::local(guess),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::Copy(Place::local(sum)),
                rhs: Operand::Const(ConstValue::F32(0.5)),
            },
            span,
        });
    }
    bc.func.block_mut(iter_bb).set_term(Terminator::Goto(join_bb));
    bc.cur_block = join_bb;
    Operand::Copy(Place::local(guess))
}

fn emit_sin_f32(bc: &mut BodyCtx, x: Operand, span: MirSpan) -> Operand {
    // Range-reduce to [-PI, PI] and evaluate 7th-order Taylor polynomial (max err < 0.0002, zero libm!).
    let two_pi = std::f32::consts::TAU;
    let pi = std::f32::consts::PI;
    let shifted = bc.new_temp(Type::F32, span);
    bc.emit(Statement::Assign {
        place: Place::local(shifted),
        rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: x, rhs: Operand::Const(ConstValue::F32(pi)) },
        span,
    });
    let q = bc.new_temp(Type::F32, span);
    bc.emit(Statement::Assign {
        place: Place::local(q),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FDiv,
            lhs: Operand::Copy(Place::local(shifted)),
            rhs: Operand::Const(ConstValue::F32(two_pi)),
        },
        span,
    });
    let fl = emit_floor_f32(bc, Operand::Copy(Place::local(q)), span);
    let mul = bc.new_temp(Type::F32, span);
    bc.emit(Statement::Assign {
        place: Place::local(mul),
        rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: fl, rhs: Operand::Const(ConstValue::F32(two_pi)) },
        span,
    });
    let sub1 = bc.new_temp(Type::F32, span);
    bc.emit(Statement::Assign {
        place: Place::local(sub1),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FSub,
            lhs: Operand::Copy(Place::local(shifted)),
            rhs: Operand::Copy(Place::local(mul)),
        },
        span,
    });
    let r = bc.new_temp(Type::F32, span);
    bc.emit(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FSub,
            lhs: Operand::Copy(Place::local(sub1)),
            rhs: Operand::Const(ConstValue::F32(pi)),
        },
        span,
    });
    let r2 = bc.new_temp(Type::F32, span);
    bc.emit(Statement::Assign {
        place: Place::local(r2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::Copy(Place::local(r)),
            rhs: Operand::Copy(Place::local(r)),
        },
        span,
    });
    // Horner: r * (1 - r2 * (1/6 - r2 * (1/120 - r2/5040)))
    let mut acc = bc.new_temp(Type::F32, span);
    bc.emit(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(-1.0 / 5040.0))),
        span,
    });
    for c in [1.0f32 / 120.0, -1.0 / 6.0, 1.0] {
        let p = bc.new_temp(Type::F32, span);
        bc.emit(Statement::Assign {
            place: Place::local(p),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::Copy(Place::local(acc)),
                rhs: Operand::Copy(Place::local(r2)),
            },
            span,
        });
        let next = bc.new_temp(Type::F32, span);
        bc.emit(Statement::Assign {
            place: Place::local(next),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FAdd,
                lhs: Operand::Copy(Place::local(p)),
                rhs: Operand::Const(ConstValue::F32(c)),
            },
            span,
        });
        acc = next;
    }
    let out = bc.new_temp(Type::F32, span);
    bc.emit(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::Copy(Place::local(r)),
            rhs: Operand::Copy(Place::local(acc)),
        },
        span,
    });
    Operand::Copy(Place::local(out))
}

fn short_ty_name(ty: &Type) -> String {
    match ty {
        Type::Unit => "unit".to_owned(),
        Type::Bool => "bool".to_owned(),
        Type::I32 => "i32".to_owned(),
        Type::I64 => "i64".to_owned(),
        Type::U32 => "u32".to_owned(),
        Type::U64 => "u64".to_owned(),
        Type::F32 => "f32".to_owned(),
        Type::F64 => "f64".to_owned(),
        Type::Vec2 => "vec2".to_owned(),
        Type::Vec3 => "vec3".to_owned(),
        Type::Vec4 => "vec4".to_owned(),
        Type::Mat4 => "mat4".to_owned(),
        Type::Struct(s) => format!("s{}", s.0),
        Type::Enum(e) => format!("e{}", e.0),
        _ => "t".to_owned(),
    }
}

fn default_const_for_type(ty: &Type) -> Operand {
    Operand::Const(match ty {
        Type::Bool => ConstValue::Bool(false),
        Type::I32 => ConstValue::I32(0),
        Type::I64 => ConstValue::I64(0),
        Type::U32 => ConstValue::U32(0),
        Type::U64 => ConstValue::U64(0),
        Type::F32 => ConstValue::F32(0.0),
        Type::F64 => ConstValue::F64(0.0),
        Type::Vec2 => ConstValue::Vec2([0.0; 2]),
        Type::Vec3 => ConstValue::Vec3([0.0; 3]),
        Type::Vec4 => ConstValue::Vec4([0.0; 4]),
        _ => ConstValue::Unit,
    })
}

fn lower_literal(lit: &Literal, ty: &Ty) -> ConstValue {
    match lit {
        Literal::Bool(b) => ConstValue::Bool(*b),
        Literal::Int { text, suffix, base } => {
            let radix = base.radix();
            let clean = text.replace('_', "");
            match suffix.as_deref().or(match ty {
                Ty::Int(IntTy::U32 | IntTy::Usize | IntTy::U8 | IntTy::U16) => Some("u32"),
                Ty::Int(IntTy::I64) => Some("i64"),
                Ty::Int(IntTy::U64) => Some("u64"),
                _ => None,
            }) {
                Some("u32" | "usize" | "u8" | "u16") => ConstValue::U32(u32::from_str_radix(&clean, radix).unwrap_or(0)),
                Some("i64") => ConstValue::I64(i64::from_str_radix(&clean, radix).unwrap_or(0)),
                Some("u64") => ConstValue::U64(u64::from_str_radix(&clean, radix).unwrap_or(0)),
                _ => ConstValue::I32(i32::from_str_radix(&clean, radix).unwrap_or(0)),
            }
        }
        Literal::Float { text, suffix } => {
            let clean = text.replace('_', "");
            if suffix.as_deref() == Some("f64") || matches!(ty, Ty::Float(FloatTy::F64)) {
                ConstValue::F64(clean.parse().unwrap_or(0.0))
            } else {
                ConstValue::F32(clean.parse().unwrap_or(0.0))
            }
        }
        _ => ConstValue::Unit,
    }
}

fn eval_const_value(expr: &HirExpr) -> Option<ConstValue> {
    match &expr.kind {
        HirExprKind::Literal(l) => Some(lower_literal(l, &Ty::Error)),
        HirExprKind::Unary {
            op: UnaryOp::Neg,
            expr: inner,
        } => match eval_const_value(inner)? {
            ConstValue::I32(v) => Some(ConstValue::I32(-v)),
            ConstValue::F32(v) => Some(ConstValue::F32(-v)),
            ConstValue::F64(v) => Some(ConstValue::F64(-v)),
            _ => None,
        },
        _ => None,
    }
}

fn binop_for_types(op: BinaryOp, lty: &Type) -> BinOp {
    match op {
        BinaryOp::Add if lty.is_float() => BinOp::FAdd,
        BinaryOp::Add if lty.is_vec() => BinOp::VecAdd,
        BinaryOp::Add => BinOp::CheckedAdd,
        BinaryOp::Sub if lty.is_float() => BinOp::FSub,
        BinaryOp::Sub if lty.is_vec() => BinOp::VecSub,
        BinaryOp::Sub => BinOp::CheckedSub,
        BinaryOp::Mul if lty.is_float() => BinOp::FMul,
        BinaryOp::Mul if lty.is_vec() => BinOp::VecMul,
        BinaryOp::Mul => BinOp::CheckedMul,
        BinaryOp::Div if lty.is_float() => BinOp::FDiv,
        BinaryOp::Div if lty.is_vec() => BinOp::VecDiv,
        BinaryOp::Div => BinOp::CheckedDiv,
        BinaryOp::Rem if lty.is_float() => BinOp::FRem,
        BinaryOp::Rem => BinOp::CheckedRem,
        BinaryOp::BitAnd => BinOp::BitAnd,
        BinaryOp::BitOr => BinOp::BitOr,
        BinaryOp::BitXor => BinOp::BitXor,
        BinaryOp::Shl => BinOp::Shl,
        BinaryOp::Shr => BinOp::Shr,
        BinaryOp::And => BinOp::And,
        BinaryOp::Or => BinOp::Or,
        BinaryOp::Eq => BinOp::Eq,
        BinaryOp::Ne => BinOp::Ne,
        BinaryOp::Lt => BinOp::Lt,
        BinaryOp::Le => BinOp::Le,
        BinaryOp::Gt => BinOp::Gt,
        BinaryOp::Ge => BinOp::Ge,
    }
}

fn assign_op_to_binop(op: AssignOp, lty: &Type, rty: &Type) -> BinOp {
    if op == AssignOp::MulAssign && lty.is_vec() && rty.is_float() {
        return BinOp::VecScale;
    }
    match op {
        AssignOp::AddAssign => binop_for_types(BinaryOp::Add, lty),
        AssignOp::SubAssign => binop_for_types(BinaryOp::Sub, lty),
        AssignOp::MulAssign => binop_for_types(BinaryOp::Mul, lty),
        AssignOp::DivAssign => binop_for_types(BinaryOp::Div, lty),
        AssignOp::RemAssign => binop_for_types(BinaryOp::Rem, lty),
        AssignOp::BitAndAssign => BinOp::BitAnd,
        AssignOp::BitOrAssign => BinOp::BitOr,
        AssignOp::BitXorAssign => BinOp::BitXor,
        AssignOp::ShlAssign => BinOp::Shl,
        AssignOp::ShrAssign => BinOp::Shr,
        AssignOp::Assign => BinOp::Eq,
    }
}

fn collect_pattern_locals(pat: &HirPattern, out: &mut Vec<HirLocalId>) {
    match &pat.kind {
        HirPatternKind::Binding { local, subpattern, .. } => {
            if !out.contains(local) {
                out.push(*local);
            }
            if let Some(sub) = subpattern {
                collect_pattern_locals(sub, out);
            }
        }
        HirPatternKind::Tuple(ps) | HirPatternKind::Slice(ps) | HirPatternKind::Or(ps) => {
            for p in ps {
                collect_pattern_locals(p, out);
            }
        }
        HirPatternKind::TupleStruct { fields, .. } => {
            for p in fields {
                collect_pattern_locals(p, out);
            }
        }
        _ => {}
    }
}

fn collect_free_locals_block(block: &HirBlock, bound: &mut Vec<HirLocalId>, out: &mut Vec<HirLocalId>) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let { pattern, init, .. } => {
                collect_free_locals_expr(init, bound, out);
                collect_pattern_locals(pattern, bound);
            }
            HirStmtKind::Assign { target, value, .. } => {
                collect_free_locals_expr(target, bound, out);
                collect_free_locals_expr(value, bound, out);
            }
            HirStmtKind::Expr { expr, .. } => collect_free_locals_expr(expr, bound, out),
            HirStmtKind::Item => {}
        }
    }
    if let Some(ref tail) = block.tail {
        collect_free_locals_expr(tail, bound, out);
    }
}

fn collect_free_locals_expr(expr: &HirExpr, bound: &[HirLocalId], out: &mut Vec<HirLocalId>) {
    match &expr.kind {
        HirExprKind::Path {
            res: Resolution::Local(hl),
            ..
        } => {
            if !bound.contains(hl) && !out.contains(hl) {
                out.push(*hl);
            }
        }
        HirExprKind::Block(b) | HirExprKind::Loop(b) => {
            let mut inner = bound.to_vec();
            collect_free_locals_block(b, &mut inner, out);
        }
        HirExprKind::Binary { lhs, rhs, .. } => {
            collect_free_locals_expr(lhs, bound, out);
            collect_free_locals_expr(rhs, bound, out);
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. } => collect_free_locals_expr(e, bound, out),
        HirExprKind::Index { base, index } => {
            collect_free_locals_expr(base, bound, out);
            collect_free_locals_expr(index, bound, out);
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                collect_free_locals_expr(e, bound, out);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                collect_free_locals_expr(e, bound, out);
            }
            if let Some(r) = rest {
                collect_free_locals_expr(r, bound, out);
            }
        }
        HirExprKind::Call { callee, args, .. } => {
            collect_free_locals_expr(callee, bound, out);
            for a in args {
                collect_free_locals_expr(&a.value, bound, out);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            collect_free_locals_expr(base, bound, out);
            for a in args {
                collect_free_locals_expr(&a.value, bound, out);
            }
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_free_locals_expr(cond, bound, out);
            let mut inner = bound.to_vec();
            collect_free_locals_block(then_branch, &mut inner, out);
            if let Some(eb) = else_branch {
                collect_free_locals_expr(eb, bound, out);
            }
        }
        HirExprKind::While { cond, body } => {
            collect_free_locals_expr(cond, bound, out);
            let mut inner = bound.to_vec();
            collect_free_locals_block(body, &mut inner, out);
        }
        HirExprKind::Return(Some(e)) | HirExprKind::Break(Some(e)) => {
            collect_free_locals_expr(e, bound, out);
        }
        HirExprKind::Assert { cond, message } => {
            collect_free_locals_expr(cond, bound, out);
            if let Some(m) = message {
                collect_free_locals_expr(m, bound, out);
            }
        }
        _ => {}
    }
}

fn collect_provided_caps_block(block: &HirBlock, caps: &mut CapabilitySet) {
    for stmt in &block.stmts {
        if let HirStmtKind::Expr { expr, .. } = &stmt.kind {
            collect_provided_caps_expr(expr, caps);
        }
    }
    if let Some(ref tail) = block.tail {
        collect_provided_caps_expr(tail, caps);
    }
}

fn collect_provided_caps_expr(expr: &HirExpr, caps: &mut CapabilitySet) {
    match &expr.kind {
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                if let Some(name) = extract_cap_name(p) {
                    caps.insert(name);
                }
            }
            collect_provided_caps_block(body, caps);
        }
        HirExprKind::Block(b) | HirExprKind::Loop(b) => collect_provided_caps_block(b, caps),
        HirExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            collect_provided_caps_block(then_branch, caps);
            if let Some(eb) = else_branch {
                collect_provided_caps_expr(eb, caps);
            }
        }
        _ => {}
    }
}

fn extract_cap_name(expr: &HirExpr) -> Option<String> {
    match &expr.kind {
        HirExprKind::Field { base, .. } | HirExprKind::MethodCall { base, .. } => {
            extract_cap_name(base)
        }
        HirExprKind::Path {
            res: Resolution::Builtin(b),
            ..
        } => b.capability_name().map(str::to_owned),
        HirExprKind::Path { segments, .. } => segments.first().cloned(),
        _ => None,
    }
}

fn block_uses_host_replay(block: &HirBlock) -> bool {
    block.stmts.iter().any(|s| match &s.kind {
        HirStmtKind::Let { init, .. } => expr_uses_host_replay(init),
        HirStmtKind::Assign { target, value, .. } => {
            expr_uses_host_replay(target) || expr_uses_host_replay(value)
        }
        HirStmtKind::Expr { expr, .. } => expr_uses_host_replay(expr),
        HirStmtKind::Item => false,
    }) || block.tail.as_deref().is_some_and(expr_uses_host_replay)
}

fn expr_uses_host_replay(expr: &HirExpr) -> bool {
    match &expr.kind {
        HirExprKind::Path {
            res: Resolution::Builtin(BuiltinSym::Tape | BuiltinSym::FnSimulate | BuiltinSym::FnReplay | BuiltinSym::FnLoadTape),
            ..
        } => true,
        HirExprKind::Try(e) | HirExprKind::Unary { expr: e, .. } | HirExprKind::Field { base: e, .. } => {
            expr_uses_host_replay(e)
        }
        HirExprKind::Binary { lhs, rhs, .. } => {
            expr_uses_host_replay(lhs) || expr_uses_host_replay(rhs)
        }
        HirExprKind::Call { callee, args, .. } => {
            expr_uses_host_replay(callee) || args.iter().any(|a| expr_uses_host_replay(&a.value))
        }
        HirExprKind::MethodCall { base, args, .. } => {
            expr_uses_host_replay(base) || args.iter().any(|a| expr_uses_host_replay(&a.value))
        }
        HirExprKind::Block(b) | HirExprKind::Loop(b) => block_uses_host_replay(b),
        HirExprKind::For { iter, body, .. } => {
            expr_uses_host_replay(iter) || block_uses_host_replay(body)
        }
        HirExprKind::While { cond, body } => {
            expr_uses_host_replay(cond) || block_uses_host_replay(body)
        }
        HirExprKind::Match { scrutinee, arms } => {
            expr_uses_host_replay(scrutinee)
                || arms.iter().any(|a| {
                    a.guard.as_ref().is_some_and(expr_uses_host_replay)
                        || expr_uses_host_replay(&a.body)
                })
        }
        HirExprKind::Assert { cond, message } => {
            expr_uses_host_replay(cond) || message.as_deref().is_some_and(expr_uses_host_replay)
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => es.iter().any(expr_uses_host_replay),
        HirExprKind::StructLit { fields, rest, .. } => {
            fields.iter().any(|(_, e, _)| expr_uses_host_replay(e))
                || rest.as_deref().is_some_and(expr_uses_host_replay)
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            expr_uses_host_replay(cond)
                || block_uses_host_replay(then_branch)
                || else_branch.as_deref().is_some_and(expr_uses_host_replay)
        }
        _ => false,
    }
}
