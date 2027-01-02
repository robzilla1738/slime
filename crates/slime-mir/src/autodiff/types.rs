//! Tangent/cotangent type mapping, shadow struct synthesis, and typed zero helpers.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{AggregateKind, ConstValue, Function, Module, Operand, Rvalue, Statement};
use crate::span::Span;
use crate::types::{BlockId, EnumDef, EnumId, FieldDef, LocalId, StructDef, StructId, Type, VariantDef};

use super::derivatives::EmitCtx;
use super::AutodiffError;

/// Maps an original struct's fields onto a synthesized `@copy` shadow struct containing
/// only differentiable fields (zero storage overhead for integer/bool metadata fields).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TangentStructLayout {
    pub primal_struct: StructId,
    pub tangent_struct: StructId,
    /// For each primal field index, `Some(tangent_field_index)` if differentiable.
    pub field_map: Vec<Option<u32>>,
    /// Tangent field types in order matching `tangent_struct.fields`.
    pub tangent_fields: Vec<Type>,
}

/// Maps an original enum's variants and payload fields onto a synthesized `@copy` shadow enum
/// containing only differentiable payload fields (non-diff variants become unit variants).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TangentEnumLayout {
    pub primal_enum: EnumId,
    pub tangent_enum: EnumId,
    /// For each variant, maps primal payload index -> `Some(tangent_payload_index)`.
    pub variant_field_maps: Vec<Vec<Option<u32>>>,
    /// Tangent payload field types per variant matching `tangent_enum.variants`.
    pub variant_fields: Vec<Vec<Type>>,
}

/// Cached tangent type mappings for a single differentiation run over a [`Module`].
#[derive(Clone, Debug, Default)]
pub struct TangentMap {
    /// Original struct ID -> shadow tangent struct layout (`None` if struct has zero diff fields).
    pub structs: BTreeMap<StructId, Option<TangentStructLayout>>,
    /// Original enum ID -> shadow tangent enum layout (`None` if enum has zero diff payloads).
    pub enums: BTreeMap<EnumId, Option<TangentEnumLayout>>,
}

