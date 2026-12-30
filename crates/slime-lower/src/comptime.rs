//! Pure, fuel-bounded `comptime for` schema reflection unroller (`T09`).
//! Unrolls `T.fields` and `T.variants` directly during monomorphization into ordinary MIR.
use super::*;

pub(super) const COMPTIME_FUEL: usize = 1024;

use crate::comptime_eval::{compute_decl_layout, FieldLayoutInfo};

struct FieldSlot {
    index: usize,
    variant_index: Option<u32>,
    is_pub: bool,
}

#[derive(Clone, Debug)]
pub(super) enum ComptimeValue {
    Field {
        ty: Ty,
        name: String,
        ty_name: String,
        element_ty: String,
        key_ty: String,
        index: usize,
        layout: FieldLayoutInfo,
        variant_index: Option<u32>,
        attrs: Vec<String>,
        is_pub: bool,
        is_copy: bool,
        is_struct: bool,
        is_enum: bool,
        is_option: bool,
        is_vector: bool,
        is_array: bool,
        is_map: bool,
    },
    Variant {
        ty: Ty,
        name: String,
        index: u32,
        field_count: usize,
        is_struct: bool,
        is_tuple: bool,
        attrs: Vec<String>,
    },
}

fn collect_attrs(attrs: &slime_hir::ValidatedAttrs) -> Vec<String> {
    let mut out = Vec::new();
    if attrs.is_copy { out.push("copy".to_owned()); }
    if attrs.is_linear { out.push("linear".to_owned()); }
    if attrs.is_world { out.push("world".to_owned()); }
    if attrs.is_no_alloc { out.push("no_alloc".to_owned()); }
    if attrs.is_fast_math { out.push("fast_math".to_owned()); }
    if attrs.is_on_cancel { out.push("on_cancel".to_owned()); }
    if attrs.is_uniform { out.push("uniform".to_owned()); }
    for d in &attrs.derives {
        out.push(format!("derive({d})"));
    }
    out
}

