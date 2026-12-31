//! Rvalue, operand, place, operator, and cast lowering for `MirGpuLowerer`.

use slime_gpu::{
    GpuBinaryOp, GpuExpr, GpuLiteral, GpuMathFn, GpuPlace, GpuPlaceProj, GpuPlaceRoot, GpuScalar,
    GpuStmt, GpuUnaryOp, GpuVecSize,
};
use slime_mir::{
    AggregateKind, BinOp, CastKind, ConstValue, Operand, Place, Projection, Rvalue,
    Span as MirSpan, Type, UnOp,
};

use super::emulate64::u64_lit;
use super::{FnLowerState, MirGpuLowerer};

impl<'a> MirGpuLowerer<'a> {
    pub(super) fn lower_rvalue(
        &mut self,
        mfn: &slime_mir::Function,
        rvalue: &Rvalue,
        state: &mut FnLowerState,
        span: MirSpan,
        out: &mut Vec<GpuStmt>,
    ) -> Option<GpuExpr> {
        match rvalue {
            Rvalue::Use(op) => {
                let ty = self.operand_type(mfn, op);
                self.lower_type(&ty)?;
                Some(self.lower_operand(mfn, op, state, span, out))
            }
            Rvalue::BinaryOp { op, lhs, rhs } => {
                let lty = self.operand_type(mfn, lhs);
                let rty = self.operand_type(mfn, rhs);
                let lv = self.lower_operand(mfn, lhs, state, span, out);
                let rv = self.lower_operand(mfn, rhs, state, span, out);
                Some(self.lower_binop(*op, &lty, &rty, lv, rv, state, out))
            }
            Rvalue::UnaryOp { op, operand } => {
                let ty = self.operand_type(mfn, operand);
                let v = self.lower_operand(mfn, operand, state, span, out);
                Some(self.lower_unop(*op, &ty, v))
            }
            Rvalue::Cast { kind, operand } => {
                let v = self.lower_operand(mfn, operand, state, span, out);
                Some(self.lower_cast(*kind, v))
            }
            Rvalue::Aggregate { kind, operands } => {
                self.lower_aggregate(mfn, kind, operands, state, span, out)
            }
            Rvalue::EnumTag(place) => {
                let base = self.lower_place_expr(mfn, place, state, span, out);
                Some(GpuExpr::Field {
                    base: Box::new(base),
                    index: 0,
                })
            }
            Rvalue::Len(place) => match self.place_type(mfn, place) {
                Type::Array(_, n) => Some(GpuExpr::VectorCompose {
                    size: GpuVecSize::Bi,
                    scalar: GpuScalar::U32,
                    args: vec![
                        GpuExpr::Literal(GpuLiteral::U32(n)),
                        GpuExpr::Literal(GpuLiteral::U32(0)),
                    ],
                }),
                _ => {
                    self.fail(
                        span,
                        &mfn.name,
                        "unsized_slice",
                        "runtime slice length requires slice buffer metadata (missing feature: unsized_slice)",
                    );
                    None
                }
            },
            Rvalue::ReadGlobal(gid) => {
                let g = self.mir.globals.get(gid.index())?;
                self.lower_const(&g.init, &g.ty)
            }
            _ => {
                self.fail(
                    span,
                    &mfn.name,
                    "host_operation",
                    format!("unsupported GPU rvalue {rvalue:?} (missing feature: host_operation)"),
                );
                None
            }
        }
    }