impl TangentMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if `ty` contains any differentiable floating-point leaf.
    pub fn is_differentiable(&self, module: &Module, ty: &Type) -> bool {
        let mut visiting_structs = BTreeSet::new();
        let mut visiting_enums = BTreeSet::new();
        self.is_diff_inner(module, ty, &mut visiting_structs, &mut visiting_enums)
    }

    fn is_diff_inner(
        &self,
        module: &Module,
        ty: &Type,
        visiting: &mut BTreeSet<StructId>,
        visiting_enums: &mut BTreeSet<EnumId>,
    ) -> bool {
        match ty {
            Type::F32 | Type::F64 | Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => true,
            Type::Tuple(elems) => elems
                .iter()
                .any(|e| self.is_diff_inner(module, e, visiting, visiting_enums)),
            Type::Array(elem, _) => self.is_diff_inner(module, elem, visiting, visiting_enums),
            Type::Ref { inner, .. } => self.is_diff_inner(module, inner, visiting, visiting_enums),
            Type::Slice { elem, .. } => self.is_diff_inner(module, elem, visiting, visiting_enums),
            Type::ColumnsView { elem_type, fields, .. } => {
                let Some(tt) = module.table_types.get(elem_type.index()) else {
                    return false;
                };
                let cols = module.soa_columns_for(&tt.elem_ty);
                fields.iter().any(|&fi| {
                    cols.get(fi as usize).is_some_and(|(_, ct)| {
                        self.is_diff_inner(module, ct, visiting, visiting_enums)
                    })
                })
            }
            Type::Struct(sid) => {
                if !visiting.insert(*sid) {
                    return false;
                }
                let ok = module.structs.get(sid.index()).is_some_and(|s| {
                    s.fields
                        .iter()
                        .any(|f| self.is_diff_inner(module, &f.ty, visiting, visiting_enums))
                });
                visiting.remove(sid);
                ok
            }
            Type::Enum(eid) => {
                if !visiting_enums.insert(*eid) {
                    return false;
                }
                let ok = module.enums.get(eid.index()).is_some_and(|e| {
                    e.variants.iter().any(|v| {
                        v.payload
                            .iter()
                            .any(|p| self.is_diff_inner(module, p, visiting, visiting_enums))
                    })
                });
                visiting_enums.remove(eid);
                ok
            }
            _ => false,
        }
    }

    /// Returns `true` if `ty` is a pure value (not a borrow/slice/view/table/columns).
    pub fn is_value_diff_type(&self, module: &Module, ty: &Type) -> bool {
        match ty {
            Type::F32 | Type::F64 | Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => true,
            Type::Tuple(elems) => {
                self.is_differentiable(module, ty)
                    && elems.iter().all(|e| !e.is_scoped_borrow() && !matches!(e, Type::Table(_) | Type::Columns(_)))
            }
            Type::Array(elem, _) => self.is_value_diff_type(module, elem),
            Type::Struct(sid) => {
                let Some(def) = module.structs.get(sid.index()) else {
                    return false;
                };
                self.is_differentiable(module, ty)
                    && def.fields.iter().all(|f| !f.ty.is_scoped_borrow() && !matches!(f.ty, Type::Table(_) | Type::Columns(_)))
            }
            Type::Enum(eid) => {
                let Some(def) = module.enums.get(eid.index()) else {
                    return false;
                };
                self.is_differentiable(module, ty)
                    && def.variants.iter().all(|v| {
                        v.payload.iter().all(|p| {
                            !p.is_scoped_borrow() && !matches!(p, Type::Table(_) | Type::Columns(_))
                        })
                    })
            }
            _ => false,
        }
    }

    /// Checks whether `ty` contains recursive structs or recursive enums.
    pub fn validate_diff_type(
        &self,
        module: &Module,
        ty: &Type,
        func_name: &str,
        span: Span,
    ) -> Result<(), AutodiffError> {
        let mut visiting = BTreeSet::new();
        let mut visiting_enums = BTreeSet::new();
        self.validate_inner(module, ty, func_name, span, &mut visiting, &mut visiting_enums)
    }

    fn validate_inner(
        &self,
        module: &Module,
        ty: &Type,
        func_name: &str,
        span: Span,
        visiting: &mut BTreeSet<StructId>,
        visiting_enums: &mut BTreeSet<EnumId>,
    ) -> Result<(), AutodiffError> {
        match ty {
            Type::Struct(sid) => {
                if !visiting.insert(*sid) {
                    return Err(AutodiffError::new(
                        "E_AD_UNSUPPORTED_TYPE",
                        format!("recursive struct {:?} cannot be differentiated", sid),
                        func_name,
                        span,
                    ));
                }
                if let Some(def) = module.structs.get(sid.index()) {
                    for field in &def.fields {
                        self.validate_inner(module, &field.ty, func_name, span, visiting, visiting_enums)?;
                    }
                }
                visiting.remove(sid);
                Ok(())
            }
            Type::Enum(eid) => {
                if !visiting_enums.insert(*eid) {
                    return Err(AutodiffError::new(
                        "E_AD_UNSUPPORTED_TYPE",
                        format!("recursive enum {:?} cannot be differentiated", eid),
                        func_name,
                        span,
                    ));
                }
                if let Some(def) = module.enums.get(eid.index()) {
                    for v in &def.variants {
                        for p in &v.payload {
                            self.validate_inner(module, p, func_name, span, visiting, visiting_enums)?;
                        }
                    }
                }
                visiting_enums.remove(eid);
                Ok(())
            }
            Type::Tuple(elems) => {
                for e in elems {
                    self.validate_inner(module, e, func_name, span, visiting, visiting_enums)?;
                }
                Ok(())
            }
            Type::Array(elem, _) => self.validate_inner(module, elem, func_name, span, visiting, visiting_enums),
            Type::Ref { inner, .. } => self.validate_inner(module, inner, func_name, span, visiting, visiting_enums),
            Type::Slice { elem, .. } => self.validate_inner(module, elem, func_name, span, visiting, visiting_enums),
            _ => Ok(()),
        }
    }

    /// Computes (and synthesizes any shadow structs for) the tangent/cotangent type of `ty`.
    /// Returns `None` if `ty` has no differentiable floating-point leaves.
    pub fn tangent_type(&mut self, module: &mut Module, ty: &Type) -> Option<Type> {
        match ty {
            Type::F32 => Some(Type::F32),
            Type::F64 => Some(Type::F64),
            Type::Vec2 => Some(Type::Vec2),
            Type::Vec3 => Some(Type::Vec3),
            Type::Vec4 => Some(Type::Vec4),
            Type::Mat4 => Some(Type::Mat4),
            Type::Array(elem, n) => {
                let te = self.tangent_type(module, elem)?;
                Some(Type::Array(Box::new(te), *n))
            }
            Type::Tuple(elems) => {
                let mut mapped = Vec::new();
                for e in elems {
                    mapped.push(self.tangent_type(module, e)?);
                }
                if mapped.is_empty() {
                    None
                } else {
                    Some(Type::Tuple(mapped))
                }
            }
            Type::Ref { mutable, inner } => {
                let ti = self.tangent_type(module, inner)?;
                Some(Type::Ref {
                    mutable: *mutable,
                    inner: Box::new(ti),
                })
            }
            Type::Slice { mutable, elem } => {
                let te = self.tangent_type(module, elem)?;
                Some(Type::Slice {
                    mutable: *mutable,
                    elem: Box::new(te),
                })
            }
            Type::Struct(sid) => {
                if let Some(cached) = self.structs.get(sid) {
                    return cached.as_ref().map(|l| Type::Struct(l.tangent_struct));
                }
                let def = module.structs.get(sid.index())?.clone();
                let mut field_map = Vec::with_capacity(def.fields.len());
                let mut tangent_fields = Vec::new();
                let mut tangent_defs = Vec::new();
                for f in &def.fields {
                    if let Some(ft) = self.tangent_type(module, &f.ty) {
                        let idx = tangent_fields.len() as u32;
                        field_map.push(Some(idx));
                        tangent_fields.push(ft.clone());
                        tangent_defs.push(FieldDef {
                            name: format!("d_{}", f.name),
                            ty: ft,
                            span: f.span,
                            default_value: None,
                        });
                    } else {
                        field_map.push(None);
                    }
                }
                if tangent_defs.is_empty() {
                    self.structs.insert(*sid, None);
                    return None;
                }
                let base_name = format!("__ad_tan_{}_{}", def.name, sid.0);
                let tan_id = if let Some(existing) = module.structs.iter().find(|s| s.name == base_name) {
                    existing.id
                } else {
                    module.add_struct(StructDef {
                        id: StructId(0),
                        name: base_name,
                        fields: tangent_defs,
                        is_copy: true,
                        is_world: false,
                        span: def.span,
                    })
                };
                self.structs.insert(
                    *sid,
                    Some(TangentStructLayout {
                        primal_struct: *sid,
                        tangent_struct: tan_id,
                        field_map,
                        tangent_fields,
                    }),
                );
                Some(Type::Struct(tan_id))
            }
            Type::Enum(eid) => {
                if let Some(cached) = self.enums.get(eid) {
                    return cached.as_ref().map(|l| Type::Enum(l.tangent_enum));
                }
                let def = module.enums.get(eid.index())?.clone();
                let mut variant_field_maps = Vec::with_capacity(def.variants.len());
                let mut variant_fields = Vec::with_capacity(def.variants.len());
                let mut variant_defs = Vec::with_capacity(def.variants.len());
                let mut any_diff = false;
                for v in &def.variants {
                    let mut fmap = Vec::with_capacity(v.payload.len());
                    let mut tfields = Vec::new();
                    for p in &v.payload {
                        if let Some(pt) = self.tangent_type(module, p) {
                            fmap.push(Some(tfields.len() as u32));
                            tfields.push(pt);
                            any_diff = true;
                        } else {
                            fmap.push(None);
                        }
                    }
                    variant_field_maps.push(fmap);
                    variant_defs.push(VariantDef {
                        name: v.name.clone(),
                        payload: tfields.clone(),
                        span: v.span,
                    });
                    variant_fields.push(tfields);
                }
                if !any_diff {
                    self.enums.insert(*eid, None);
                    return None;
                }
                let base_name = format!("__ad_tan_enum_{}_{}", def.name, eid.0);
                let tan_id = if let Some(existing) = module.enums.iter().find(|e| e.name == base_name) {
                    existing.id
                } else {
                    module.add_enum(EnumDef {
                        id: EnumId(0),
                        name: base_name,
                        variants: variant_defs,
                        is_copy: true,
                        span: def.span,
                    })
                };
                self.enums.insert(
                    *eid,
                    Some(TangentEnumLayout {
                        primal_enum: *eid,
                        tangent_enum: tan_id,
                        variant_field_maps,
                        variant_fields,
                    }),
                );
                Some(Type::Enum(tan_id))
            }
            _ => None,
        }
    }

    /// Computes tangent types for tuple elements allowing mixed diff/non-diff fields.
    /// Returns `(tangent_tuple_ty, field_map)` if at least one element is differentiable.
    pub fn mixed_tuple_tangent(
        &mut self,
        module: &mut Module,
        elems: &[Type],
    ) -> Option<(Type, Vec<Option<u32>>)> {
        let mut field_map = Vec::with_capacity(elems.len());
        let mut tan_elems = Vec::new();
        for e in elems {
            if let Some(te) = self.tangent_type(module, e) {
                field_map.push(Some(tan_elems.len() as u32));
                tan_elems.push(te);
            } else {
                field_map.push(None);
            }
        }
        if tan_elems.is_empty() {
            return None;
        }
        let ty = if tan_elems.len() == 1 {
            tan_elems.remove(0)
        } else {
            Type::Tuple(tan_elems)
        };
        Some((ty, field_map))
    }

    /// Looks up the tangent type of a tuple (handling mixed diff/non-diff fields cleanly).
    pub fn value_tangent_type(&mut self, module: &mut Module, ty: &Type) -> Option<Type> {
        match ty {
            Type::Tuple(elems) => self.mixed_tuple_tangent(module, elems).map(|(t, _)| t),
            _ => self.tangent_type(module, ty),
        }
    }

    /// Maps a tuple element index onto its tangent projection (`None` = non-diff element).
    /// When only 1 element is differentiable, the tangent tuple collapses to that element directly.
    pub fn tuple_field_map(&self, module: &Module, elems: &[Type]) -> (Vec<Option<u32>>, usize) {
        let mut map = Vec::with_capacity(elems.len());
        let mut count = 0usize;
        for e in elems {
            if self.is_differentiable(module, e) {
                map.push(Some(count as u32));
                count += 1;
            } else {
                map.push(None);
            }
        }
        (map, count)
    }

    /// Read-only lookup of a previously synthesized tangent type (never mutates `Module`).
    pub fn value_tangent_type_ro(&self, _module: &Module, ty: &Type) -> Option<Type> {
        match ty {
            Type::F32 | Type::F64 | Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => {
                Some(ty.clone())
            }
            Type::Array(elem, n) => {
                Some(Type::Array(Box::new(self.value_tangent_type_ro(_module, elem)?), *n))
            }
            Type::Tuple(elems) => {
                let mut tan_elems = Vec::new();
                for e in elems {
                    if let Some(te) = self.value_tangent_type_ro(_module, e) {
                        tan_elems.push(te);
                    }
                }
                match tan_elems.len() {
                    0 => None,
                    1 => tan_elems.into_iter().next(),
                    _ => Some(Type::Tuple(tan_elems)),
                }
            }
            Type::Struct(sid) => self.struct_layout(*sid).map(|l| Type::Struct(l.tangent_struct)),
            Type::Enum(eid) => self.enum_layout(*eid).map(|l| Type::Enum(l.tangent_enum)),
            Type::Ref { mutable, inner } => Some(Type::Ref {
                mutable: *mutable,
                inner: Box::new(self.value_tangent_type_ro(_module, inner)?),
            }),
            Type::Slice { mutable, elem } => Some(Type::Slice {
                mutable: *mutable,
                elem: Box::new(self.value_tangent_type_ro(_module, elem)?),
            }),
            _ => None,
        }
    }

    /// Returns the synthesized struct layout for `sid`, if any field is differentiable.
    pub fn struct_layout(&self, sid: StructId) -> Option<&TangentStructLayout> {
        self.structs.get(&sid).and_then(|o| o.as_ref())
    }

    /// Returns the synthesized enum layout for `eid`, if any variant payload is differentiable.
    pub fn enum_layout(&self, eid: EnumId) -> Option<&TangentEnumLayout> {
        self.enums.get(&eid).and_then(|o| o.as_ref())
    }
}

