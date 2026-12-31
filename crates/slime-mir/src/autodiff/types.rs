//! Tangent/cotangent type mapping, shadow struct synthesis, and typed zero helpers.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{AggregateKind, ConstValue, Function, Module, Operand, Rvalue, Statement};
use crate::span::Span;
use crate::types::{BlockId, FieldDef, LocalId, StructDef, StructId, Type};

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

/// Cached tangent type mappings for a single differentiation run over a [`Module`].
#[derive(Clone, Debug, Default)]
pub struct TangentMap {
    /// Original struct ID -> shadow tangent struct layout (`None` if struct has zero diff fields).
    pub structs: BTreeMap<StructId, Option<TangentStructLayout>>,
}

impl TangentMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if `ty` contains any differentiable floating-point leaf.
    pub fn is_differentiable(&self, module: &Module, ty: &Type) -> bool {
        let mut visiting = BTreeSet::new();
        self.is_diff_inner(module, ty, &mut visiting)
    }

    fn is_diff_inner(&self, module: &Module, ty: &Type, visiting: &mut BTreeSet<StructId>) -> bool {
        match ty {
            Type::F32 | Type::F64 | Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => true,
            Type::Tuple(elems) => elems.iter().any(|e| self.is_diff_inner(module, e, visiting)),
            Type::Array(elem, _) => self.is_diff_inner(module, elem, visiting),
            Type::Ref { inner, .. } => self.is_diff_inner(module, inner, visiting),
            Type::Slice { elem, .. } => self.is_diff_inner(module, elem, visiting),
            Type::ColumnsView { elem_type, fields, .. } => {
                let Some(tt) = module.table_types.get(elem_type.index()) else {
                    return false;
                };
                let cols = module.soa_columns_for(&tt.elem_ty);
                fields.iter().any(|&fi| {
                    cols.get(fi as usize)
                        .is_some_and(|(_, ct)| self.is_diff_inner(module, ct, visiting))
                })
            }
            Type::Struct(sid) => {
                if !visiting.insert(*sid) {
                    return false;
                }
                let ok = module
                    .structs
                    .get(sid.index())
                    .is_some_and(|s| s.fields.iter().any(|f| self.is_diff_inner(module, &f.ty, visiting)));
                visiting.remove(sid);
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
            _ => false,
        }
    }

    /// Checks whether `ty` contains recursive structs or unsupported active enums.
    pub fn validate_diff_type(
        &self,
        module: &Module,
        ty: &Type,
        func_name: &str,
        span: Span,
    ) -> Result<(), AutodiffError> {
        let mut visiting = BTreeSet::new();
        self.validate_inner(module, ty, func_name, span, &mut visiting)
    }

    fn validate_inner(
        &self,
        module: &Module,
        ty: &Type,
        func_name: &str,
        span: Span,
        visiting: &mut BTreeSet<StructId>,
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
                        self.validate_inner(module, &field.ty, func_name, span, visiting)?;
                    }
                }
                visiting.remove(sid);
                Ok(())
            }
            Type::Enum(eid) => {
                if let Some(def) = module.enums.get(eid.index()) {
                    let has_float = def.variants.iter().any(|v| {
                        v.payload.iter().any(|p| self.is_differentiable(module, p))
                    });
                    if has_float {
                        return Err(AutodiffError::new(
                            "E_AD_UNSUPPORTED_TYPE",
                            format!("enum `{}` carrying differentiable payload is not supported", def.name),
                            func_name,
                            span,
                        ));
                    }
                }
                Ok(())
            }
            Type::Tuple(elems) => {
                for e in elems {
                    self.validate_inner(module, e, func_name, span, visiting)?;
                }
                Ok(())
            }
            Type::Array(elem, _) => self.validate_inner(module, elem, func_name, span, visiting),
            Type::Ref { inner, .. } => self.validate_inner(module, inner, func_name, span, visiting),
            Type::Slice { elem, .. } => self.validate_inner(module, elem, func_name, span, visiting),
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
        Type::Bool => Operand::Const(ConstValue::Bool(false)),
        Type::I32 => Operand::Const(ConstValue::I32(0)),
        Type::I64 => Operand::Const(ConstValue::I64(0)),
        Type::U32 => Operand::Const(ConstValue::U32(0)),
        Type::U64 => Operand::Const(ConstValue::U64(0)),
        _ => Operand::Const(ConstValue::Unit),
    }
}

