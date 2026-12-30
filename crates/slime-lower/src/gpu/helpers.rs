use super::*;

pub(crate) fn parse_gpu_builtin(name: &str) -> Option<GpuBuiltin> {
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

pub(crate) fn builtin_vec_ctor(sym: BuiltinSym) -> Option<(GpuVecSize, GpuScalar)> {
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

pub(crate) fn map_math_fn(name: &str) -> Option<GpuMathFn> {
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

pub(crate) fn zero_expr_for_type(ty: &GpuType) -> GpuExpr {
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

pub(crate) fn remap_param_to_local(stmts: &mut [GpuStmt], param_idx: u32, local_id: u32) {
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
            GpuStmt::Atomic { target, value, compare, .. } => {
                remap_place_param_to_local(target, param_idx, local_id);
                remap_expr_param_to_local(value, param_idx, local_id);
                if let Some(c) = compare {
                    remap_expr_param_to_local(c, param_idx, local_id);
                }
            }
            GpuStmt::TextureStore { texture, coord, value } => {
                remap_expr_param_to_local(texture, param_idx, local_id);
                remap_expr_param_to_local(coord, param_idx, local_id);
                remap_expr_param_to_local(value, param_idx, local_id);
            }
            GpuStmt::SubgroupBallot { predicate, .. } => {
                if let Some(p) = predicate {
                    remap_expr_param_to_local(p, param_idx, local_id);
                }
            }
            GpuStmt::SubgroupCollective { value, .. } => {
                remap_expr_param_to_local(value, param_idx, local_id);
            }
            GpuStmt::SubgroupShuffle { value, lane_or_mask, .. } => {
                remap_expr_param_to_local(value, param_idx, local_id);
                if let Some(l) = lane_or_mask {
                    remap_expr_param_to_local(l, param_idx, local_id);
                }
            }
            GpuStmt::MatrixUnitMulAdd { dst, a, b, c, .. } => {
                for place in [dst, a, b, c] {
                    remap_place_param_to_local(place, param_idx, local_id);
                }
            }
            GpuStmt::Return(None)
            | GpuStmt::Break
            | GpuStmt::Continue
            | GpuStmt::Discard
            | GpuStmt::Barrier { .. } => {}
        }
    }
}

pub(crate) fn remap_place_param_to_local(place: &mut GpuPlace, param_idx: u32, local_id: u32) {
    for p in &mut place.projections {
        if let GpuPlaceProj::Index(e) = p {
            remap_expr_param_to_local(e, param_idx, local_id);
        }
    }
}

pub(crate) fn remap_expr_param_to_local(expr: &mut GpuExpr, param_idx: u32, local_id: u32) {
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
        | GpuExpr::Cast { expr: e, .. }
        | GpuExpr::Bitcast { expr: e, .. } => {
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

pub(crate) fn remap_params_stmt(stmt: &mut GpuStmt, map: &HashMap<u32, u32>) {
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
        GpuStmt::Atomic { target, value, compare, .. } => {
            for p in &mut target.projections {
                if let GpuPlaceProj::Index(e) = p {
                    remap_params_expr(e, map);
                }
            }
            remap_params_expr(value, map);
            if let Some(c) = compare {
                remap_params_expr(c, map);
            }
        }
        GpuStmt::TextureStore { texture, coord, value } => {
            remap_params_expr(texture, map);
            remap_params_expr(coord, map);
            remap_params_expr(value, map);
        }
        GpuStmt::SubgroupBallot { predicate, .. } => {
            if let Some(p) = predicate {
                remap_params_expr(p, map);
            }
        }
        GpuStmt::SubgroupCollective { value, .. } => remap_params_expr(value, map),
        GpuStmt::SubgroupShuffle { value, lane_or_mask, .. } => {
            remap_params_expr(value, map);
            if let Some(l) = lane_or_mask {
                remap_params_expr(l, map);
            }
        }
        GpuStmt::MatrixUnitMulAdd { dst, a, b, c, .. } => {
            for place in [dst, a, b, c] {
                for p in &mut place.projections {
                    if let GpuPlaceProj::Index(e) = p {
                        remap_params_expr(e, map);
                    }
                }
            }
        }
        GpuStmt::Return(None)
            | GpuStmt::Break
            | GpuStmt::Continue
            | GpuStmt::Discard
            | GpuStmt::Barrier { .. } => {}
    }
}

pub(crate) fn remap_params_expr(expr: &mut GpuExpr, map: &HashMap<u32, u32>) {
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
        | GpuExpr::Cast { expr: e, .. }
        | GpuExpr::Bitcast { expr: e, .. } => remap_params_expr(e, map),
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