/// Returns a constant zero for scalar/vec/mat types.
pub fn scalar_zero(ty: &Type) -> Option<ConstValue> {
    match ty {
        Type::F32 => Some(ConstValue::F32(0.0)),
        Type::F64 => Some(ConstValue::F64(0.0)),
        Type::Vec2 => Some(ConstValue::Vec2([0.0; 2])),
        Type::Vec3 => Some(ConstValue::Vec3([0.0; 3])),
        Type::Vec4 => Some(ConstValue::Vec4([0.0; 4])),
        Type::Mat4 => Some(ConstValue::Mat4([0.0; 16])),
        _ => None,
    }
}

/// Returns a constant `1.0` for `f32`/`f64`.
pub fn scalar_one(ty: &Type) -> Option<ConstValue> {
    match ty {
        Type::F32 => Some(ConstValue::F32(1.0)),
        Type::F64 => Some(ConstValue::F64(1.0)),
        _ => None,
    }
}

/// Returns the preferred zero variant index for `def` (first unit variant, else variant `0`).
pub fn enum_zero_variant(def: &EnumDef) -> u32 {
    def.variants
        .iter()
        .position(|v| v.payload.is_empty())
        .unwrap_or(0) as u32
}

/// Emits statements into `bb` that construct a zero value of tangent type `ty`.
pub fn emit_zero_value(
    module: &Module,
    func: &mut Function,
    bb: BlockId,
    ty: &Type,
    span: Span,
) -> Operand {
    if let Some(c) = scalar_zero(ty) {
        return Operand::Const(c);
    }
    match ty {
        Type::Array(elem, n) => {
            let mut ops = Vec::with_capacity(*n as usize);
            for _ in 0..*n {
                ops.push(emit_zero_value(module, func, bb, elem, span));
            }
            let tmp = func.add_local("__ad_zero", ty.clone(), true, span);
            func.blocks[bb.index()].push(Statement::Assign {
                place: crate::ir::Place::local(tmp),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Array((**elem).clone()),
                    operands: ops,
                },
                span,
            });
            Operand::copy_local(tmp)
        }
        Type::Tuple(elems) => {
            let ops: Vec<_> = elems
                .iter()
                .map(|e| emit_zero_value(module, func, bb, e, span))
                .collect();
            let tmp = func.add_local("__ad_zero", ty.clone(), true, span);
            func.blocks[bb.index()].push(Statement::Assign {
                place: crate::ir::Place::local(tmp),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Tuple,
                    operands: ops,
                },
                span,
            });
            Operand::copy_local(tmp)
        }
        Type::Struct(sid) => {
            let fields: Vec<Type> = module.structs[sid.index()]
                .fields
                .iter()
                .map(|f| f.ty.clone())
                .collect();
            let ops: Vec<_> = fields
                .iter()
                .map(|ft| emit_zero_value(module, func, bb, ft, span))
                .collect();
            let tmp = func.add_local("__ad_zero", ty.clone(), true, span);
            func.blocks[bb.index()].push(Statement::Assign {
                place: crate::ir::Place::local(tmp),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Struct(*sid),
                    operands: ops,
                },
                span,
            });
            Operand::copy_local(tmp)
        }
        Type::Enum(eid) => {
            let def = &module.enums[eid.index()];
            let z_var = enum_zero_variant(def);
            let payload: Vec<Type> = def.variants[z_var as usize].payload.clone();
            let ops: Vec<_> = payload
                .iter()
                .map(|pt| emit_zero_value(module, func, bb, pt, span))
                .collect();
            let tmp = func.add_local("__ad_zero", ty.clone(), true, span);
            func.blocks[bb.index()].push(Statement::Assign {
                place: crate::ir::Place::local(tmp),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Enum { enum_id: *eid, variant: z_var },
                    operands: ops,
                },
                span,
            });
            Operand::copy_local(tmp)
        }
        Type::Bool => Operand::Const(ConstValue::Bool(false)),
        Type::I32 => Operand::Const(ConstValue::I32(0)),
        Type::I64 => Operand::Const(ConstValue::I64(0)),
        Type::U32 => Operand::Const(ConstValue::U32(0)),
        Type::U64 => Operand::Const(ConstValue::U64(0)),
        _ => Operand::Const(ConstValue::Unit),
    }
}