impl MirLowerCtx<'_> {
    pub(super) fn lower_comptime_for(
        &mut self,
        bc: &mut BodyCtx,
        binder: slime_hir::LocalId,
        target: &HirType,
        kind: slime_syntax::ast::ReflectKind,
        body: &HirBlock,
        span: MirSpan,
    ) -> Operand {
        if let (
            slime_syntax::ast::ReflectKind::Fields,
            HirTypeKind::Named { res: Resolution::Local(parent_lid), args, .. },
        ) = (kind, &target.kind)
        {
            if args.is_empty() {
                if let Some(ComptimeValue::Variant { ty: Ty::Named(enum_did, ref enum_args), index: vi, .. }) =
                    self.comptime_bindings.get(parent_lid).cloned()
                {
                    if let Some(vdef) = self
                        .hir
                        .enums
                        .get(&enum_did)
                        .and_then(|e| e.variants.get(vi as usize))
                    {
                        let items: Vec<ComptimeValue> = match &vdef.kind {
                            HirVariantKind::Unit => Vec::new(),
                            HirVariantKind::Tuple(ts) => ts
                                .iter()
                                .enumerate()
                                .map(|(i, t)| {
                                    let fty = slime_check::ty::subst_ty(
                                        &slime_check::resolve_hir_type(self.hir, t),
                                        enum_args,
                                    );
                                    self.make_field_item(
                                        i.to_string(),
                                        FieldSlot { index: i, variant_index: Some(vi), is_pub: false },
                                        &fty,
                                        Vec::new(),
                                        FieldLayoutInfo::default(),
                                    )
                                })
                                .collect(),
                            HirVariantKind::Struct(fs) => fs
                                .iter()
                                .enumerate()
                                .map(|(i, f)| {
                                    let fty = slime_check::ty::subst_ty(
                                        &slime_check::resolve_hir_type(self.hir, &f.ty),
                                        enum_args,
                                    );
                                    self.make_field_item(
                                        f.name.clone(),
                                        FieldSlot { index: i, variant_index: Some(vi), is_pub: f.vis.is_pub() },
                                        &fty,
                                        collect_attrs(&f.attrs),
                                        FieldLayoutInfo::default(),
                                    )
                                })
                                .collect(),
        };
                        self.comptime_fuel_used = self.comptime_fuel_used.saturating_add(items.len());
                        if self.comptime_fuel_used > COMPTIME_FUEL {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "comptime reflection exceeded fuel limit ({COMPTIME_FUEL} steps)"
                                ))
                                .with_code("E0313")
                                .with_primary(target.span, "too many reflected fields/variants"),
                            );
                            return Operand::Const(ConstValue::Unit);
                        }
                        let prev = self.comptime_bindings.remove(&binder);
                        for item in items {
                            self.comptime_bindings.insert(binder, item);
                            let _ = self.lower_block(bc, body);
                            if bc.terminated {
                                break;
                            }
                        }
                        if let Some(old) = prev {
                            self.comptime_bindings.insert(binder, old);
                        } else {
                            self.comptime_bindings.remove(&binder);
                        }
                        return Operand::Const(ConstValue::Unit);
                    }
                }
            }
        }
        let raw_target = slime_check::resolve_hir_type(self.hir, target);
        let concrete_target = slime_check::ty::subst_ty(&raw_target, &self.type_args);
        let concrete_target = match concrete_target {
            Ty::View(inner) | Ty::MutView(inner) => *inner,
            other => other,
        };
        let Ty::Named(did, ref t_args) = concrete_target else {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "comptime reflection requires a concrete struct or enum, found `{}`",
                    concrete_target.display(self.hir)
                ))
                .with_code("E0313")
                .with_primary(target.span, "cannot reflect this type"),
            );
            return Operand::Const(ConstValue::Unit);
        };

        let items: Vec<ComptimeValue> = match kind {
            slime_syntax::ast::ReflectKind::Fields => {
                let Some(s) = self.hir.structs.get(&did) else {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`.fields` requires a struct, found `{}`",
                            concrete_target.display(self.hir)
                        ))
                        .with_code("E0313")
                        .with_primary(target.span, "not a struct"),
                    );
                    return Operand::Const(ConstValue::Unit);
        };
                let layout = compute_decl_layout(self.hir, did, self.check.pointer_width);
                s.fields
                    .iter()
                    .enumerate()
                    .map(|(index, f)| {
                        let fty = slime_check::ty::subst_ty(
                            &slime_check::resolve_hir_type(self.hir, &f.ty),
                            t_args,
                        );
                        let fl = layout.fields.get(index).cloned().unwrap_or_default();
                        self.make_field_item(
                            f.name.clone(),
                            FieldSlot { index, variant_index: None, is_pub: f.vis.is_pub() },
                            &fty,
                            collect_attrs(&f.attrs),
                            fl,
                        )
                    })
                    .collect()
            }
            slime_syntax::ast::ReflectKind::Variants => {
                let Some(e) = self.hir.enums.get(&did) else {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`.variants` requires an enum, found `{}`",
                            concrete_target.display(self.hir)
                        ))
                        .with_code("E0313")
                        .with_primary(target.span, "not an enum"),
                    );
                    return Operand::Const(ConstValue::Unit);
        };
                e.variants
                    .iter()
                    .enumerate()
                    .map(|(index, v)| {
                        let (field_count, is_struct, is_tuple) = match &v.kind {
                            HirVariantKind::Unit => (0, false, false),
                            HirVariantKind::Tuple(ts) => (ts.len(), false, true),
                            HirVariantKind::Struct(fs) => (fs.len(), true, false),
        };
                        ComptimeValue::Variant {
                            ty: concrete_target.clone(),
                            name: v.name.clone(),
                            index: index as u32,
                            field_count,
                            is_struct,
                            is_tuple,
                            attrs: collect_attrs(&v.attrs),
                        }
                    })
                    .collect()
            }
            slime_syntax::ast::ReflectKind::Block => Vec::new(),
        };

        self.comptime_fuel_used = self.comptime_fuel_used.saturating_add(items.len());
        if self.comptime_fuel_used > COMPTIME_FUEL {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "comptime reflection exceeded fuel limit ({COMPTIME_FUEL} steps)"
                ))
                .with_code("E0313")
                .with_primary(target.span, "too many reflected fields/variants"),
            );
            return Operand::Const(ConstValue::Unit);
        }

        let item_count = items.len();
        self.module.comptime_stats.evaluations =
            self.module.comptime_stats.evaluations.saturating_add(1);
        self.module.comptime_stats.total_steps = self
            .module
            .comptime_stats
            .total_steps
            .saturating_add(item_count as u64);
        self.module.comptime_origins.push(slime_mir::ops::ComptimeOrigin {
            kind: "comptime_for".to_owned(),
            name: concrete_target.display(self.hir),
            target: Some(concrete_target.display(self.hir)),
            decl_span: MirSpan::new(target.span.file.0, target.span.start, target.span.end),
            expanded_span: span,
            depth: 0,
            steps: item_count as u64,
            memory_bytes: 0,
            output_bytes: 0,
            cache_key: String::new(),
            cache_hit: false,
        });
        let prev = self.comptime_bindings.remove(&binder);
        for item in items {
            self.comptime_bindings.insert(binder, item);
            let _ = self.lower_block(bc, body);
            if bc.terminated {
                break;
            }
        }
        if let Some(old) = prev {
            self.comptime_bindings.insert(binder, old);
        } else {
            self.comptime_bindings.remove(&binder);
        }
        Operand::Const(ConstValue::Unit)
    }

    pub(super) fn comptime_field_value(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        prop: &str,
        span: MirSpan,
    ) -> Option<Operand> {
        let HirExprKind::Path {
            res: Resolution::Local(lid),
            ..
        } = &base.kind
        else {
            return None;
        };
        let info = self.comptime_bindings.get(lid)?.clone();
        match (info, prop) {
            (ComptimeValue::Field { name, .. }, "name")
            | (ComptimeValue::Variant { name, .. }, "name") => {
                Some(bc.value(text_type(), Rvalue::StaticBytes(name.into_bytes()), span))
            }
            (ComptimeValue::Field { element_ty, .. }, "element_ty") => {
                Some(bc.value(text_type(), Rvalue::StaticBytes(element_ty.into_bytes()), span))
            }
            (ComptimeValue::Field { key_ty, .. }, "key_ty") => {
                Some(bc.value(text_type(), Rvalue::StaticBytes(key_ty.into_bytes()), span))
            }
            (ComptimeValue::Field { ty_name, .. }, "ty") => {
                Some(bc.value(text_type(), Rvalue::StaticBytes(ty_name.into_bytes()), span))
            }
            (ComptimeValue::Field { index, .. }, "index") => Some(Operand::Const(self.usize_const(index, span))),
            (ComptimeValue::Field { layout, .. }, "offset") => Some(Operand::Const(self.usize_const(layout.offset, span))),
            (ComptimeValue::Field { layout, .. }, "size") => Some(Operand::Const(self.usize_const(layout.size, span))),
            (ComptimeValue::Field { layout, .. }, "align") => Some(Operand::Const(self.usize_const(layout.align, span))),
            (ComptimeValue::Field { layout, .. }, "gpu_offset") => Some(Operand::Const(self.usize_const(layout.gpu_offset, span))),
            (ComptimeValue::Field { layout, .. }, "gpu_size") => Some(Operand::Const(self.usize_const(layout.gpu_size, span))),
            (ComptimeValue::Field { layout, .. }, "gpu_align") => Some(Operand::Const(self.usize_const(layout.gpu_align, span))),
            (ComptimeValue::Variant { index, .. }, "index") => Some(Operand::Const(ConstValue::U32(index))),
            (ComptimeValue::Variant { field_count, .. }, "field_count") => {
                Some(Operand::Const(self.usize_const(field_count, span)))
            }
            (ComptimeValue::Field { is_pub, .. }, "is_pub") => Some(Operand::Const(ConstValue::Bool(is_pub))),
            (ComptimeValue::Field { is_copy, .. }, "is_copy") => Some(Operand::Const(ConstValue::Bool(is_copy))),
            (ComptimeValue::Field { is_struct, .. }, "is_struct") => Some(Operand::Const(ConstValue::Bool(is_struct))),
            (ComptimeValue::Field { is_enum, .. }, "is_enum") => Some(Operand::Const(ConstValue::Bool(is_enum))),
            (ComptimeValue::Field { is_option, .. }, "is_option") => Some(Operand::Const(ConstValue::Bool(is_option))),
            (ComptimeValue::Field { is_vector, .. }, "is_vector") => Some(Operand::Const(ConstValue::Bool(is_vector))),
            (ComptimeValue::Field { is_array, .. }, "is_array") => Some(Operand::Const(ConstValue::Bool(is_array))),
            (ComptimeValue::Field { is_map, .. }, "is_map") => Some(Operand::Const(ConstValue::Bool(is_map))),
            (ComptimeValue::Variant { is_struct, .. }, "is_struct") => Some(Operand::Const(ConstValue::Bool(is_struct))),
            (ComptimeValue::Variant { is_tuple, .. }, "is_tuple") => Some(Operand::Const(ConstValue::Bool(is_tuple))),
            (ComptimeValue::Field { attrs, .. }, "attrs") => {
                let ops: Vec<Operand> = attrs
                    .into_iter()
                    .map(|a| bc.value(text_type(), Rvalue::StaticBytes(a.into_bytes()), span))
                    .collect();
                let n = ops.len() as u32;
                let arr_ty = Type::Array(Box::new(text_type()), n);
                let arr = bc.new_temp(arr_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(arr),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Array(text_type()),
                        operands: ops,
                    },
                    span,
                });
                let slice_ty = Type::Slice {
                    mutable: false,
                    elem: Box::new(text_type()),
        };
                Some(bc.value(
                    slice_ty,
                    Rvalue::Subslice {
                        place: Place::local(arr),
                        start: Operand::Const(ConstValue::U64(0)),
                        end: Operand::Const(ConstValue::U64(u64::from(n))),
                        mutable: false,
                    },
                    span,
                ))
            }
            _ => None,
        }
    }

    pub(super) fn comptime_variant_method(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Option<Operand> {
        let HirExprKind::Path { res: Resolution::Local(lid), .. } = &base.kind else {
            return None;
        };
        let ComptimeValue::Variant { ty, index, field_count, .. } =
            self.comptime_bindings.get(lid)?.clone() else { return None };
        match method {
            "matches" if args.len() == 1 => {
                let value = &args[0].value;
                let val_ty = self.effective_expr_ty(value).map(|t| match t {
                    Ty::View(inner) | Ty::MutView(inner) => *inner,
                    other => other,
                });
                if val_ty.as_ref() != Some(&ty) {
                    self.diagnostics.push(
                        Diagnostic::error("variant descriptor and value must have the same enum type")
                            .with_code("E0313")
                            .with_primary(value.span, "different enum"),
                    );
                    return Some(Operand::Const(ConstValue::Bool(false)));
                }
                let place = self.place_for_access(bc, value, false).unwrap_or_else(|| {
                    let op = self.lower_expr(bc, value);
                    let tmp = bc.new_temp(self.lower_checked_ty(&ty), span);
                    bc.emit(Statement::Assign { place: Place::local(tmp), rvalue: Rvalue::Use(op), span });
                    Place::local(tmp)
                });
                let tag = bc.value(Type::U32, Rvalue::EnumTag(place), span);
                Some(bc.value(Type::Bool, Rvalue::BinaryOp {
                    op: BinOp::Eq, lhs: tag, rhs: Operand::Const(ConstValue::U32(index)),
                }, span))
            }
            "make_unit" if args.is_empty() => {
                let Type::Enum(id) = self.lower_checked_ty(&ty) else { return None };
                let Type::Enum(option) = self.lower_checked_ty(&Ty::Option(Box::new(ty))) else { return None };
                let mut operands = Vec::new();
                if field_count == 0 {
                    let unit = bc.new_temp(Type::Enum(id), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(unit),
                        rvalue: Rvalue::Aggregate {
                            kind: AggregateKind::Enum { enum_id: id, variant: index },
                            operands: vec![],
                        },
                        span,
                    });
                    operands.push(self.read_place_op(&bc.func, Place::local(unit)));
                }
                let result = bc.new_temp(Type::Enum(option), span);
                bc.emit(Statement::Assign {
                    place: Place::local(result),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Enum { enum_id: option, variant: u32::from(field_count == 0) },
                        operands,
                    },
                    span,
                });
                Some(self.read_place_op(&bc.func, Place::local(result)))
            }
            "make_default" if args.is_empty() => {
                let Type::Enum(id) = self.lower_checked_ty(&ty) else { return None };
                let Type::Enum(option) = self.lower_checked_ty(&Ty::Option(Box::new(ty.clone()))) else { return None };
                let mut seen = std::collections::HashSet::new();
                let built = match &ty {
                    Ty::Named(enum_did, enum_args) => {
                        seen.insert(*enum_did);
                        let field_tys: Option<Vec<Ty>> = self
                            .hir
                            .enums
                            .get(enum_did)
                            .and_then(|e| e.variants.get(index as usize))
                            .map(|v| match &v.kind {
                                HirVariantKind::Unit => Vec::new(),
                                HirVariantKind::Tuple(ts) => ts
                                    .iter()
                                    .map(|t| {
                                        slime_check::ty::subst_ty(
                                            &slime_check::resolve_hir_type(self.hir, t),
                                            enum_args,
                                        )
                                    })
                                    .collect(),
                                HirVariantKind::Struct(fs) => fs
                                    .iter()
                                    .map(|f| {
                                        slime_check::ty::subst_ty(
                                            &slime_check::resolve_hir_type(self.hir, &f.ty),
                                            enum_args,
                                        )
                                    })
                                    .collect(),
                            });
                        field_tys.and_then(|fts| {
                            let mut ops = Vec::with_capacity(fts.len());
                            for ft in &fts {
                                ops.push(self.build_default_operand(bc, ft, span, &mut seen)?);
                            }
                            let val = bc.new_temp(Type::Enum(id), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(val),
                                rvalue: Rvalue::Aggregate {
                                    kind: AggregateKind::Enum { enum_id: id, variant: index },
                                    operands: ops,
                                },
                                span,
                            });
                            Some(self.read_place_op(&bc.func, Place::local(val)))
                        })
                    }
                    _ => None,
        };
                let (tag, operands) = match built {
                    Some(v) => (1u32, vec![v]),
                    None => (0u32, Vec::new()),
        };
                let result = bc.new_temp(Type::Enum(option), span);
                bc.emit(Statement::Assign {
                    place: Place::local(result),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Enum { enum_id: option, variant: tag },
                        operands,
                    },
                    span,
                });
                Some(self.read_place_op(&bc.func, Place::local(result)))
            }
            _ => None,
        }
    }

    pub(super) fn comptime_field_method(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        call_hir_id: HirId,
        span: MirSpan,
    ) -> Option<Operand> {
        if method != "make_default" || !args.is_empty() {
            return None;
        }
        let HirExprKind::Path { res: Resolution::Local(lid), .. } = &base.kind else {
            return None;
        };
        let ComptimeValue::Field { ty, .. } = self.comptime_bindings.get(lid)?.clone() else {
            return None;
        };
        let concrete_field = slime_check::ty::subst_ty(&ty, &self.type_args);
        let ret_ty = self.check.expr_types.get(&call_hir_id)?;
        let Ty::Option(target) = slime_check::ty::subst_ty(ret_ty, &self.type_args) else {
            return None;
        };
        let concrete_target = *target;
        let Type::Enum(option) = self.lower_checked_ty(&Ty::Option(Box::new(concrete_target.clone()))) else {
            return None;
        };
        let mut seen = std::collections::HashSet::new();
        let built = if concrete_field == concrete_target {
            self.build_default_operand(bc, &concrete_field, span, &mut seen)
        } else {
            None
        };
        let (tag, operands) = match built {
            Some(v) => (1u32, vec![v]),
            None => (0u32, Vec::new()),
        };
        let result = bc.new_temp(Type::Enum(option), span);
        bc.emit(Statement::Assign {
            place: Place::local(result),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum { enum_id: option, variant: tag },
                operands,
            },
            span,
        });
        Some(self.read_place_op(&bc.func, Place::local(result)))
    }

    fn make_field_item(
        &self,
        name: String,
        slot: FieldSlot,
        fty: &Ty,
        attrs: Vec<String>,
        layout: FieldLayoutInfo,
    ) -> ComptimeValue {
        let (is_struct, is_enum) = match fty {
            Ty::Named(fd, _) => (
                self.hir.structs.contains_key(fd),
                self.hir.enums.contains_key(fd),
            ),
            _ => (false, false),
        };
        let (element_ty, key_ty) = match fty {
            Ty::VecList(t) | Ty::Option(t) | Ty::Array(t, _) | Ty::Slice(t) => {
                (t.display(self.hir), String::new())
            }
            Ty::Map(k, v) => (v.display(self.hir), k.display(self.hir)),
            _ => (String::new(), String::new()),
        };
        ComptimeValue::Field {
            ty: fty.clone(),
            name,
            ty_name: fty.display(self.hir),
            element_ty,
            key_ty,
            is_option: matches!(fty, Ty::Option(_)),
            is_vector: matches!(fty, Ty::VecList(_)),
            is_array: matches!(fty, Ty::Array(..)),
            is_map: matches!(fty, Ty::Map(..)),
            is_pub: slot.is_pub,
            is_copy: fty.is_copy(self.hir),
            is_struct,
            is_enum,
            index: slot.index,
            layout,
            variant_index: slot.variant_index,
            attrs,
        }
    }

    pub(super) fn build_default_operand(
        &mut self,
        bc: &mut BodyCtx,
        ty: &Ty,
        span: MirSpan,
        seen: &mut std::collections::HashSet<DefId>,
    ) -> Option<Operand> {
        let concrete = slime_check::ty::subst_ty(ty, &self.type_args);
        match &concrete {
            Ty::Unit => Some(Operand::Const(ConstValue::Unit)),
            Ty::Bool => Some(Operand::Const(ConstValue::Bool(false))),
            Ty::Int(_) => match self.lower_checked_ty(&concrete) {
                Type::I32 => Some(Operand::Const(ConstValue::I32(0))),
                Type::I64 => Some(Operand::Const(ConstValue::I64(0))),
                Type::U32 => Some(Operand::Const(ConstValue::U32(0))),
                Type::U64 => Some(Operand::Const(ConstValue::U64(0))),
                _ => None,
            },
            Ty::Float(_) => match self.lower_checked_ty(&concrete) {
                Type::F32 => Some(Operand::Const(ConstValue::F32(0.0))),
                Type::F64 => Some(Operand::Const(ConstValue::F64(0.0))),
                _ => None,
            },
            Ty::Str => Some(bc.value(text_type(), Rvalue::StaticBytes(Vec::new()), span)),
            Ty::Map(..) => Some(self.collection_new(bc, &concrete, "new", &[], span)),
            Ty::String | Ty::VecList(_) => {
                let (etid, table_id) = self.buffer_type(&concrete);
                let tmp = bc.new_temp(Type::Table(etid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::TableNew {
                        table_id,
                        capacity: Operand::Const(ConstValue::U32(0)),
                    },
                    span,
                });
                Some(Operand::move_local(tmp))
            }
            Ty::Option(_) => {
                let Type::Enum(eid) = self.lower_checked_ty(&concrete) else { return None };
                let tmp = bc.new_temp(Type::Enum(eid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Enum { enum_id: eid, variant: 0 },
                        operands: Vec::new(),
                    },
                    span,
                });
                Some(self.read_place_op(&bc.func, Place::local(tmp)))
            }
            Ty::Array(elem, Some(slime_check::ConstLen::Value(len))) => {
                let m_elem = self.lower_checked_ty(elem);
                let mut ops = Vec::with_capacity(*len);
                for _ in 0..*len {
                    ops.push(self.build_default_operand(bc, elem, span, seen)?);
                }
                let arr_len = u32::try_from(*len).ok()?;
                let arr_ty = Type::Array(Box::new(m_elem.clone()), arr_len);
                let tmp = bc.new_temp(arr_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Array(m_elem),
                        operands: ops,
                    },
                    span,
                });
                Some(self.read_place_op(&bc.func, Place::local(tmp)))
            }
            Ty::Tuple(elems) => {
                let mut ops = Vec::with_capacity(elems.len());
                let mut mtys = Vec::with_capacity(elems.len());
                for e in elems {
                    mtys.push(self.lower_checked_ty(e));
                    ops.push(self.build_default_operand(bc, e, span, seen)?);
                }
                let tmp = bc.new_temp(Type::Tuple(mtys), span);
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Tuple, operands: ops },
                    span,
                });
                Some(self.read_place_op(&bc.func, Place::local(tmp)))
            }
            Ty::Named(did, args) => {
                if !seen.insert(*did) {
                    return None;
                }
                let result = if let Some(s) = self.hir.structs.get(did) {
                    let field_tys: Vec<Ty> = s
                        .fields
                        .iter()
                        .map(|f| {
                            slime_check::ty::subst_ty(
                                &slime_check::resolve_hir_type(self.hir, &f.ty),
                                args,
                            )
                        })
                        .collect();
                    let Type::Struct(sid) = self.lower_checked_ty(&concrete) else {
                        seen.remove(did);
                        return None;
        };
                    let mut ops = Vec::with_capacity(field_tys.len());
                    for ft in &field_tys {
                        if let Some(op) = self.build_default_operand(bc, ft, span, seen) {
                            ops.push(op);
                        } else {
                            seen.remove(did);
                            return None;
                        }
                    }
                    let tmp = bc.new_temp(Type::Struct(sid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(tmp),
                        rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(sid), operands: ops },
                        span,
                    });
                    Some(self.read_place_op(&bc.func, Place::local(tmp)))
                } else if let Some(e) = self.hir.enums.get(did) {
                    let Type::Enum(eid) = self.lower_checked_ty(&concrete) else {
                        seen.remove(did);
                        return None;
        };
                    // Prefer a unit variant so recursive enums default cleanly.
                    let chosen = e
                        .variants
                        .iter()
                        .enumerate()
                        .find(|(_, v)| matches!(v.kind, HirVariantKind::Unit))
                        .map(|(i, _)| (i as u32, Vec::new()));
                    let chosen = chosen.or_else(|| {
                        for (i, v) in e.variants.iter().enumerate() {
                            let fts: Vec<Ty> = match &v.kind {
                                HirVariantKind::Unit => Vec::new(),
                                HirVariantKind::Tuple(ts) => ts
                                    .iter()
                                    .map(|t| {
                                        slime_check::ty::subst_ty(
                                            &slime_check::resolve_hir_type(self.hir, t),
                                            args,
                                        )
                                    })
                                    .collect(),
                                HirVariantKind::Struct(fs) => fs
                                    .iter()
                                    .map(|f| {
                                        slime_check::ty::subst_ty(
                                            &slime_check::resolve_hir_type(self.hir, &f.ty),
                                            args,
                                        )
                                    })
                                    .collect(),
        };
                            let mut ops = Vec::with_capacity(fts.len());
                            let mut ok = true;
                            for ft in &fts {
                                if let Some(op) = self.build_default_operand(bc, ft, span, seen) {
                                    ops.push(op);
                                } else {
                                    ok = false;
                                    break;
                                }
                            }
                            if ok {
                                return Some((i as u32, ops));
                            }
                        }
                        None
                    });
                    chosen.map(|(vi, ops)| {
                        let tmp = bc.new_temp(Type::Enum(eid), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum { enum_id: eid, variant: vi },
                                operands: ops,
                            },
                            span,
                        });
                        self.read_place_op(&bc.func, Place::local(tmp))
                    })
                } else {
                    None
        };
                seen.remove(did);
                result
            }
            _ => None,
        }
    }

    pub(super) fn comptime_has_attr(
        &mut self,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
    ) -> Option<Operand> {
        if method != "has_attr" || args.len() != 1 {
            return None;
        }
        let HirExprKind::Path {
            res: Resolution::Local(lid),
            ..
        } = &base.kind
        else {
            return None;
        };
        let attrs = match self.comptime_bindings.get(lid)? {
            ComptimeValue::Field { attrs, .. } | ComptimeValue::Variant { attrs, .. } => attrs,
        };
        let want = match &args[0].value.kind {
            HirExprKind::Literal(Literal::String(s) | Literal::RawString { value: s, .. }) => {
                s.as_str()
            }
            _ => return Some(Operand::Const(ConstValue::Bool(false))),
        };
        Some(Operand::Const(ConstValue::Bool(
            attrs.iter().any(|a| a == want),
        )))
    }

    // Field projections acquire concrete types only during unrolling. Check
    // the bounds skipped when inference still had a projection placeholder.
    pub(super) fn reflected_bounds_ok(
        &mut self,
        param: &slime_hir::HirGenericParam,
        ty: &Ty,
        span: SrcSpan,
    ) -> bool {
        for bound in &param.bounds {
            let trait_id = self.hir.symbols.get(bound).filter(|id| self.hir.traits.contains_key(id));
            let satisfied = if let Some(id) = trait_id {
                matches!(ty, Ty::Named(target, _) if self.hir.trait_impls_by_pair.contains_key(&(*target, *id)))
            } else {
                match bound.as_str() {
                    "Copy" => ty.is_copy(self.hir),
                    "Ord" => matches!(ty, Ty::Int(_) | Ty::Bool),
                    _ => true,
                }
        };
            if !satisfied {
                let name = ty.display(self.hir);
                self.diagnostics.push(
                    Diagnostic::error(format!("reflected type `{name}` does not implement `{bound}`"))
                        .with_code("E0318")
                        .with_primary(span, format!("requires `{bound}` for `{name}`"))
                        .with_secondary(param.span, "bound required here"),
                );
                return false;
            }
        }
        true
    }

    pub(super) fn resolve_comptime_proj(
        &self,
        base: &HirExpr,
        field_local: slime_hir::LocalId,
    ) -> Option<(Option<u32>, usize, Ty)> {
        let ComptimeValue::Field { name, index, variant_index, .. } =
            self.comptime_bindings.get(&field_local)?
        else {
            return None;
        };
        let raw_base = self.check.expr_types.get(&base.id)?;
        let base_ty = slime_check::ty::subst_ty(raw_base, &self.type_args);
        let unwrapped = match &base_ty {
            Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
            other => other,
        };
        let Ty::Named(did, args) = unwrapped else {
            return None;
        };
        if let Some(vi) = *variant_index {
            let e = self.hir.enums.get(did)?;
            let v = e.variants.get(vi as usize)?;
            let fty = match &v.kind {
                HirVariantKind::Tuple(ts) => slime_check::ty::subst_ty(
                    &slime_check::resolve_hir_type(self.hir, ts.get(*index)?),
                    args,
                ),
                HirVariantKind::Struct(fs) => {
                    let f = fs.iter().find(|f| f.name == *name)?;
                    slime_check::ty::subst_ty(
                        &slime_check::resolve_hir_type(self.hir, &f.ty),
                        args,
                    )
                }
                HirVariantKind::Unit => return None,
        };
            return Some((Some(vi), *index, fty));
        }
        let s = self.hir.structs.get(did)?;
        let idx = s.fields.iter().position(|f| f.name == *name)?;
        let fty = slime_check::ty::subst_ty(
            &slime_check::resolve_hir_type(self.hir, &s.fields[idx].ty),
            args,
        );
        Some((None, idx, fty))
    }

    pub(super) fn lower_comptime_proj_read(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        field_local: slime_hir::LocalId,
        span: MirSpan,
    ) -> Operand {
        let Some((variant_index, idx, _)) = self.resolve_comptime_proj(base, field_local) else {
            return Operand::Const(ConstValue::Unit);
        };
        let project = |p: Place| match variant_index {
            Some(vi) => p.downcast(vi).field(idx as u32),
            None => p.field(idx as u32),
        };
        let Some(place) = self.place_for_access(bc, base, false) else {
            let val = self.lower_expr(bc, base);
            let ty = self.operand_ty(&bc.func, &val);
            let tmp = bc.new_temp(ty, span);
            bc.emit(Statement::Assign {
                place: Place::local(tmp),
                rvalue: Rvalue::Use(val),
                span,
            });
            return self.read_place_op(&bc.func, project(Place::local(tmp)));
        };
        self.read_place_op(&bc.func, project(place))
    }

    pub(super) fn eval_comptime_bool(&self, expr: &HirExpr) -> Option<bool> {
        if self.comptime_bindings.is_empty() {
            return None;
        }
        match &expr.kind {
            HirExprKind::Literal(Literal::Bool(b)) => Some(*b),
            HirExprKind::Unary {
                op: UnaryOp::Not,
                expr: inner,
            } => self.eval_comptime_bool(inner).map(|b| !b),
            HirExprKind::Binary {
                op: BinaryOp::And,
                lhs,
                rhs,
            } => Some(self.eval_comptime_bool(lhs)? && self.eval_comptime_bool(rhs)?),
            HirExprKind::Binary {
                op: BinaryOp::Or,
                lhs,
                rhs,
            } => Some(self.eval_comptime_bool(lhs)? || self.eval_comptime_bool(rhs)?),
            HirExprKind::Binary {
                op: op @ (BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge),
                lhs,
                rhs,
            } => {
                if let (Some(l), Some(r)) = (self.eval_comptime_str(lhs), self.eval_comptime_str(rhs)) {
                    return match op {
                        BinaryOp::Eq => Some(l == r),
                        BinaryOp::Ne => Some(l != r),
                        _ => None,
        };
                }
                let l = self.eval_comptime_int(lhs)?;
                let r = self.eval_comptime_int(rhs)?;
                Some(match op {
                    BinaryOp::Eq => l == r,
                    BinaryOp::Ne => l != r,
                    BinaryOp::Lt => l < r,
                    BinaryOp::Le => l <= r,
                    BinaryOp::Gt => l > r,
                    BinaryOp::Ge => l >= r,
                    _ => unreachable!(),
                })
            }
            HirExprKind::Field { base, field, .. } => {
                let HirExprKind::Path {
                    res: Resolution::Local(lid),
                    ..
                } = &base.kind
                else {
                    return None;
        };
                match (self.comptime_bindings.get(lid)?, field.as_str()) {
                    (ComptimeValue::Field { is_pub, .. }, "is_pub") => Some(*is_pub),
                    (ComptimeValue::Field { is_copy, .. }, "is_copy") => Some(*is_copy),
                    (ComptimeValue::Field { is_struct, .. }, "is_struct") => Some(*is_struct),
                    (ComptimeValue::Field { is_enum, .. }, "is_enum") => Some(*is_enum),
                    (ComptimeValue::Field { is_option, .. }, "is_option") => Some(*is_option),
                    (ComptimeValue::Field { is_vector, .. }, "is_vector") => Some(*is_vector),
                    (ComptimeValue::Field { is_array, .. }, "is_array") => Some(*is_array),
                    (ComptimeValue::Field { is_map, .. }, "is_map") => Some(*is_map),
                    (ComptimeValue::Variant { is_struct, .. }, "is_struct") => Some(*is_struct),
                    (ComptimeValue::Variant { is_tuple, .. }, "is_tuple") => Some(*is_tuple),
                    _ => None,
                }
            }
            HirExprKind::MethodCall {
                base, method, args, ..
            } if method == "has_attr" && args.len() == 1 => {
                let HirExprKind::Path {
                    res: Resolution::Local(lid),
                    ..
                } = &base.kind
                else {
                    return None;
        };
                let want = self.eval_comptime_str(&args[0].value)?;
                let attrs = match self.comptime_bindings.get(lid)? {
                    ComptimeValue::Field { attrs, .. } | ComptimeValue::Variant { attrs, .. } => attrs,
        };
                Some(attrs.iter().any(|a| a == &want))
            }
            _ => None,
        }
    }

    fn eval_comptime_int(&self, expr: &HirExpr) -> Option<u64> {
        match &expr.kind {
            HirExprKind::Literal(Literal::Int { text, base, .. }) => {
                u64::from_str_radix(&text.replace('_', ""), base.radix()).ok()
            }
            HirExprKind::Field { base, field, .. } => {
                let HirExprKind::Path {
                    res: Resolution::Local(lid),
                    ..
                } = &base.kind
                else {
                    return None;
        };
                match (self.comptime_bindings.get(lid)?, field.as_str()) {
                    (ComptimeValue::Field { index, .. }, "index") => Some(*index as u64),
                    (ComptimeValue::Field { layout, .. }, "offset") => Some(layout.offset as u64),
                    (ComptimeValue::Field { layout, .. }, "size") => Some(layout.size as u64),
                    (ComptimeValue::Field { layout, .. }, "align") => Some(layout.align as u64),
                    (ComptimeValue::Field { layout, .. }, "gpu_offset") => Some(layout.gpu_offset as u64),
                    (ComptimeValue::Field { layout, .. }, "gpu_size") => Some(layout.gpu_size as u64),
                    (ComptimeValue::Field { layout, .. }, "gpu_align") => Some(layout.gpu_align as u64),
                    (ComptimeValue::Variant { index, .. }, "index") => Some(u64::from(*index)),
                    (ComptimeValue::Variant { field_count, .. }, "field_count") => Some(*field_count as u64),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn eval_comptime_str(&self, expr: &HirExpr) -> Option<String> {
        match &expr.kind {
            HirExprKind::Literal(Literal::String(s) | Literal::RawString { value: s, .. }) => {
                Some(s.clone())
            }
            HirExprKind::Field { base, field, .. } => {
                let HirExprKind::Path {
                    res: Resolution::Local(lid),
                    ..
                } = &base.kind
                else {
                    return None;
        };
                match (self.comptime_bindings.get(lid)?, field.as_str()) {
                    (ComptimeValue::Field { name, .. }, "name")
                    | (ComptimeValue::Variant { name, .. }, "name") => Some(name.clone()),
                    (ComptimeValue::Field { element_ty, .. }, "element_ty") => Some(element_ty.clone()),
                    (ComptimeValue::Field { key_ty, .. }, "key_ty") => Some(key_ty.clone()),
                    (ComptimeValue::Field { ty_name, .. }, "ty") => Some(ty_name.clone()),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub(super) fn effective_expr_ty(&self, expr: &HirExpr) -> Option<Ty> {
        let raw = self.check.expr_types.get(&expr.id)?;
        let ty = slime_check::ty::subst_ty(raw, &self.type_args);
        if ty == Ty::ComptimeProj {
            if let HirExprKind::FieldProject {
                base, field_local, ..
            } = &expr.kind
            {
                return self.resolve_comptime_proj(base, *field_local).map(|(_, _, t)| t);
            }
        }
        Some(ty)
    }

    pub(super) fn usize_const(&mut self, n: usize, span: MirSpan) -> ConstValue {
        let src_span = SrcSpan::new(slime_diagnostics::FileId(span.file), span.start, span.end);
        match crate::comptime_eval::check_target_usize(n as u64, self.check.pointer_width, src_span) {
            Ok(c) => c,
            Err(d) => {
                self.diagnostics.push(*d);
                ConstValue::U32(0)
            }
        }
    }

    pub(super) fn lower_comptime_block(
        &mut self,
        bc: &mut BodyCtx,
        expr_id: HirId,
        body: &HirBlock,
        span: MirSpan,
    ) -> Operand {
        let blame_span = body.span;
        if self.comptime_depth >= crate::comptime_eval::COMPTIME_MAX_DEPTH {
            let mut trace = self.comptime_trace.clone();
            trace.push(format!("comptime block at {}..{}", blame_span.start, blame_span.end));
            self.diagnostics.push(crate::comptime_eval::comptime_error(
                format!(
                    "comptime evaluation exceeded max depth ({})",
                    crate::comptime_eval::COMPTIME_MAX_DEPTH
                ),
                blame_span,
                trace,
            ));
            return Operand::Const(ConstValue::Unit);
        }

        let checked_ty = self.check.expr_types.get(&expr_id).cloned().unwrap_or(Ty::Unit);
        let checked_ty = slime_check::ty::subst_ty(&checked_ty, &self.type_args);
        let mir_ty = self.lower_checked_ty(&checked_ty);

        // Reject runtime local captures and collect declared resource hashes from reachable embeds.
        let mut resource_hashes = std::collections::BTreeMap::new();
        let mut seen_fns = std::collections::HashSet::new();
        let declared = crate::current_declared_resources();
        if let Err(diag) = self.validate_comptime_block_hir(
            body,
            &bc.locals,
            declared.as_ref(),
            &mut resource_hashes,
            &mut seen_fns,
        ) {
            self.diagnostics.push(*diag);
            return Operand::Const(ConstValue::Unit);
        }

        self.comptime_depth += 1;
        self.comptime_trace
            .push(format!("comptime block at {}..{}", blame_span.start, blame_span.end));

        let synth_name = format!("__slime_comptime_{}", self.synth_counter);
        self.synth_counter = self.synth_counter.wrapping_add(1);
        let mut synth_fn = Function::new(synth_name.clone(), mir_ty.clone(), span);
        let entry = synth_fn.add_block();
        synth_fn.entry_block = entry;
        let mut sub_bc = BodyCtx::empty(synth_fn, entry);
        sub_bc.owned_scopes.push(Vec::new());

        let prev_diags = self.diagnostics.len();
        let ret_op = self.lower_block_with_root(&mut sub_bc, body, None, true);
        if self.diagnostics.len() > prev_diags {
            self.comptime_trace.pop();
            self.comptime_depth -= 1;
            return Operand::Const(ConstValue::Unit);
        }
        if !sub_bc.terminated {
            sub_bc.func.block_mut(sub_bc.cur_block).set_term(Terminator::Return {
                value: ret_op.unwrap_or(Operand::Const(ConstValue::Unit)),
                span,
            });
        }

        // Ensure forward-declared pure callees have MIR bodies before VM evaluation.
        let mut ensured = std::collections::HashSet::new();
        loop {
            let probe_id = self.module.add_function(sub_bc.func);
            let missing: Vec<(DefId, FuncId)> =
                crate::comptime_eval::reachable_funcs(&self.module, probe_id)
                    .into_iter()
                    .filter(|&fid| fid != probe_id && ensured.insert(fid))
                    .filter(|&fid| {
                        self.module.functions.get(fid.index()).is_some_and(|f| {
                            f.blocks.is_empty() && f.intrinsic.is_none() && f.extern_c.is_none()
                        })
                    })
                    .filter_map(|fid| {
                        self.func_map
                            .iter()
                            .find(|(_, &mapped)| mapped == fid)
                            .map(|(&did, _)| (did, fid))
                    })
                    .collect();
            sub_bc.func = self.module.functions.pop().expect("probe func");
            if missing.is_empty() {
                break;
            }
            let saved_fuel = self.comptime_fuel_used;
            for (did, fid) in missing {
                if let Some(hfn) = self.hir.fns.get(&did) {
                    if let Some(hbody) = &hfn.body {
                        self.lower_fn_body(hfn, fid, hbody);
                    }
                }
            }
            self.comptime_fuel_used = saved_fuel;
        }

        self.module.add_function(sub_bc.func);
        let eval_res = crate::comptime_eval::eval_pure_mir(
            &self.module,
            &synth_name,
            self.check.pointer_width,
            &resource_hashes,
            crate::comptime_eval::ComptimeLimits::default(),
            blame_span,
            &self.comptime_trace,
        );
        self.module.functions.pop();
        self.comptime_trace.pop();
        self.comptime_depth -= 1;

        let (val, meta) = match eval_res {
            Ok(ok) => ok,
            Err(d) => {
                self.diagnostics.push(*d);
                return Operand::Const(ConstValue::Unit);
            }
        };

        if matches!(checked_ty, Ty::Int(IntTy::Usize)) {
            if let slime_vm::Value::U64(n) = val {
                if let Err(d) = crate::comptime_eval::check_target_usize(
                    n,
                    self.check.pointer_width,
                    blame_span,
                ) {
                    self.diagnostics.push(*d);
                    return Operand::Const(ConstValue::Unit);
                }
            }
        }

        self.module.comptime_stats.evaluations =
            self.module.comptime_stats.evaluations.saturating_add(1);
        if meta.cache_hit {
            self.module.comptime_stats.cache_hits =
                self.module.comptime_stats.cache_hits.saturating_add(1);
        }
        self.module.comptime_stats.total_steps = self
            .module
            .comptime_stats
            .total_steps
            .saturating_add(meta.steps);
        self.module.comptime_stats.peak_memory_bytes =
            self.module.comptime_stats.peak_memory_bytes.max(meta.memory_bytes);
        self.module.comptime_stats.max_depth =
            self.module.comptime_stats.max_depth.max(self.comptime_depth as u32);
        self.module.comptime_origins.push(slime_mir::ops::ComptimeOrigin {
            kind: "comptime_block".to_owned(),
            name: synth_name,
            target: None,
            decl_span: span,
            expanded_span: span,
            depth: self.comptime_depth as u32,
            steps: meta.steps,
            memory_bytes: meta.memory_bytes,
            output_bytes: 0,
            cache_key: meta.cache_key,
            cache_hit: meta.cache_hit,
        });

        self.materialize_vm_value(bc, &mir_ty, &val, span)
    }

    fn validate_comptime_block_hir(
        &self,
        block: &HirBlock,
        outer_locals: &HashMap<HirLocalId, LocalId>,
        declared_resources: Option<&std::collections::BTreeSet<String>>,
        resource_hashes: &mut std::collections::BTreeMap<String, String>,
        seen_fns: &mut std::collections::HashSet<DefId>,
    ) -> Result<(), Box<Diagnostic>> {
        for stmt in &block.stmts {
            match &stmt.kind {
                HirStmtKind::Let { init, else_branch, .. } => {
                    self.validate_comptime_expr_hir(
                        init,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                    if let Some(eb) = else_branch {
                        self.validate_comptime_block_hir(
                            eb,
                            outer_locals,
                            declared_resources,
                            resource_hashes,
                            seen_fns,
                        )?;
                    }
                }
                HirStmtKind::Assign { target, value, .. } => {
                    self.validate_comptime_expr_hir(
                        target,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                    self.validate_comptime_expr_hir(
                        value,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
                HirStmtKind::Expr { expr, .. } => {
                    self.validate_comptime_expr_hir(
                        expr,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
                HirStmtKind::Defer { body } | HirStmtKind::ErrDefer { body } => {
                    self.validate_comptime_expr_hir(
                        body,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
                HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
            }
        }
        if let Some(tail) = &block.tail {
            self.validate_comptime_expr_hir(
                tail,
                outer_locals,
                declared_resources,
                resource_hashes,
                seen_fns,
            )?;
        }
        Ok(())
    }

    fn validate_comptime_expr_hir(
        &self,
        expr: &HirExpr,
        outer_locals: &HashMap<HirLocalId, LocalId>,
        declared_resources: Option<&std::collections::BTreeSet<String>>,
        resource_hashes: &mut std::collections::BTreeMap<String, String>,
        seen_fns: &mut std::collections::HashSet<DefId>,
    ) -> Result<(), Box<Diagnostic>> {
        fn norm_res(raw: &str) -> String {
            let s = raw.replace('\\', "/");
            s.strip_prefix("./").unwrap_or(&s).to_owned()
        }
        match &expr.kind {
            HirExprKind::Path { res: Resolution::Local(lid), segments, .. } => {
                if outer_locals.contains_key(lid) && !self.comptime_bindings.contains_key(lid) {
                    let name = segments.last().map(|s| s.as_str()).unwrap_or("_");
                    return Err(Box::new(crate::comptime_eval::comptime_error(
                        format!("comptime block cannot capture runtime local `{name}`"),
                        expr.span,
                        self.comptime_trace.clone(),
                    )));
                }
            }
            HirExprKind::Path { res: Resolution::Def(did), .. } => {
                if seen_fns.insert(*did) {
                    if let Some(f) = self.hir.fns.get(did) {
                        if let Some(fb) = &f.body {
                            let empty = HashMap::new();
                            self.validate_comptime_block_hir(
                                fb,
                                &empty,
                                declared_resources,
                                resource_hashes,
                                seen_fns,
                            )?;
                        }
                    }
                }
            }
            HirExprKind::Call { callee, args, .. } => {
                if matches!(
                    &callee.kind,
                    HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::FnEmbed), .. }
                ) {
                    if let Some(arg) = args.first() {
                        if let HirExprKind::Literal(
                            Literal::String(raw) | Literal::RawString { value: raw, .. },
                        ) = &arg.value.kind
                        {
                            let normalized = norm_res(raw);
                            let allowed = declared_resources.is_some_and(|set| {
                                set.iter().any(|p| norm_res(p) == normalized)
                            });
                            if !allowed {
                                let msg = if declared_resources.is_some() {
                                    format!(
                                        "comptime read of `{normalized}` is not listed in `slime.toml` `resources`"
                                    )
                                } else {
                                    format!(
                                        "comptime read of `{normalized}` requires declaring it in `slime.toml` `resources`"
                                    )
        };
                                return Err(Box::new(crate::comptime_eval::comptime_error(
                                    msg,
                                    arg.span,
                                    vec!["no ambient filesystem access allowed in comptime".to_owned()],
                                )));
                            }
                            let root = self
                                .hir
                                .source_roots
                                .get(&arg.span.file)
                                .or(self.embed_root.as_ref())
                                .map(std::path::PathBuf::as_path);
                            let path = slime_check::validate_embed_path(raw, root).map_err(|e| {
                                Box::new(crate::comptime_eval::comptime_error(
                                    format!("invalid comptime resource `{normalized}`: {e}"),
                                    arg.span,
                                    vec![],
                                ))
                            })?;
                            let bytes = std::fs::read(&path).map_err(|e| {
                                Box::new(crate::comptime_eval::comptime_error(
                                    format!("cannot read comptime resource `{normalized}`: {e}"),
                                    arg.span,
                                    vec![],
                                ))
                            })?;
                            resource_hashes.insert(
                                normalized,
                                crate::comptime_eval::sha256_hex(&bytes),
                            );
                        }
                    }
                }
                self.validate_comptime_expr_hir(
                    callee,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                for a in args {
                    self.validate_comptime_expr_hir(
                        &a.value,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::MethodCall { base, args, .. } => {
                self.validate_comptime_expr_hir(
                    base,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                for a in args {
                    self.validate_comptime_expr_hir(
                        &a.value,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => {
                self.validate_comptime_block_hir(
                    b,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
            }
            HirExprKind::ComptimeFor { body: b, .. } => {
                self.validate_comptime_block_hir(
                    b,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
            }
            HirExprKind::If { cond, then_branch, else_branch, .. } => {
                self.validate_comptime_expr_hir(
                    cond,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                self.validate_comptime_block_hir(
                    then_branch,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                if let Some(eb) = else_branch {
                    self.validate_comptime_expr_hir(
                        eb,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::While { cond, body, .. } => {
                self.validate_comptime_expr_hir(
                    cond,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                self.validate_comptime_block_hir(
                    body,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
            }
            HirExprKind::For { iter, body, .. } => {
                self.validate_comptime_expr_hir(
                    iter,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                self.validate_comptime_block_hir(
                    body,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.validate_comptime_expr_hir(
                    scrutinee,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        self.validate_comptime_expr_hir(
                            g,
                            outer_locals,
                            declared_resources,
                            resource_hashes,
                            seen_fns,
                        )?;
                    }
                    self.validate_comptime_expr_hir(
                        &arm.body,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::Binary { lhs, rhs, .. }
            | HirExprKind::Index { base: lhs, index: rhs }
            | HirExprKind::ArrayRepeat { value: lhs, count: rhs, .. } => {
                self.validate_comptime_expr_hir(
                    lhs,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                self.validate_comptime_expr_hir(
                    rhs,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
            }
            HirExprKind::Range { start, end, .. } => {
                if let Some(s) = start {
                    self.validate_comptime_expr_hir(
                        s,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
                if let Some(e) = end {
                    self.validate_comptime_expr_hir(
                        e,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::Unary { expr: inner, .. }
            | HirExprKind::Field { base: inner, .. }
            | HirExprKind::FieldProject { base: inner, .. }
            | HirExprKind::TypeApply { expr: inner, .. }
            | HirExprKind::Try(inner)
            | HirExprKind::Closure { body: inner, .. } => {
                self.validate_comptime_expr_hir(
                    inner,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
            }
            HirExprKind::Array(xs) | HirExprKind::Tuple(xs) => {
                for x in xs {
                    self.validate_comptime_expr_hir(
                        x,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries {
                    self.validate_comptime_expr_hir(
                        k,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                    self.validate_comptime_expr_hir(
                        v,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, v, _) in fields {
                    self.validate_comptime_expr_hir(
                        v,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
                if let Some(r) = rest {
                    self.validate_comptime_expr_hir(
                        r,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::EnumShorthand { args: Some(args), .. } => {
                for a in args {
                    self.validate_comptime_expr_hir(
                        &a.value,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::Return(Some(e)) | HirExprKind::Break { value: Some(e), .. } => {
                self.validate_comptime_expr_hir(
                    e,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
            }
            HirExprKind::Assert { cond, message } => {
                self.validate_comptime_expr_hir(
                    cond,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                if let Some(m) = message {
                    self.validate_comptime_expr_hir(
                        m,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::FormatString { parts } => {
                for p in parts {
                    if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                        self.validate_comptime_expr_hir(
                            inner,
                            outer_locals,
                            declared_resources,
                            resource_hashes,
                            seen_fns,
                        )?;
                    }
                }
            }
            HirExprKind::Provide { providers, body } => {
                for p in providers {
                    self.validate_comptime_expr_hir(
                        p,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
                self.validate_comptime_block_hir(
                    body,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    fn materialize_vm_value(
        &mut self,
        bc: &mut BodyCtx,
        ty: &Type,
        val: &slime_vm::Value,
        span: MirSpan,
    ) -> Operand {
        use slime_vm::{ColumnData, Value};
        match (ty, val) {
            (Type::Unit, Value::Unit) => Operand::Const(ConstValue::Unit),
            (Type::Bool, Value::Bool(b)) => Operand::Const(ConstValue::Bool(*b)),
            (Type::I32, Value::I32(v)) => Operand::Const(ConstValue::I32(*v)),
            (Type::I64, Value::I64(v)) => Operand::Const(ConstValue::I64(*v)),
            (Type::U32, Value::U32(v)) => Operand::Const(ConstValue::U32(*v)),
            (Type::U64, Value::U64(v)) => Operand::Const(ConstValue::U64(*v)),
            (Type::F32, Value::F32(v)) => Operand::Const(ConstValue::F32(*v)),
            (Type::F64, Value::F64(v)) => Operand::Const(ConstValue::F64(*v)),
            (Type::Vec2, Value::Vec2(v)) => bc.value(
                Type::Vec2,
                Rvalue::Aggregate {
                    kind: AggregateKind::Vec2,
                    operands: v.iter().map(|&f| Operand::Const(ConstValue::F32(f))).collect(),
                },
                span,
            ),
            (Type::Vec3, Value::Vec3(v)) => bc.value(
                Type::Vec3,
                Rvalue::Aggregate {
                    kind: AggregateKind::Vec3,
                    operands: v.iter().map(|&f| Operand::Const(ConstValue::F32(f))).collect(),
                },
                span,
            ),
            (Type::Vec4, Value::Vec4(v)) => bc.value(
                Type::Vec4,
                Rvalue::Aggregate {
                    kind: AggregateKind::Vec4,
                    operands: v.iter().map(|&f| Operand::Const(ConstValue::F32(f))).collect(),
                },
                span,
            ),
            (Type::Mat4, Value::Mat4(v)) => bc.value(
                Type::Mat4,
                Rvalue::Aggregate {
                    kind: AggregateKind::Mat4,
                    operands: v.iter().map(|&f| Operand::Const(ConstValue::F32(f))).collect(),
                },
                span,
            ),
            (Type::Tuple(tys), Value::Tuple(items)) => {
                let ops = tys
                    .iter()
                    .zip(items.iter())
                    .map(|(t, it)| self.materialize_vm_value(bc, t, it, span))
                    .collect();
                bc.value(
                    ty.clone(),
                    Rvalue::Aggregate { kind: AggregateKind::Tuple, operands: ops },
                    span,
                )
            }
            (Type::Array(elem_ty, _), Value::Array(items)) => {
                let elem = (**elem_ty).clone();
                let ops = items
                    .iter()
                    .map(|it| self.materialize_vm_value(bc, &elem, it, span))
                    .collect();
                bc.value(
                    ty.clone(),
                    Rvalue::Aggregate { kind: AggregateKind::Array(elem), operands: ops },
                    span,
                )
            }
            (Type::Struct(sid), Value::Struct { id, fields }) => {
                let field_tys: Vec<Type> = self.module.structs[sid.index()]
                    .fields
                    .iter()
                    .map(|f| f.ty.clone())
                    .collect();
                let ops = field_tys
                    .iter()
                    .zip(fields.iter())
                    .map(|(ft, fv)| self.materialize_vm_value(bc, ft, fv, span))
                    .collect();
                bc.value(
                    ty.clone(),
                    Rvalue::Aggregate { kind: AggregateKind::Struct(*id), operands: ops },
                    span,
                )
            }
            (Type::Enum(eid), Value::Enum { id, variant, payload }) => {
                let pay_tys: Vec<Type> = self.module.enums[eid.index()]
                    .variants
                    .get(*variant as usize)
                    .map(|v| v.payload.clone())
                    .unwrap_or_default();
                let ops = pay_tys
                    .iter()
                    .zip(payload.iter())
                    .map(|(pt, pv)| self.materialize_vm_value(bc, pt, pv, span))
                    .collect();
                bc.value(
                    ty.clone(),
                    Rvalue::Aggregate {
                        kind: AggregateKind::Enum { enum_id: *id, variant: *variant },
                        operands: ops,
                    },
                    span,
                )
            }
            (Type::Table(tid), Value::Table(tbl)) => {
                let elem_ty = self.module.table_types[tid.index()].elem_ty.clone();
                let (_, table_id) = self.ensure_table_type(elem_ty.clone());
                let len = tbl.dense_to_slot.len() as u32;
                let loc = bc.new_temp(ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(loc),
                    rvalue: Rvalue::TableNew {
                        table_id,
                        capacity: Operand::Const(ConstValue::U32(len)),
                    },
                    span,
                });
                let col_at = |col: &ColumnData, idx: usize| -> Value {
                    match col {
                        ColumnData::Unit(_) => Value::Unit,
                        ColumnData::Bool(v) => Value::Bool(v[idx]),
                        ColumnData::I32(v) => Value::I32(v[idx]),
                        ColumnData::I64(v) => Value::I64(v[idx]),
                        ColumnData::U32(v) => Value::U32(v[idx]),
                        ColumnData::U64(v) => Value::U64(v[idx]),
                        ColumnData::F32(v) => Value::F32(v[idx]),
                        ColumnData::F64(v) => Value::F64(v[idx]),
                        ColumnData::Vec2(v) => Value::Vec2(v[idx]),
                        ColumnData::Vec3(v) => Value::Vec3(v[idx]),
                        ColumnData::Vec4(v) => Value::Vec4(v[idx]),
                        ColumnData::Mat4(v) => Value::Mat4(v[idx]),
                        ColumnData::Generic(v) => v[idx].clone(),
                    }
        };
                for dense_idx in 0..tbl.dense_to_slot.len() {
                    let row_val = match &elem_ty {
                        Type::Struct(sid)
                            if tbl.columns.len() == self.module.structs[sid.index()].fields.len() =>
                        {
                            Value::Struct {
                                id: *sid,
                                fields: tbl.columns.iter().map(|c| col_at(c, dense_idx)).collect(),
                            }
                        }
                        _ => col_at(&tbl.columns[0], dense_idx),
        };
                    let row_op = self.materialize_vm_value(bc, &elem_ty, &row_val, span);
                    let _ = bc.value(
                        Type::Handle(table_id),
                        Rvalue::TableInsert { table: Place::local(loc), value: row_op },
                        span,
                    );
                }
                Operand::Move(Place::local(loc))
            }
            _ => {
                let src_span = SrcSpan::new(slime_diagnostics::FileId(span.file), span.start, span.end);
                self.diagnostics.push(crate::comptime_eval::comptime_error(
                    format!("cannot materialize comptime value of type `{ty:?}`"),
                    src_span,
                    self.comptime_trace.clone(),
                ));
                Operand::Const(ConstValue::Unit)
            }
        }
    }
}