/// Emits component-wise addition `lhs + rhs` for any tangent value type `ty` into `bb`.
pub fn emit_tangent_add(
    module: &Module,
    func: &mut Function,
    bb: BlockId,
    ty: &Type,
    lhs: Operand,
    rhs: Operand,
    span: Span,
) -> LocalId {
    use crate::ir::{BinOp, Place};
    let out = func.add_local("__ad_add", ty.clone(), true, span);
    match ty {
        Type::F32 | Type::F64 => {
            func.blocks[bb.index()].push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs, rhs },
                span,
            });
        }
        Type::Vec2 | Type::Vec3 | Type::Vec4 => {
            func.blocks[bb.index()].push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::BinaryOp { op: BinOp::VecAdd, lhs, rhs },
                span,
            });
        }
        Type::Mat4 => {
            let l_tmp = ensure_local(func, bb, lhs, ty, span);
            let r_tmp = ensure_local(func, bb, rhs, ty, span);
            let mut ops = Vec::with_capacity(16);
            for i in 0..16u32 {
                let idx = func.add_local("__ad_mi", Type::U32, false, span);
                func.blocks[bb.index()].push(Statement::Assign {
                    place: Place::local(idx),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(i))),
                    span,
                });
                let le = Operand::Copy(Place::local(l_tmp).index(idx));
                let re = Operand::Copy(Place::local(r_tmp).index(idx));
                let sum = func.add_local("__ad_madd", Type::F32, true, span);
                func.blocks[bb.index()].push(Statement::Assign {
                    place: Place::local(sum),
                    rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: le, rhs: re },
                    span,
                });
                ops.push(Operand::copy_local(sum));
            }
            func.blocks[bb.index()].push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Aggregate { kind: AggregateKind::Mat4, operands: ops },
                span,
            });
        }
        Type::Array(elem, n) => {
            let l_tmp = ensure_local(func, bb, lhs, ty, span);
            let r_tmp = ensure_local(func, bb, rhs, ty, span);
            let mut ops = Vec::with_capacity(*n as usize);
            for i in 0..*n {
                let idx = func.add_local("__ad_ai", Type::U32, false, span);
                func.blocks[bb.index()].push(Statement::Assign {
                    place: Place::local(idx),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(i))),
                    span,
                });
                let le = Operand::Copy(Place::local(l_tmp).index(idx));
                let re = Operand::Copy(Place::local(r_tmp).index(idx));
                let s = emit_tangent_add(module, func, bb, elem, le, re, span);
                ops.push(Operand::copy_local(s));
            }
            func.blocks[bb.index()].push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Array((**elem).clone()),
                    operands: ops,
                },
                span,
            });
        }
        Type::Tuple(elems) => {
            let l_tmp = ensure_local(func, bb, lhs, ty, span);
            let r_tmp = ensure_local(func, bb, rhs, ty, span);
            let mut ops = Vec::with_capacity(elems.len());
            for (i, ety) in elems.iter().enumerate() {
                let le = Operand::Copy(Place::local(l_tmp).field(i as u32));
                let re = Operand::Copy(Place::local(r_tmp).field(i as u32));
                let s = emit_tangent_add(module, func, bb, ety, le, re, span);
                ops.push(Operand::copy_local(s));
            }
            func.blocks[bb.index()].push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Aggregate { kind: AggregateKind::Tuple, operands: ops },
                span,
            });
        }
        Type::Struct(sid) => {
            let l_tmp = ensure_local(func, bb, lhs, ty, span);
            let r_tmp = ensure_local(func, bb, rhs, ty, span);
            let fields: Vec<Type> = module.structs[sid.index()]
                .fields
                .iter()
                .map(|f| f.ty.clone())
                .collect();
            let mut ops = Vec::with_capacity(fields.len());
            for (i, fty) in fields.iter().enumerate() {
                let le = Operand::Copy(Place::local(l_tmp).field(i as u32));
                let re = Operand::Copy(Place::local(r_tmp).field(i as u32));
                let s = emit_tangent_add(module, func, bb, fty, le, re, span);
                ops.push(Operand::copy_local(s));
            }
            func.blocks[bb.index()].push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(*sid), operands: ops },
                span,
            });
        }
        _ => {}
    }
    out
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
#[allow(clippy::too_many_arguments)]
pub fn emit_accum_into(
    module: &Module,
    func: &mut Function,
    bb: BlockId,
    dst: crate::ir::Place,
    ty: &Type,
    delta: Operand,
    is_zero: bool,
    span: Span,
) {
    if is_zero {
        func.blocks[bb.index()].push(Statement::Assign {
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
            func.blocks[bb.index()].push(Statement::Assign {
                place: dst,
                rvalue: Rvalue::BinaryOp { op, lhs, rhs: delta },
                span,
            });
            return;
        }
    }
    let sum = emit_tangent_add(module, func, bb, ty, Operand::Copy(dst.clone()), delta, span);
    func.blocks[bb.index()].push(Statement::Assign {
        place: dst,
        rvalue: Rvalue::Use(Operand::copy_local(sum)),
        span,
    });
}