/// Emits component-wise addition `lhs + rhs` for any tangent value type `ty` into `ctx`.
pub fn emit_tangent_add(
    module: &Module,
    ctx: &mut EmitCtx<'_>,
    ty: &Type,
    lhs: Operand,
    rhs: Operand,
    span: Span,
) -> LocalId {
    use crate::ir::{BinOp, Place, Terminator};
    let out = ctx.func.add_local("__ad_add", ty.clone(), true, span);
    match ty {
        Type::F32 | Type::F64 => {
            ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs, rhs },
                span,
            });
        }
        Type::Vec2 | Type::Vec3 | Type::Vec4 => {
            ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::BinaryOp { op: BinOp::VecAdd, lhs, rhs },
                span,
            });
        }
        Type::Mat4 => {
            let l_tmp = ensure_local(ctx.func, ctx.cur_bb, lhs, ty, span);
            let r_tmp = ensure_local(ctx.func, ctx.cur_bb, rhs, ty, span);
            let mut ops = Vec::with_capacity(16);
            for i in 0..16u32 {
                let idx = ctx.func.add_local("__ad_mi", Type::U32, false, span);
                ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                    place: Place::local(idx),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(i))),
                    span,
                });
                let le = Operand::Copy(Place::local(l_tmp).index(idx));
                let re = Operand::Copy(Place::local(r_tmp).index(idx));
                let sum = ctx.func.add_local("__ad_madd", Type::F32, true, span);
                ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                    place: Place::local(sum),
                    rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: le, rhs: re },
                    span,
                });
                ops.push(Operand::copy_local(sum));
            }
            ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Aggregate { kind: AggregateKind::Mat4, operands: ops },
                span,
            });
        }
        Type::Array(elem, n) => {
            let l_tmp = ensure_local(ctx.func, ctx.cur_bb, lhs, ty, span);
            let r_tmp = ensure_local(ctx.func, ctx.cur_bb, rhs, ty, span);
            let mut ops = Vec::with_capacity(*n as usize);
            for i in 0..*n {
                let idx = ctx.func.add_local("__ad_ai", Type::U32, false, span);
                ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                    place: Place::local(idx),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(i))),
                    span,
                });
                let le = Operand::Copy(Place::local(l_tmp).index(idx));
                let re = Operand::Copy(Place::local(r_tmp).index(idx));
                let s = emit_tangent_add(module, ctx, elem, le, re, span);
                ops.push(Operand::copy_local(s));
            }
            ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Array((**elem).clone()),
                    operands: ops,
                },
                span,
            });
        }
        Type::Tuple(elems) => {
            let l_tmp = ensure_local(ctx.func, ctx.cur_bb, lhs, ty, span);
            let r_tmp = ensure_local(ctx.func, ctx.cur_bb, rhs, ty, span);
            let mut ops = Vec::with_capacity(elems.len());
            for (i, ety) in elems.iter().enumerate() {
                let le = Operand::Copy(Place::local(l_tmp).field(i as u32));
                let re = Operand::Copy(Place::local(r_tmp).field(i as u32));
                let s = emit_tangent_add(module, ctx, ety, le, re, span);
                ops.push(Operand::copy_local(s));
            }
            ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Aggregate { kind: AggregateKind::Tuple, operands: ops },
                span,
            });
        }
        Type::Struct(sid) => {
            let l_tmp = ensure_local(ctx.func, ctx.cur_bb, lhs, ty, span);
            let r_tmp = ensure_local(ctx.func, ctx.cur_bb, rhs, ty, span);
            let fields: Vec<Type> = module.structs[sid.index()]
                .fields
                .iter()
                .map(|f| f.ty.clone())
                .collect();
            let mut ops = Vec::with_capacity(fields.len());
            for (i, fty) in fields.iter().enumerate() {
                let le = Operand::Copy(Place::local(l_tmp).field(i as u32));
                let re = Operand::Copy(Place::local(r_tmp).field(i as u32));
                let s = emit_tangent_add(module, ctx, fty, le, re, span);
                ops.push(Operand::copy_local(s));
            }
            ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(*sid), operands: ops },
                span,
            });
        }
        Type::Enum(eid) => {
            let l_tmp = ensure_local(ctx.func, ctx.cur_bb, lhs, ty, span);
            let r_tmp = ensure_local(ctx.func, ctx.cur_bb, rhs, ty, span);
            let def = module.enums[eid.index()].clone();
            let z_var = enum_zero_variant(&def);
            let l_tag = ctx.func.add_local("__ad_letag", Type::U32, true, span);
            let r_tag = ctx.func.add_local("__ad_retag", Type::U32, true, span);
            ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                place: Place::local(l_tag),
                rvalue: Rvalue::EnumTag(Place::local(l_tmp)),
                span,
            });
            ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                place: Place::local(r_tag),
                rvalue: Rvalue::EnumTag(Place::local(r_tmp)),
                span,
            });
            let same_tag = ctx.func.add_local("__ad_etsame", Type::Bool, true, span);
            ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                place: Place::local(same_tag),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::Eq,
                    lhs: Operand::copy_local(l_tag),
                    rhs: Operand::copy_local(r_tag),
                },
                span,
            });
            let same_bb = ctx.func.add_block();
            let diff_bb = ctx.func.add_block();
            let merge_bb = ctx.func.add_block();
            ctx.func.blocks[ctx.cur_bb.index()].set_term(Terminator::Branch {
                cond: Operand::copy_local(same_tag),
                then_block: same_bb,
                else_block: diff_bb,
                span,
            });
            // Same variant: add payload fields component-wise.
            let mut targets = Vec::with_capacity(def.variants.len());
            let mut otherwise = merge_bb;
            for (vi, vdef) in def.variants.iter().enumerate() {
                let vbb = ctx.func.add_block();
                let mut vctx = EmitCtx::new(ctx.func, vbb, span);
                let mut ops = Vec::with_capacity(vdef.payload.len());
                for (fi, fty) in vdef.payload.iter().enumerate() {
                    let le = Operand::Copy(Place::local(l_tmp).downcast(vi as u32).field(fi as u32));
                    let re = Operand::Copy(Place::local(r_tmp).downcast(vi as u32).field(fi as u32));
                    let s = emit_tangent_add(module, &mut vctx, fty, le, re, span);
                    ops.push(Operand::copy_local(s));
                }
                vctx.func.blocks[vctx.cur_bb.index()].push(Statement::Assign {
                    place: Place::local(out),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Enum { enum_id: *eid, variant: vi as u32 },
                        operands: ops,
                    },
                    span,
                });
                vctx.func.blocks[vctx.cur_bb.index()].set_term(Terminator::Goto(merge_bb));
                if vi + 1 == def.variants.len() {
                    otherwise = vbb;
                } else {
                    targets.push((vi as u64, vbb));
                }
            }
            if def.variants.len() == 1 {
                ctx.func.blocks[same_bb.index()].set_term(Terminator::Goto(otherwise));
            } else {
                ctx.func.blocks[same_bb.index()].set_term(Terminator::SwitchInt {
                    discr: Operand::copy_local(l_tag),
                    targets,
                    otherwise,
                    span,
                });
            }
            // Different variants: preserve the non-zero operand when one holds the zero variant.
            let l_is_zvar = ctx.func.add_local("__ad_elz", Type::Bool, true, span);
            ctx.func.blocks[diff_bb.index()].push(Statement::Assign {
                place: Place::local(l_is_zvar),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::Eq,
                    lhs: Operand::copy_local(l_tag),
                    rhs: Operand::Const(ConstValue::U32(z_var)),
                },
                span,
            });
            let take_r_bb = ctx.func.add_block();
            let take_l_bb = ctx.func.add_block();
            let z_payload = &def.variants[z_var as usize].payload;
            if z_payload.is_empty() {
                ctx.func.blocks[diff_bb.index()].set_term(Terminator::Branch {
                    cond: Operand::copy_local(l_is_zvar),
                    then_block: take_r_bb,
                    else_block: take_l_bb,
                    span,
                });
            } else {
                // Non-unit zero variant: recursively verify every payload field on `l` is zero.
                let chk_bb = ctx.func.add_block();
                ctx.func.blocks[diff_bb.index()].set_term(Terminator::Branch {
                    cond: Operand::copy_local(l_is_zvar),
                    then_block: chk_bb,
                    else_block: take_l_bb,
                    span,
                });
                let mut chk_ctx = EmitCtx::new(ctx.func, chk_bb, span);
                let all_zero = emit_bool_all_zero_fields(
                    module,
                    &mut chk_ctx,
                    &Place::local(l_tmp),
                    Some(z_var),
                    z_payload,
                    span,
                );
                let chk_end = chk_ctx.cur_bb;
                chk_ctx.func.blocks[chk_end.index()].set_term(Terminator::Branch {
                    cond: Operand::copy_local(all_zero),
                    then_block: take_r_bb,
                    else_block: take_l_bb,
                    span,
                });
            }
            ctx.func.blocks[take_r_bb.index()].push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Use(Operand::copy_local(r_tmp)),
                span,
            });
            ctx.func.blocks[take_r_bb.index()].set_term(Terminator::Goto(merge_bb));
            ctx.func.blocks[take_l_bb.index()].push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Use(Operand::copy_local(l_tmp)),
                span,
            });
            ctx.func.blocks[take_l_bb.index()].set_term(Terminator::Goto(merge_bb));
            ctx.cur_bb = merge_bb;
        }
        _ => {}
    }
    out
}