    fn lower_aggregate(
        &mut self,
        mfn: &slime_mir::Function,
        kind: &AggregateKind,
        operands: &[Operand],
        state: &mut FnLowerState,
        span: MirSpan,
        out: &mut Vec<GpuStmt>,
    ) -> Option<GpuExpr> {
        match kind {
            AggregateKind::Struct(sid) => {
                let map = self.ensure_struct(*sid)?;
                let mut args = Vec::new();
                for (i, op) in operands.iter().enumerate() {
                    if map.fields.get(i).copied().flatten().is_some() {
                        args.push(self.lower_operand(mfn, op, state, span, out));
                    }
                }
                Some(GpuExpr::StructCompose {
                    struct_id: map.gid,
                    args,
                })
            }
            AggregateKind::Enum { enum_id, variant } => {
                let map = self.ensure_enum(*enum_id)?;
                let fields = &self.module.structs[map.gid.0 as usize].fields;
                let mut args: Vec<GpuExpr> =
                    fields.iter().map(|f| self.zero_for_gpu_type(&f.ty)).collect();
                args[0] = GpuExpr::Literal(GpuLiteral::U32(*variant));
                if let Some(pmap) = map.variants.get(*variant as usize) {
                    for (pi, op) in operands.iter().enumerate() {
                        if let Some(Some(gidx)) = pmap.get(pi) {
                            args[*gidx as usize] = self.lower_operand(mfn, op, state, span, out);
                        }
                    }
                }
                Some(GpuExpr::StructCompose {
                    struct_id: map.gid,
                    args,
                })
            }
            AggregateKind::Tuple => {
                let tys: Vec<Type> = operands.iter().map(|o| self.operand_type(mfn, o)).collect();
                let map = self.ensure_tuple(&tys)?;
                let mut args = Vec::new();
                for (i, op) in operands.iter().enumerate() {
                    if map.fields.get(i).copied().flatten().is_some() {
                        args.push(self.lower_operand(mfn, op, state, span, out));
                    }
                }
                Some(GpuExpr::StructCompose {
                    struct_id: map.gid,
                    args,
                })
            }
            AggregateKind::Array(elem_ty) => {
                let et = self.lower_type(elem_ty)?;
                let args = operands
                    .iter()
                    .map(|o| self.lower_operand(mfn, o, state, span, out))
                    .collect();
                Some(GpuExpr::ArrayCompose { elem: et, args })
            }
            AggregateKind::Vec2 | AggregateKind::Vec3 | AggregateKind::Vec4 => {
                let size = match kind {
                    AggregateKind::Vec2 => GpuVecSize::Bi,
                    AggregateKind::Vec3 => GpuVecSize::Tri,
                    _ => GpuVecSize::Quad,
                };
                let args = operands
                    .iter()
                    .map(|o| self.lower_operand(mfn, o, state, span, out))
                    .collect();
                Some(GpuExpr::VectorCompose {
                    size,
                    scalar: GpuScalar::F32,
                    args,
                })
            }
            AggregateKind::Mat4 => {
                let cols = if operands.len() == 4 {
                    operands
                        .iter()
                        .map(|o| self.lower_operand(mfn, o, state, span, out))
                        .collect()
                } else {
                    let mut c = Vec::with_capacity(4);
                    for col in 0..4 {
                        let args = (0..4)
                            .map(|row| {
                                self.lower_operand(mfn, &operands[col * 4 + row], state, span, out)
                            })
                            .collect();
                        c.push(GpuExpr::VectorCompose {
                            size: GpuVecSize::Quad,
                            scalar: GpuScalar::F32,
                            args,
                        });
                    }
                    c
                };
                Some(GpuExpr::MatrixCompose {
                    cols: GpuVecSize::Quad,
                    rows: GpuVecSize::Quad,
                    columns: cols,
                })
            }
        }
    }

    pub(super) fn lower_operand(
        &mut self,
        mfn: &slime_mir::Function,
        op: &Operand,
        state: &mut FnLowerState,
        span: MirSpan,
        out: &mut Vec<GpuStmt>,
    ) -> GpuExpr {
        match op {
            Operand::Const(cv) => {
                let ty = self.operand_type(mfn, op);
                self.lower_const(cv, &ty)
                    .unwrap_or(GpuExpr::Literal(GpuLiteral::U32(0)))
            }
            Operand::Copy(p) | Operand::Move(p) => self.lower_place_expr(mfn, p, state, span, out),
            Operand::FuncRef(_) => GpuExpr::Literal(GpuLiteral::U32(0)),
        }
    }