/// Emits a boolean local that is `true` iff every field of `place` (optionally downcast to `variant`)
/// is recursively zero. Returns `false` conservatively for any unsupported type so a non-zero
/// operand is never silently dropped.
fn emit_bool_all_zero_fields(
    module: &Module,
    ctx: &mut EmitCtx<'_>,
    base: &crate::ir::Place,
    variant: Option<u32>,
    field_tys: &[Type],
    span: Span,
) -> LocalId {
    use crate::ir::{BinOp, Place};
    let mut all_zero = ctx.func.add_local("__ad_ez", Type::Bool, true, span);
    ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
        place: Place::local(all_zero),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(true))),
        span,
    });
    for (fi, fty) in field_tys.iter().enumerate() {
        let fp = match variant {
            Some(v) => base.clone().downcast(v).field(fi as u32),
            None => base.clone().field(fi as u32),
        };
        let f_zero = emit_is_tangent_zero(module, ctx, fty, Operand::Copy(fp), span);
        let next_all = ctx.func.add_local("__ad_ez_and", Type::Bool, true, span);
        ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
            place: Place::local(next_all),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::And,
                lhs: Operand::copy_local(all_zero),
                rhs: Operand::copy_local(f_zero),
            },
            span,
        });
        all_zero = next_all;
    }
    all_zero
}

/// Emits a boolean local that is `true` iff tangent value `op` of type `ty` is identically zero.
/// Conservatively returns `false` for unknown/non-tangent types so non-zero gradients are preserved.
fn emit_is_tangent_zero(
    module: &Module,
    ctx: &mut EmitCtx<'_>,
    ty: &Type,
    op: Operand,
    span: Span,
) -> LocalId {
    use crate::ir::{BinOp, Place, Terminator};
    let emit_bool = |ctx: &mut EmitCtx<'_>, b: bool| {
        let out = ctx.func.add_local("__ad_iz", Type::Bool, true, span);
        ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(b))),
            span,
        });
        out
    };
    let emit_f_eq_zero = |ctx: &mut EmitCtx<'_>, lhs: Operand, z: ConstValue| {
        let out = ctx.func.add_local("__ad_fz", Type::Bool, true, span);
        ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs,
                rhs: Operand::Const(z),
            },
            span,
        });
        out
    };
    match ty {
        Type::F32 => emit_f_eq_zero(ctx, op, ConstValue::F32(0.0)),
        Type::F64 => emit_f_eq_zero(ctx, op, ConstValue::F64(0.0)),
        Type::Vec2 | Type::Vec3 | Type::Vec4 => {
            let n = match ty {
                Type::Vec2 => 2,
                Type::Vec3 => 3,
                _ => 4,
            };
            let tmp = ensure_local(ctx.func, ctx.cur_bb, op, ty, span);
            let mut all_zero = emit_bool(ctx, true);
            for i in 0..n {
                let cz = emit_f_eq_zero(
                    ctx,
                    Operand::Copy(Place::local(tmp).field(i)),
                    ConstValue::F32(0.0),
                );
                let next = ctx.func.add_local("__ad_vz", Type::Bool, true, span);
                ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                    place: Place::local(next),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::And,
                        lhs: Operand::copy_local(all_zero),
                        rhs: Operand::copy_local(cz),
                    },
                    span,
                });
                all_zero = next;
            }
            all_zero
        }
        Type::Mat4 => {
            let tmp = ensure_local(ctx.func, ctx.cur_bb, op, ty, span);
            let mut all_zero = emit_bool(ctx, true);
            for i in 0..16u32 {
                let idx = ctx.func.add_local("__ad_mzi", Type::U32, false, span);
                ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                    place: Place::local(idx),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(i))),
                    span,
                });
                let cz = emit_f_eq_zero(
                    ctx,
                    Operand::Copy(Place::local(tmp).index(idx)),
                    ConstValue::F32(0.0),
                );
                let next = ctx.func.add_local("__ad_mz", Type::Bool, true, span);
                ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                    place: Place::local(next),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::And,
                        lhs: Operand::copy_local(all_zero),
                        rhs: Operand::copy_local(cz),
                    },
                    span,
                });
                all_zero = next;
            }
            all_zero
        }
        Type::Array(elem, n) => {
            let tmp = ensure_local(ctx.func, ctx.cur_bb, op, ty, span);
            let mut all_zero = emit_bool(ctx, true);
            for i in 0..*n {
                let idx = ctx.func.add_local("__ad_azi", Type::U32, false, span);
                ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                    place: Place::local(idx),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(i))),
                    span,
                });
                let ez = emit_is_tangent_zero(
                    module,
                    ctx,
                    elem,
                    Operand::Copy(Place::local(tmp).index(idx)),
                    span,
                );
                let next = ctx.func.add_local("__ad_az", Type::Bool, true, span);
                ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                    place: Place::local(next),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::And,
                        lhs: Operand::copy_local(all_zero),
                        rhs: Operand::copy_local(ez),
                    },
                    span,
                });
                all_zero = next;
            }
            all_zero
        }
        Type::Tuple(elems) => {
            let tmp = ensure_local(ctx.func, ctx.cur_bb, op, ty, span);
            emit_bool_all_zero_fields(module, ctx, &Place::local(tmp), None, elems, span)
        }
        Type::Struct(sid) => {
            let Some(def) = module.structs.get(sid.index()) else {
                return emit_bool(ctx, false);
            };
            let ftys: Vec<Type> = def.fields.iter().map(|f| f.ty.clone()).collect();
            let tmp = ensure_local(ctx.func, ctx.cur_bb, op, ty, span);
            emit_bool_all_zero_fields(module, ctx, &Place::local(tmp), None, &ftys, span)
        }
        Type::Enum(eid) => {
            let Some(def) = module.enums.get(eid.index()).cloned() else {
                return emit_bool(ctx, false);
            };
            let z_var = enum_zero_variant(&def);
            let tmp = ensure_local(ctx.func, ctx.cur_bb, op, ty, span);
            let tag = ctx.func.add_local("__ad_eztag", Type::U32, true, span);
            ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                place: Place::local(tag),
                rvalue: Rvalue::EnumTag(Place::local(tmp)),
                span,
            });
            let is_zvar = ctx.func.add_local("__ad_ezv", Type::Bool, true, span);
            ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                place: Place::local(is_zvar),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::Eq,
                    lhs: Operand::copy_local(tag),
                    rhs: Operand::Const(ConstValue::U32(z_var)),
                },
                span,
            });
            let z_payload = &def.variants[z_var as usize].payload;
            if z_payload.is_empty() {
                return is_zvar;
            }
            let out = ctx.func.add_local("__ad_ezo", Type::Bool, true, span);
            let then_bb = ctx.func.add_block();
            let else_bb = ctx.func.add_block();
            let merge_bb = ctx.func.add_block();
            ctx.func.blocks[ctx.cur_bb.index()].set_term(Terminator::Branch {
                cond: Operand::copy_local(is_zvar),
                then_block: then_bb,
                else_block: else_bb,
                span,
            });
            let mut tctx = EmitCtx::new(ctx.func, then_bb, span);
            let pz = emit_bool_all_zero_fields(
                module,
                &mut tctx,
                &Place::local(tmp),
                Some(z_var),
                z_payload,
                span,
            );
            let t_end = tctx.cur_bb;
            tctx.func.blocks[t_end.index()].push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Use(Operand::copy_local(pz)),
                span,
            });
            tctx.func.blocks[t_end.index()].set_term(Terminator::Goto(merge_bb));
            ctx.func.blocks[else_bb.index()].push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(false))),
                span,
            });
            ctx.func.blocks[else_bb.index()].set_term(Terminator::Goto(merge_bb));
            ctx.cur_bb = merge_bb;
            out
        }
        _ => emit_bool(ctx, false),
    }
}