    fn lower_const(&mut self, cv: &ConstValue, _ty: &Type) -> Option<GpuExpr> {
        Some(match cv {
            ConstValue::Unit => return None,
            ConstValue::Bool(b) => GpuExpr::Literal(GpuLiteral::Bool(*b)),
            ConstValue::I32(v) => GpuExpr::Literal(GpuLiteral::I32(*v)),
            ConstValue::U32(v) => GpuExpr::Literal(GpuLiteral::U32(*v)),
            ConstValue::F32(v) => GpuExpr::Literal(GpuLiteral::F32(*v)),
            ConstValue::I64(v) => u64_lit(*v as u64),
            ConstValue::U64(v) => u64_lit(*v),
            ConstValue::F64(v) => u64_lit(v.to_bits()),
            ConstValue::Vec2(v) => GpuExpr::VectorCompose {
                size: GpuVecSize::Bi,
                scalar: GpuScalar::F32,
                args: v.iter().map(|&f| GpuExpr::Literal(GpuLiteral::F32(f))).collect(),
            },
            ConstValue::Vec3(v) => GpuExpr::VectorCompose {
                size: GpuVecSize::Tri,
                scalar: GpuScalar::F32,
                args: v.iter().map(|&f| GpuExpr::Literal(GpuLiteral::F32(f))).collect(),
            },
            ConstValue::Vec4(v) => GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: v.iter().map(|&f| GpuExpr::Literal(GpuLiteral::F32(f))).collect(),
            },
            ConstValue::Mat4(m) => GpuExpr::MatrixCompose {
                cols: GpuVecSize::Quad,
                rows: GpuVecSize::Quad,
                columns: (0..4)
                    .map(|c| GpuExpr::VectorCompose {
                        size: GpuVecSize::Quad,
                        scalar: GpuScalar::F32,
                        args: (0..4)
                            .map(|r| GpuExpr::Literal(GpuLiteral::F32(m[c * 4 + r])))
                            .collect(),
                    })
                    .collect(),
            },
        })
    }

    pub(super) fn lower_place(
        &mut self,
        mfn: &slime_mir::Function,
        place: &Place,
        state: &mut FnLowerState,
        span: MirSpan,
        out: &mut Vec<GpuStmt>,
    ) -> Option<GpuPlace> {
        let root = if let Some(&pi) = state.mut_param_refs.get(&place.local) {
            GpuPlaceRoot::Param(pi)
        } else if let Some(&li) = state.local_map.get(&place.local) {
            GpuPlaceRoot::Local(li)
        } else if let Some(&pi) = state.param_map.get(&place.local) {
            GpuPlaceRoot::Param(pi)
        } else {
            return None;
        };
        let mut cur_ty = mfn.locals.get(place.local.index())?.ty.clone();
        let mut projs = Vec::new();
        let mut active_variant: Option<u32> = None;
        for proj in &place.projections {
            match proj {
                Projection::Deref => {
                    if let Type::Ref { inner, .. } = cur_ty {
                        cur_ty = *inner;
                    }
                }
                Projection::Downcast(v) => {
                    active_variant = Some(*v);
                }
                Projection::Field(fi) => {
                    if let Type::Ref { inner, .. } = cur_ty {
                        cur_ty = *inner;
                    }
                    match cur_ty.clone() {
                        Type::Struct(sid) => {
                            let map = self.ensure_struct(sid)?;
                            let gidx = map.fields.get(*fi as usize).copied().flatten()?;
                            projs.push(GpuPlaceProj::Field(gidx));
                            cur_ty = self.mir.structs[sid.index()].fields[*fi as usize].ty.clone();
                        }
                        Type::Enum(eid) => {
                            let vi = active_variant.take().unwrap_or(0);
                            let map = self.ensure_enum(eid)?;
                            let gidx = map
                                .variants
                                .get(vi as usize)?
                                .get(*fi as usize)
                                .copied()
                                .flatten()?;
                            projs.push(GpuPlaceProj::Field(gidx));
                            cur_ty = self.mir.enums[eid.index()].variants[vi as usize].payload
                                [*fi as usize]
                                .clone();
                        }
                        Type::Tuple(elems) => {
                            let map = self.ensure_tuple(&elems)?;
                            let gidx = map.fields.get(*fi as usize).copied().flatten()?;
                            projs.push(GpuPlaceProj::Field(gidx));
                            cur_ty = elems[*fi as usize].clone();
                        }
                        Type::Vec2 | Type::Vec3 | Type::Vec4 => {
                            projs.push(GpuPlaceProj::Field(*fi));
                            cur_ty = Type::F32;
                        }
                        _ => return None,
                    }
                }
                Projection::Index(idx_local) => {
                    if let Type::Ref { inner, .. } = cur_ty {
                        cur_ty = *inner;
                    }
                    let idx_e = self.lower_operand(
                        mfn,
                        &Operand::Copy(Place::local(*idx_local)),
                        state,
                        span,
                        out,
                    );
                    let idx_u32 = if matches!(mfn.locals[idx_local.index()].ty, Type::U64 | Type::I64)
                    {
                        GpuExpr::Swizzle {
                            base: Box::new(idx_e),
                            components: vec![0],
                        }
                    } else {
                        idx_e
                    };
                    projs.push(GpuPlaceProj::Index(idx_u32));
                    if let Type::Array(elem, _) = cur_ty {
                        cur_ty = *elem;
                    }
                }
            }
        }
        Some(GpuPlace {
            root,
            projections: projs,
        })
    }

    pub(super) fn lower_place_expr(
        &mut self,
        mfn: &slime_mir::Function,
        place: &Place,
        state: &mut FnLowerState,
        span: MirSpan,
        out: &mut Vec<GpuStmt>,
    ) -> GpuExpr {
        let Some(gp) = self.lower_place(mfn, place, state, span, out) else {
            return GpuExpr::Literal(GpuLiteral::U32(0));
        };
        let mut e = match gp.root {
            GpuPlaceRoot::Param(i) => GpuExpr::Param(i),
            GpuPlaceRoot::Local(i) => GpuExpr::Local(i),
            GpuPlaceRoot::Global(g) => GpuExpr::Global(g),
        };
        let mut cur_ty = mfn
            .locals
            .get(place.local.index())
            .map_or(Type::Unit, |l| l.ty.clone());
        let mut proj_iter = gp.projections.into_iter();
        let mut active_variant: Option<usize> = None;
        for proj in &place.projections {
            match proj {
                Projection::Deref => {
                    if let Type::Ref { inner, .. } = cur_ty {
                        cur_ty = *inner;
                    }
                    active_variant = None;
                }
                Projection::Downcast(vi) => {
                    active_variant = Some(*vi as usize);
                }
                Projection::Field(orig_fi) => {
                    if let Type::Ref { inner, .. } = cur_ty {
                        cur_ty = *inner;
                    }
                    if let Some(GpuPlaceProj::Field(fi)) = proj_iter.next() {
                        if matches!(cur_ty, Type::Vec2 | Type::Vec3 | Type::Vec4) {
                            e = GpuExpr::Swizzle {
                                base: Box::new(e),
                                components: vec![fi as u8],
                            };
                            cur_ty = Type::F32;
                        } else {
                            e = GpuExpr::Field {
                                base: Box::new(e),
                                index: fi,
                            };
                            cur_ty = match (&cur_ty, active_variant.take()) {
                                (Type::Struct(sid), _) => self
                                    .mir
                                    .structs
                                    .get(sid.index())
                                    .and_then(|s| s.fields.get(*orig_fi as usize))
                                    .map_or(Type::Unit, |f| f.ty.clone()),
                                (Type::Tuple(elems), _) => {
                                    elems.get(*orig_fi as usize).cloned().unwrap_or(Type::Unit)
                                }
                                (Type::Enum(eid), Some(vi)) => self
                                    .mir
                                    .enums
                                    .get(eid.index())
                                    .and_then(|ed| ed.variants.get(vi))
                                    .and_then(|v| v.payload.get(*orig_fi as usize))
                                    .cloned()
                                    .unwrap_or(Type::Unit),
                                _ => Type::Unit,
                            };
                        }
                    }
                    active_variant = None;
                }
                Projection::Index(_) => {
                    if let Type::Ref { inner, .. } = cur_ty {
                        cur_ty = *inner;
                    }
                    if let Some(GpuPlaceProj::Index(idx)) = proj_iter.next() {
                        e = GpuExpr::Index {
                            base: Box::new(e),
                            index: Box::new(idx),
                        };
                        cur_ty = match cur_ty {
                            Type::Array(elem, _) => *elem,
                            _ => Type::Unit,
                        };
                    }
                    active_variant = None;
                }
            }
        }
        e
    }

    pub(super) fn operand_type(&self, mfn: &slime_mir::Function, op: &Operand) -> Type {
        match op {
            Operand::Const(cv) => match cv {
                ConstValue::Unit => Type::Unit,
                ConstValue::Bool(_) => Type::Bool,
                ConstValue::I32(_) => Type::I32,
                ConstValue::I64(_) => Type::I64,
                ConstValue::U32(_) => Type::U32,
                ConstValue::U64(_) => Type::U64,
                ConstValue::F32(_) => Type::F32,
                ConstValue::F64(_) => Type::F64,
                ConstValue::Vec2(_) => Type::Vec2,
                ConstValue::Vec3(_) => Type::Vec3,
                ConstValue::Vec4(_) => Type::Vec4,
                ConstValue::Mat4(_) => Type::Mat4,
            },
            Operand::Copy(p) | Operand::Move(p) => self.place_type(mfn, p),
            Operand::FuncRef(_) => Type::Unit,
        }
    }

    pub(super) fn place_type(&self, mfn: &slime_mir::Function, place: &Place) -> Type {
        let mut ty = mfn
            .locals
            .get(place.local.index())
            .map_or(Type::Unit, |l| l.ty.clone());
        let mut variant = 0usize;
        for proj in &place.projections {
            match proj {
                Projection::Deref => {
                    if let Type::Ref { inner, .. } = ty {
                        ty = *inner;
                    }
                }
                Projection::Downcast(v) => variant = *v as usize,
                Projection::Field(fi) => {
                    if let Type::Ref { inner, .. } = ty {
                        ty = *inner;
                    }
                    ty = match ty {
                        Type::Struct(sid) => self.mir.structs[sid.index()].fields[*fi as usize]
                            .ty
                            .clone(),
                        Type::Enum(eid) => self.mir.enums[eid.index()].variants[variant].payload
                            [*fi as usize]
                            .clone(),
                        Type::Tuple(es) => es[*fi as usize].clone(),
                        Type::Vec2 | Type::Vec3 | Type::Vec4 => Type::F32,
                        other => other,
                    };
                }
                Projection::Index(_) => {
                    if let Type::Ref { inner, .. } = ty {
                        ty = *inner;
                    }
                    if let Type::Array(e, _) = ty {
                        ty = *e;
                    }
                }
            }
        }
        ty
    }

    fn lower_unop(&mut self, op: UnOp, ty: &Type, v: GpuExpr) -> GpuExpr {
        if matches!(ty, Type::I64 | Type::U64) {
            return match op {
                UnOp::CheckedNeg | UnOp::WrapNeg => self.call_helper("u64_neg", vec![v]),
                UnOp::BitNot => GpuExpr::Unary {
                    op: GpuUnaryOp::BitNot,
                    expr: Box::new(v),
                },
                UnOp::CountOnes => self.call_helper("u64_count_ones", vec![v]),
                UnOp::LeadingZeros => self.call_helper("u64_clz", vec![v]),
                UnOp::TrailingZeros => self.call_helper("u64_ctz", vec![v]),
                _ => v,
            };
        }
        if matches!(ty, Type::F64) {
            return match op {
                UnOp::FNeg => self.call_helper("f64_neg", vec![v]),
                UnOp::FAbs => self.call_helper("f64_abs", vec![v]),
                UnOp::FSqrt => self.call_helper("f64_sqrt", vec![v]),
                UnOp::FFloor => self.call_helper("f64_floor", vec![v]),
                UnOp::FCeil => self.call_helper("f64_ceil", vec![v]),
                UnOp::FRound => self.call_helper("f64_round", vec![v]),
                _ => self.call_helper("f64_neg", vec![v]),
            };
        }
        match op {
            UnOp::CheckedNeg | UnOp::WrapNeg | UnOp::FNeg | UnOp::VecNeg => GpuExpr::Unary {
                op: GpuUnaryOp::Neg,
                expr: Box::new(v),
            },
            UnOp::Not => GpuExpr::Unary {
                op: GpuUnaryOp::Not,
                expr: Box::new(v),
            },
            UnOp::BitNot => GpuExpr::Unary {
                op: GpuUnaryOp::BitNot,
                expr: Box::new(v),
            },
            UnOp::CountOnes => GpuExpr::Math {
                func: GpuMathFn::CountOnes,
                args: vec![v],
            },
            UnOp::LeadingZeros => GpuExpr::Math {
                func: GpuMathFn::LeadingZeros,
                args: vec![v],
            },
            UnOp::TrailingZeros => GpuExpr::Math {
                func: GpuMathFn::TrailingZeros,
                args: vec![v],
            },
            UnOp::FAbs => GpuExpr::Math {
                func: GpuMathFn::Abs,
                args: vec![v],
            },
            UnOp::FSqrt => GpuExpr::Math {
                func: GpuMathFn::Sqrt,
                args: vec![v],
            },
            UnOp::FFloor => GpuExpr::Math {
                func: GpuMathFn::Floor,
                args: vec![v],
            },
            UnOp::FCeil => GpuExpr::Math {
                func: GpuMathFn::Ceil,
                args: vec![v],
            },
            UnOp::FRound => GpuExpr::Math {
                func: GpuMathFn::Round,
                args: vec![v],
            },
            UnOp::FSin => GpuExpr::Math {
                func: GpuMathFn::Sin,
                args: vec![v],
            },
            UnOp::FCos => GpuExpr::Math {
                func: GpuMathFn::Cos,
                args: vec![v],
            },
            UnOp::FTan => GpuExpr::Math {
                func: GpuMathFn::Tan,
                args: vec![v],
            },
            UnOp::FExp => GpuExpr::Math {
                func: GpuMathFn::Exp,
                args: vec![v],
            },
            UnOp::FLog => GpuExpr::Math {
                func: GpuMathFn::Log,
                args: vec![v],
            },
            UnOp::FLog2 => GpuExpr::Math {
                func: GpuMathFn::Log2,
                args: vec![v],
            },
            UnOp::VecLen => GpuExpr::Math {
                func: GpuMathFn::Length,
                args: vec![v],
            },
            UnOp::VecNormalize => GpuExpr::Math {
                func: GpuMathFn::Normalize,
                args: vec![v],
            },
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_binop(
        &mut self,
        op: BinOp,
        lty: &Type,
        _rty: &Type,
        lhs: GpuExpr,
        rhs: GpuExpr,
        _state: &mut FnLowerState,
        _out: &mut Vec<GpuStmt>,
    ) -> GpuExpr {
        if matches!(lty, Type::I64 | Type::U64) {
            let signed = matches!(lty, Type::I64);
            return match op {
                BinOp::CheckedAdd | BinOp::WrapAdd => {
                    self.call_helper("u64_add", vec![lhs, rhs])
                }
                BinOp::SatAdd => self.call_helper(
                    if signed { "i64_sat_add" } else { "u64_sat_add" },
                    vec![lhs, rhs],
                ),
                BinOp::CheckedSub | BinOp::WrapSub => {
                    self.call_helper("u64_sub", vec![lhs, rhs])
                }
                BinOp::SatSub => self.call_helper(
                    if signed { "i64_sat_sub" } else { "u64_sat_sub" },
                    vec![lhs, rhs],
                ),
                BinOp::CheckedMul | BinOp::WrapMul => {
                    self.call_helper("u64_mul", vec![lhs, rhs])
                }
                BinOp::SatMul => self.call_helper(
                    if signed { "i64_sat_mul" } else { "u64_sat_mul" },
                    vec![lhs, rhs],
                ),
                BinOp::CheckedDiv => self.call_helper(
                    if signed { "i64_div" } else { "u64_div" },
                    vec![lhs, rhs],
                ),
                BinOp::CheckedRem => self.call_helper(
                    if signed { "i64_rem" } else { "u64_rem" },
                    vec![lhs, rhs],
                ),
                BinOp::BitAnd => GpuExpr::Binary {
                    op: GpuBinaryOp::BitAnd,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                BinOp::BitOr => GpuExpr::Binary {
                    op: GpuBinaryOp::BitOr,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                BinOp::BitXor => GpuExpr::Binary {
                    op: GpuBinaryOp::BitXor,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                BinOp::Shl => self.call_helper("u64_shl", vec![lhs, rhs]),
                BinOp::Shr => self.call_helper(
                    if signed { "i64_shr" } else { "u64_shr" },
                    vec![lhs, rhs],
                ),
                BinOp::Eq => self.call_helper("u64_eq", vec![lhs, rhs]),
                BinOp::Ne => GpuExpr::Unary {
                    op: GpuUnaryOp::Not,
                    expr: Box::new(self.call_helper("u64_eq", vec![lhs, rhs])),
                },
                BinOp::Lt => self.call_helper(
                    if signed { "i64_lt" } else { "u64_lt" },
                    vec![lhs, rhs],
                ),
                BinOp::Le => GpuExpr::Unary {
                    op: GpuUnaryOp::Not,
                    expr: Box::new(self.call_helper(
                        if signed { "i64_lt" } else { "u64_lt" },
                        vec![rhs, lhs],
                    )),
                },
                BinOp::Gt => self.call_helper(
                    if signed { "i64_lt" } else { "u64_lt" },
                    vec![rhs, lhs],
                ),
                BinOp::Ge => GpuExpr::Unary {
                    op: GpuUnaryOp::Not,
                    expr: Box::new(self.call_helper(
                        if signed { "i64_lt" } else { "u64_lt" },
                        vec![lhs, rhs],
                    )),
                },
                _ => lhs,
            };
        }

        if matches!(lty, Type::F64) {
            return match op {
                BinOp::FAdd => self.call_helper("f64_add", vec![lhs, rhs]),
                BinOp::FSub => self.call_helper("f64_sub", vec![lhs, rhs]),
                BinOp::FMul => self.call_helper("f64_mul", vec![lhs, rhs]),
                BinOp::FDiv => self.call_helper("f64_div", vec![lhs, rhs]),
                BinOp::Eq => self.call_helper("f64_eq", vec![lhs, rhs]),
                BinOp::Ne => GpuExpr::Unary {
                    op: GpuUnaryOp::Not,
                    expr: Box::new(self.call_helper("f64_eq", vec![lhs, rhs])),
                },
                BinOp::Lt => self.call_helper("f64_lt", vec![lhs, rhs]),
                BinOp::Le => self.call_helper("f64_le", vec![lhs, rhs]),
                BinOp::Gt => self.call_helper("f64_lt", vec![rhs, lhs]),
                BinOp::Ge => self.call_helper("f64_le", vec![rhs, lhs]),
                BinOp::FMin => self.call_helper("f64_min", vec![lhs, rhs]),
                BinOp::FMax => self.call_helper("f64_max", vec![lhs, rhs]),
                _ => self.call_helper("f64_add", vec![lhs, rhs]),
            };
        }

        match op {
            BinOp::SatAdd => {
                let helper = if matches!(lty, Type::I32) {
                    "i32_sat_add"
                } else {
                    "u32_sat_add"
                };
                self.call_helper(helper, vec![lhs, rhs])
            }
            BinOp::SatSub => {
                let helper = if matches!(lty, Type::I32) {
                    "i32_sat_sub"
                } else {
                    "u32_sat_sub"
                };
                self.call_helper(helper, vec![lhs, rhs])
            }
            BinOp::SatMul => {
                let helper = if matches!(lty, Type::I32) {
                    "i32_sat_mul"
                } else {
                    "u32_sat_mul"
                };
                self.call_helper(helper, vec![lhs, rhs])
            }
            BinOp::CheckedAdd | BinOp::WrapAdd | BinOp::FAdd | BinOp::VecAdd => {
                GpuExpr::Binary {
                    op: GpuBinaryOp::Add,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                }
            }
            BinOp::CheckedSub | BinOp::WrapSub | BinOp::FSub | BinOp::VecSub => {
                GpuExpr::Binary {
                    op: GpuBinaryOp::Sub,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                }
            }
            BinOp::CheckedMul
            | BinOp::WrapMul
            | BinOp::FMul
            | BinOp::VecMul
            | BinOp::VecScale
            | BinOp::MatVecMul
            | BinOp::MatMul => GpuExpr::Binary {
                op: GpuBinaryOp::Mul,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            BinOp::CheckedDiv | BinOp::FDiv | BinOp::VecDiv => GpuExpr::Binary {
                op: GpuBinaryOp::Div,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            BinOp::CheckedRem | BinOp::FRem => GpuExpr::Binary {
                op: GpuBinaryOp::Rem,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            BinOp::BitAnd => GpuExpr::Binary {
                op: GpuBinaryOp::BitAnd,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            BinOp::BitOr => GpuExpr::Binary {
                op: GpuBinaryOp::BitOr,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            BinOp::BitXor => GpuExpr::Binary {
                op: GpuBinaryOp::BitXor,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            BinOp::Shl => GpuExpr::Binary {
                op: GpuBinaryOp::Shl,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            BinOp::Shr => GpuExpr::Binary {
                op: GpuBinaryOp::Shr,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            BinOp::And => GpuExpr::Binary {
                op: GpuBinaryOp::And,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            BinOp::Or => GpuExpr::Binary {
                op: GpuBinaryOp::Or,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            BinOp::Eq => GpuExpr::Binary {
                op: GpuBinaryOp::Eq,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            BinOp::Ne => GpuExpr::Binary {
                op: GpuBinaryOp::Ne,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            BinOp::Lt => GpuExpr::Binary {
                op: GpuBinaryOp::Lt,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            BinOp::Le => GpuExpr::Binary {
                op: GpuBinaryOp::Le,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            BinOp::Gt => GpuExpr::Binary {
                op: GpuBinaryOp::Gt,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            BinOp::Ge => GpuExpr::Binary {
                op: GpuBinaryOp::Ge,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            BinOp::FMin => GpuExpr::Math {
                func: GpuMathFn::Min,
                args: vec![lhs, rhs],
            },
            BinOp::FMax => GpuExpr::Math {
                func: GpuMathFn::Max,
                args: vec![lhs, rhs],
            },
            BinOp::FPow => GpuExpr::Math {
                func: GpuMathFn::Pow,
                args: vec![lhs, rhs],
            },
            BinOp::FAtan2 => GpuExpr::Math {
                func: GpuMathFn::Atan2,
                args: vec![lhs, rhs],
            },
            BinOp::VecDot => GpuExpr::Math {
                func: GpuMathFn::Dot,
                args: vec![lhs, rhs],
            },
            BinOp::VecCross => GpuExpr::Math {
                func: GpuMathFn::Cross,
                args: vec![lhs, rhs],
            },
        }
    }

    fn lower_cast(&mut self, kind: CastKind, v: GpuExpr) -> GpuExpr {
        match kind {
            CastKind::I32ToI64 => GpuExpr::VectorCompose {
                size: GpuVecSize::Bi,
                scalar: GpuScalar::U32,
                args: vec![
                    GpuExpr::Bitcast {
                        expr: Box::new(v.clone()),
                        to: GpuScalar::U32,
                    },
                    GpuExpr::Select {
                        cond: Box::new(GpuExpr::Binary {
                            op: GpuBinaryOp::Lt,
                            lhs: Box::new(v),
                            rhs: Box::new(GpuExpr::Literal(GpuLiteral::I32(0))),
                        }),
                        then_val: Box::new(GpuExpr::Literal(GpuLiteral::U32(0xffff_ffff))),
                        else_val: Box::new(GpuExpr::Literal(GpuLiteral::U32(0))),
                    },
                ],
            },
            CastKind::U32ToU64 | CastKind::U32ToI64 => GpuExpr::VectorCompose {
                size: GpuVecSize::Bi,
                scalar: GpuScalar::U32,
                args: vec![v, GpuExpr::Literal(GpuLiteral::U32(0))],
            },
            CastKind::I64ToI32Trunc | CastKind::I64ToI32Checked => GpuExpr::Bitcast {
                expr: Box::new(GpuExpr::Swizzle {
                    base: Box::new(v),
                    components: vec![0],
                }),
                to: GpuScalar::I32,
            },
            CastKind::U64ToU32Checked => GpuExpr::Swizzle {
                base: Box::new(v),
                components: vec![0],
            },
            CastKind::I64ToU64Wrap
            | CastKind::U64ToI64Wrap
            | CastKind::I64ToU64Checked
            | CastKind::U64ToI64Checked
            | CastKind::F64ToBits
            | CastKind::BitsToF64 => v,
            CastKind::I32ToU32Wrap | CastKind::I32ToU32Checked => GpuExpr::Bitcast {
                expr: Box::new(v),
                to: GpuScalar::U32,
            },
            CastKind::U32ToI32Wrap | CastKind::U32ToI32Checked => GpuExpr::Bitcast {
                expr: Box::new(v),
                to: GpuScalar::I32,
            },
            CastKind::F32ToBits => GpuExpr::Bitcast {
                expr: Box::new(v),
                to: GpuScalar::U32,
            },
            CastKind::BitsToF32 => GpuExpr::Bitcast {
                expr: Box::new(v),
                to: GpuScalar::F32,
            },
            CastKind::BoolToU32 => GpuExpr::Select {
                cond: Box::new(v),
                then_val: Box::new(GpuExpr::Literal(GpuLiteral::U32(1))),
                else_val: Box::new(GpuExpr::Literal(GpuLiteral::U32(0))),
            },
            CastKind::U32ToBool => GpuExpr::Binary {
                op: GpuBinaryOp::Ne,
                lhs: Box::new(v),
                rhs: Box::new(GpuExpr::Literal(GpuLiteral::U32(0))),
            },
            CastKind::I32ToF32 | CastKind::U32ToF32 => GpuExpr::Cast {
                expr: Box::new(v),
                to: GpuScalar::F32,
            },
            CastKind::F32ToI32Checked => GpuExpr::Cast {
                expr: Box::new(v),
                to: GpuScalar::I32,
            },
            CastKind::F32ToU32Checked => GpuExpr::Cast {
                expr: Box::new(v),
                to: GpuScalar::U32,
            },
            CastKind::U64ToF32 => self.call_helper("u64_to_f32", vec![v]),
            CastKind::I64ToF32 => self.call_helper("i64_to_f32", vec![v]),
            CastKind::F32ToF64 => self.call_helper("f32_to_f64", vec![v]),
            CastKind::F64ToF32 => self.call_helper("f64_to_f32", vec![v]),
            CastKind::U64ToF64 => self.call_helper("u64_to_f64", vec![v]),
            CastKind::I64ToF64 => self.call_helper("i64_to_f64", vec![v]),
            CastKind::U32ToF64 => self.call_helper(
                "u64_to_f64",
                vec![GpuExpr::VectorCompose {
                    size: GpuVecSize::Bi,
                    scalar: GpuScalar::U32,
                    args: vec![v, GpuExpr::Literal(GpuLiteral::U32(0))],
                }],
            ),
            CastKind::I32ToF64 => {
                let i64v = self.lower_cast(CastKind::I32ToI64, v);
                self.call_helper("i64_to_f64", vec![i64v])
            }
            CastKind::F64ToU32Checked => GpuExpr::Swizzle {
                base: Box::new(self.call_helper("f64_to_u64", vec![v])),
                components: vec![0],
            },
            CastKind::F64ToI64Checked => self.call_helper("f64_to_i64", vec![v]),
        }
    }

}