/// Ensures `op` is stored in a plain local (without redundant copy when already a plain local).
pub fn ensure_local(
    func: &mut Function,
    bb: BlockId,
    op: Operand,
    ty: &Type,
    span: Span,
) -> LocalId {
    match &op {
        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => p.local,
        _ => {
            let l = func.add_local("__ad_tmp", ty.clone(), true, span);
            func.blocks[bb.index()].push(Statement::Assign {
                place: crate::ir::Place::local(l),
                rvalue: Rvalue::Use(op),
                span,
            });
            l
        }
    }
}

/// Accumulates `delta` into mutable place `dst` (`dst += delta`, or `dst = delta` when `is_zero`).
/// Handles enum `Downcast(v)` places soundly by checking `EnumTag` first (initializing variant `v`
/// when the enum adjoint currently holds a different variant such as zero-init variant 0) and
/// advances `ctx.cur_bb` to the merge block.
#[allow(clippy::too_many_arguments)]
pub fn emit_accum_into(
    module: &Module,
    ctx: &mut EmitCtx<'_>,
    dst: crate::ir::Place,
    ty: &Type,
    delta: Operand,
    is_zero: bool,
    span: Span,
) {
    if let Some(dc_pos) = dst.projections.iter().position(|p| matches!(p, crate::ir::Projection::Downcast(_))) {
        use crate::ir::{BinOp, Place, Projection, Terminator};
        let Projection::Downcast(variant) = dst.projections[dc_pos] else { unreachable!() };
        let enum_place = Place {
            local: dst.local,
            projections: dst.projections[..dc_pos].to_vec(),
        };
        let enum_ty = crate::passes::verify::place_type(module, ctx.func, &enum_place)
            .map(|(t, _)| t)
            .unwrap_or(Type::Unit);
        if let Type::Enum(eid) = enum_ty {
            let tag = ctx.func.add_local("__ad_etag", Type::U32, true, span);
            ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                place: Place::local(tag),
                rvalue: Rvalue::EnumTag(enum_place.clone()),
                span,
            });
            let matches_tag = ctx.func.add_local("__ad_etok", Type::Bool, true, span);
            ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                place: Place::local(matches_tag),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::Eq,
                    lhs: Operand::copy_local(tag),
                    rhs: Operand::Const(ConstValue::U32(variant)),
                },
                span,
            });
            let then_bb = ctx.func.add_block();
            let else_bb = ctx.func.add_block();
            let merge_bb = ctx.func.add_block();
            ctx.func.blocks[ctx.cur_bb.index()].set_term(Terminator::Branch {
                cond: Operand::copy_local(matches_tag),
                then_block: then_bb,
                else_block: else_bb,
                span,
            });
            // Same variant: accumulate directly into the downcast field.
            let mut tctx = EmitCtx::new(ctx.func, then_bb, span);
            let sum = emit_tangent_add(module, &mut tctx, ty, Operand::Copy(dst.clone()), delta.clone(), span);
            let t_end = tctx.cur_bb;
            tctx.func.blocks[t_end.index()].push(Statement::Assign {
                place: dst.clone(),
                rvalue: Rvalue::Use(Operand::copy_local(sum)),
                span,
            });
            tctx.func.blocks[t_end.index()].set_term(Terminator::Goto(merge_bb));
            // Different variant (e.g., freshly zeroed unit variant): initialize variant `variant`.
            let field_idx = dst.projections.get(dc_pos + 1).and_then(|p| match p {
                Projection::Field(fi) => Some(*fi as usize),
                _ => None,
            });
            let payload_tys = module.enums[eid.index()].variants[variant as usize].payload.clone();
            let mut ops = Vec::with_capacity(payload_tys.len());
            for (i, pt) in payload_tys.iter().enumerate() {
                if Some(i) == field_idx && dst.projections.len() == dc_pos + 2 {
                    ops.push(delta.clone());
                } else {
                    ops.push(emit_zero_value(module, ctx.func, else_bb, pt, span));
                }
            }
            ctx.func.blocks[else_bb.index()].push(Statement::Assign {
                place: enum_place,
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Enum { enum_id: eid, variant },
                    operands: ops,
                },
                span,
            });
            let mut e_end = else_bb;
            if dst.projections.len() > dc_pos + 2 {
                let mut ectx = EmitCtx::new(ctx.func, else_bb, span);
                let sum2 = emit_tangent_add(module, &mut ectx, ty, Operand::Copy(dst.clone()), delta, span);
                e_end = ectx.cur_bb;
                ectx.func.blocks[e_end.index()].push(Statement::Assign {
                    place: dst,
                    rvalue: Rvalue::Use(Operand::copy_local(sum2)),
                    span,
                });
            }
            ctx.func.blocks[e_end.index()].set_term(Terminator::Goto(merge_bb));
            ctx.cur_bb = merge_bb;
            return;
        }
    }
    if is_zero {
        ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
            place: dst,
            rvalue: Rvalue::Use(delta),
            span,
        });
        return;
    }
    if dst.is_plain_local() {
        let op = match ty {
            Type::F32 | Type::F64 => Some(crate::ir::BinOp::FAdd),
            Type::Vec2 | Type::Vec3 | Type::Vec4 => Some(crate::ir::BinOp::VecAdd),
            _ => None,
        };
        if let Some(op) = op {
            let lhs = Operand::Copy(dst.clone());
            ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
                place: dst,
                rvalue: Rvalue::BinaryOp { op, lhs, rhs: delta },
                span,
            });
            return;
        }
    }
    let sum = emit_tangent_add(module, ctx, ty, Operand::Copy(dst.clone()), delta, span);
    ctx.func.blocks[ctx.cur_bb.index()].push(Statement::Assign {
        place: dst,
        rvalue: Rvalue::Use(Operand::copy_local(sum)),
        span,
    });
}
