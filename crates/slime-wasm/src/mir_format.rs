//! Readable text formatter for typed Slime MIR modules.

use std::fmt::Write as _;

use slime_mir::{
    AggregateKind, BinOp, ConstValue, Function, Module, Operand, Place, Projection, Rvalue,
    Statement, Terminator, Type, UnOp,
};

pub(crate) fn format_module(module: &Module) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "// MIR module `{}`", module.name);
    for s in &module.structs {
        let copy_tag = if s.is_copy { "@copy " } else { "" };
        let fields: Vec<String> = s
            .fields
            .iter()
            .map(|f| format!("{}: {}", f.name, fmt_type(module, &f.ty)))
            .collect();
        let _ = writeln!(out, "{copy_tag}struct {} {{ {} }}", s.name, fields.join(", "));
    }
    for e in &module.enums {
        let copy_tag = if e.is_copy { "@copy " } else { "" };
        let variants: Vec<String> = e
            .variants
            .iter()
            .map(|v| {
                if v.payload.is_empty() {
                    v.name.clone()
                } else {
                    let tys: Vec<String> =
                        v.payload.iter().map(|t| fmt_type(module, t)).collect();
                    format!("{}({})", v.name, tys.join(", "))
                }
            })
            .collect();
        let _ = writeln!(out, "{copy_tag}enum {} {{ {} }}", e.name, variants.join(", "));
    }
    for t in &module.table_types {
        let _ = writeln!(out, "table_type {}<{}>", t.name, fmt_type(module, &t.elem_ty));
    }
    for g in &module.globals {
        let mut_kw = if g.is_mut { "mut " } else { "" };
        let _ = writeln!(
            out,
            "global {mut_kw}{}: {} = {}",
            g.name,
            fmt_type(module, &g.ty),
            fmt_const(&g.init)
        );
    }
    if !module.structs.is_empty()
        || !module.enums.is_empty()
        || !module.table_types.is_empty()
        || !module.globals.is_empty()
    {
        out.push('\n');
    }
    for (i, func) in module.functions.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        format_function(&mut out, module, func);
    }
    out
}

fn format_function(out: &mut String, module: &Module, func: &Function) {
    if func.is_no_alloc {
        let _ = writeln!(out, "@no_alloc");
    }
    if let Some(stage) = func.gpu_stage {
        let _ = writeln!(out, "@gpu({stage:?})");
    }
    let params: Vec<String> = func
        .locals
        .iter()
        .take(func.param_count)
        .map(|l| {
            let mut_kw = if l.mutable { "mut " } else { "" };
            format!("{mut_kw}%{}:{}: {}", l.id.0, l.name, fmt_type(module, &l.ty))
        })
        .collect();
    let _ = writeln!(
        out,
        "fn {}({}) -> {} {{",
        func.name,
        params.join(", "),
        fmt_type(module, &func.ret_ty)
    );
    for local in func.locals.iter().skip(func.param_count) {
        let mut_kw = if local.mutable { "mut " } else { "" };
        let _ = writeln!(
            out,
            "    let {mut_kw}%{}:{} : {}",
            local.id.0,
            local.name,
            fmt_type(module, &local.ty)
        );
    }
    for block in &func.blocks {
        let _ = writeln!(out, "  bb{}:", block.id.0);
        for stmt in &block.stmts {
            let _ = writeln!(out, "    {}", fmt_stmt(module, func, stmt));
        }
        let _ = writeln!(out, "    {}", fmt_term(module, &block.terminator));
    }
    let _ = writeln!(out, "}}");
}

pub(crate) fn fmt_type(module: &Module, ty: &Type) -> String {
    match ty {
        Type::Unit => "()".to_owned(),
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
        Type::Struct(id) => module
            .structs
            .get(id.index())
            .map_or_else(|| format!("Struct#{}", id.0), |s| s.name.clone()),
        Type::Enum(id) => module
            .enums
            .get(id.index())
            .map_or_else(|| format!("Enum#{}", id.0), |e| e.name.clone()),
        Type::Tuple(elems) => {
            let parts: Vec<String> = elems.iter().map(|t| fmt_type(module, t)).collect();
            format!("({})", parts.join(", "))
        }
        Type::Array(elem, len) => format!("[{}; {len}]", fmt_type(module, elem)),
        Type::Table(tid) => module
            .table_types
            .get(tid.index())
            .map_or_else(
                || format!("table<#{}>", tid.0),
                |t| format!("table<{}>", fmt_type(module, &t.elem_ty)),
            ),
        Type::Columns(etid) => module
            .table_types
            .get(etid.index())
            .map_or_else(
                || format!("columns<#{}>", etid.0),
                |t| format!("columns<{}>", fmt_type(module, &t.elem_ty)),
            ),
        Type::ColumnsView { mutable, elem_type, fields } => {
            let mut_kw = if *mutable { "mut " } else { "" };
            let elem = module
                .table_types
                .get(elem_type.index())
                .map_or_else(|| format!("#{}", elem_type.0), |t| fmt_type(module, &t.elem_ty));
            let cols: Vec<String> = fields.iter().map(|i| i.to_string()).collect();
            format!("columns_view<{mut_kw}{elem}, [{}]>", cols.join(", "))
        }
        Type::Handle(tid) => format!("Handle<{}>", tid.0),
        Type::Ref { mutable, inner } => {
            if *mutable {
                format!("&mut {}", fmt_type(module, inner))
            } else {
                format!("&{}", fmt_type(module, inner))
            }
        }
        Type::Slice { mutable, elem } => {
            if *mutable {
                format!("&mut [{}]", fmt_type(module, elem))
            } else {
                format!("&[{}]", fmt_type(module, elem))
            }
        }
        Type::Func(sig) => format!("fn#{sig}"),
    }
}

fn fmt_place(place: &Place) -> String {
    let mut out = format!("%{}", place.local.0);
    for proj in &place.projections {
        match proj {
            Projection::Field(idx) => {
                let _ = write!(out, ".{idx}");
            }
            Projection::Index(idx) => {
                let _ = write!(out, "[%{}]", idx.0);
            }
            Projection::Deref => out.push_str(".*"),
            Projection::Downcast(v) => {
                let _ = write!(out, " as #{v}");
            }
        }
    }
    out
}

fn fmt_const(c: &ConstValue) -> String {
    match c {
        ConstValue::Unit => "()".to_owned(),
        ConstValue::Bool(v) => v.to_string(),
        ConstValue::I32(v) => format!("{v}_i32"),
        ConstValue::I64(v) => format!("{v}_i64"),
        ConstValue::U32(v) => format!("{v}_u32"),
        ConstValue::U64(v) => format!("{v}_u64"),
        ConstValue::F32(v) => format!("{v}_f32"),
        ConstValue::F64(v) => format!("{v}_f64"),
        ConstValue::Vec2(v) => format!("vec2({}, {})", v[0], v[1]),
        ConstValue::Vec3(v) => format!("vec3({}, {}, {})", v[0], v[1], v[2]),
        ConstValue::Vec4(v) => format!("vec4({}, {}, {}, {})", v[0], v[1], v[2], v[3]),
        ConstValue::Mat4(_) => "mat4(...)".to_owned(),
    }
}

fn fmt_op(module: &Module, op: &Operand) -> String {
    match op {
        Operand::Copy(p) => format!("copy {}", fmt_place(p)),
        Operand::Move(p) => format!("move {}", fmt_place(p)),
        Operand::Const(c) => fmt_const(c),
        Operand::FuncRef(id) => module
            .functions
            .get(id.index())
            .map_or_else(|| format!("@fn#{}", id.0), |f| format!("@{}", f.name)),
    }
}

fn fmt_ops(module: &Module, ops: &[Operand]) -> String {
    ops.iter()
        .map(|o| fmt_op(module, o))
        .collect::<Vec<_>>()
        .join(", ")
}

fn fmt_rvalue(module: &Module, rv: &Rvalue) -> String {
    match rv {
        Rvalue::Use(op) => fmt_op(module, op),
        Rvalue::Borrow { mutable, place } => {
            if *mutable {
                format!("&mut {}", fmt_place(place))
            } else {
                format!("&{}", fmt_place(place))
            }
        }
        Rvalue::BinaryOp { op, lhs, rhs } => {
            format!("{} {} {}", fmt_op(module, lhs), fmt_binop(*op), fmt_op(module, rhs))
        }
        Rvalue::UnaryOp { op, operand } => {
            format!("{}({})", fmt_unop(*op), fmt_op(module, operand))
        }
        Rvalue::Cast { kind, operand } => {
            format!("cast<{kind:?}>({})", fmt_op(module, operand))
        }
        Rvalue::Aggregate { kind, operands } => {
            let label = match kind {
                AggregateKind::Struct(sid) => module
                    .structs
                    .get(sid.index())
                    .map_or_else(|| format!("Struct#{}", sid.0), |s| s.name.clone()),
                AggregateKind::Enum { enum_id, variant } => {
                    let ename = module
                        .enums
                        .get(enum_id.index())
                        .map_or_else(|| format!("Enum#{}", enum_id.0), |e| e.name.clone());
                    let vname = module
                        .enums
                        .get(enum_id.index())
                        .and_then(|e| e.variants.get(*variant as usize))
                        .map_or_else(|| format!("#{variant}"), |v| v.name.clone());
                    format!("{ename}::{vname}")
                }
                AggregateKind::Tuple => "tuple".to_owned(),
                AggregateKind::Array(t) => format!("[{}]", fmt_type(module, t)),
                AggregateKind::Vec2 => "vec2".to_owned(),
                AggregateKind::Vec3 => "vec3".to_owned(),
                AggregateKind::Vec4 => "vec4".to_owned(),
                AggregateKind::Mat4 => "mat4".to_owned(),
            };
            format!("{label}({})", fmt_ops(module, operands))
        }
        Rvalue::EnumTag(p) => format!("discriminant({})", fmt_place(p)),
        Rvalue::HandleParts(op) => format!("handle_parts({})", fmt_op(module, op)),
        Rvalue::StaticBytes(bytes) => format!("static_bytes({} B)", bytes.len()),
        Rvalue::Subslice {
            place,
            start,
            end,
            mutable,
        } => {
            let kind = if *mutable { "mut" } else { "shared" };
            format!(
                "subslice.{kind}({}, {}..{})",
                fmt_place(place),
                fmt_op(module, start),
                fmt_op(module, end)
            )
        }
        Rvalue::Len(p) => format!("len({})", fmt_place(p)),
        Rvalue::ReadGlobal(gid) => module
            .globals
            .get(gid.index())
            .map_or_else(|| format!("global#{}", gid.0), |g| format!("global.{}", g.name)),
        Rvalue::TableNew { table_id, capacity } => {
            format!("table_new(id={}, cap={})", table_id.0, fmt_op(module, capacity))
        }
        Rvalue::TableLen { table } => format!("table_len({})", fmt_place(table)),
        Rvalue::TableMetric { table, metric } => format!("table_metric({},{metric:?})", fmt_place(table)),
        Rvalue::BufferCapacity { table } => format!("buffer_capacity({})", fmt_place(table)),
        Rvalue::SliceOffset { base, sub } => {
            format!("slice_offset({}, {})", fmt_place(base), fmt_place(sub))
        }
        Rvalue::BufferView { table, mutable } => {
            let kind = if *mutable { "mut" } else { "shared" };
            format!("buffer_view.{kind}({})", fmt_place(table))
        }
        Rvalue::FreezeBuffer { table } => {
            format!("freeze_buffer({})", fmt_place(table))
        }
        Rvalue::TableContains { table, handle } => {
            format!("table_contains({}, {})", fmt_place(table), fmt_op(module, handle))
        }
        Rvalue::TableInsert { table, value } => {
            format!("table_insert({}, {})", fmt_place(table), fmt_op(module, value))
        }
        Rvalue::TableTryInsert { table, value, .. } => {
            format!("table_try_insert({}, {})", fmt_place(table), fmt_op(module, value))
        }
        Rvalue::TableGet { table, handle } => {
            format!("table_get({}, {})", fmt_place(table), fmt_op(module, handle))
        }
        Rvalue::TableGetMut { table, handle } => {
            format!("table_get_mut({}, {})", fmt_place(table), fmt_op(module, handle))
        }
        Rvalue::TableGetAt { table, dense_index } => {
            format!("table_get_at({}, {})", fmt_place(table), fmt_op(module, dense_index))
        }
        Rvalue::TableHandleAt { table, dense_index } => {
            format!("table_handle_at({}, {})", fmt_place(table), fmt_op(module, dense_index))
        }
        Rvalue::ColumnsNew { elem_type, capacity } => {
            format!("columns_new(elem={}, cap={})", elem_type.0, fmt_op(module, capacity))
        }
        Rvalue::ColumnsLen { columns } => format!("columns_len({})", fmt_place(columns)),
        Rvalue::ColumnsCap { columns } => format!("columns_cap({})", fmt_place(columns)),
        Rvalue::ColumnsTryPush { columns, value, .. } => {
            format!("columns_try_push({}, {})", fmt_place(columns), fmt_op(module, value))
        }
        Rvalue::ColumnsGetAt { columns, index } => {
            format!("columns_get_at({}, {})", fmt_place(columns), fmt_op(module, index))
        }
        Rvalue::ColumnsProject { columns, fields, mutable } => {
            let kind = if *mutable { "mut" } else { "shared" };
            let cols: Vec<String> = fields.iter().map(|i| i.to_string()).collect();
            format!("columns_project.{kind}({}, [{}])", fmt_place(columns), cols.join(", "))
        }
        Rvalue::ColumnsViewLen { view } => format!("columns_view_len({})", fmt_place(view)),
        Rvalue::ColumnsViewField { view, field_pos } => {
            format!("columns_view_field({}, {field_pos})", fmt_place(view))
        }
        Rvalue::TableIntoColumns { table } => format!("table_into_columns({})", fmt_place(table)),
        Rvalue::ColumnsIntoTable { columns, table_id } => {
            format!("columns_into_table({}, id={})", fmt_place(columns), table_id.0)
        }
        Rvalue::Alloc { ty, count } => {
            format!("alloc<{} x {}>", fmt_type(module, ty), fmt_op(module, count))
        }
    }
}

fn fmt_stmt(module: &Module, _func: &Function, stmt: &Statement) -> String {
    match stmt {
        Statement::Assign { place, rvalue, .. } => {
            format!("{} = {}", fmt_place(place), fmt_rvalue(module, rvalue))
        }
        Statement::WriteGlobal { global, value, .. } => {
            let name = module
                .globals
                .get(global.index())
                .map_or_else(|| format!("global#{}", global.0), |g| format!("global.{}", g.name));
            format!("{name} = {}", fmt_op(module, value))
        }
        Statement::TableReserve { table, additional, .. } => {
            format!("table_reserve({}, {})", fmt_place(table), fmt_op(module, additional))
        }
        Statement::TableSet { table, handle, value, .. } => format!(
            "table_set({}, {}, {})",
            fmt_place(table),
            fmt_op(module, handle),
            fmt_op(module, value)
        ),
        Statement::TableSetAt { table, dense_index, value, .. } => format!(
            "table_set_at({}, {}, {})",
            fmt_place(table),
            fmt_op(module, dense_index),
            fmt_op(module, value)
        ),
        Statement::TableRemove { table, handle, dst, .. } => {
            let prefix = dst.as_ref().map_or_else(String::new, |p| format!("{} = ", fmt_place(p)));
            format!("{prefix}table_remove({}, {})", fmt_place(table), fmt_op(module, handle))
        }
        Statement::TableSwapRemove { table, handle, dst, .. } => {
            let prefix = dst.as_ref().map_or_else(String::new, |p| format!("{} = ", fmt_place(p)));
            format!("{prefix}table_swap_remove({}, {})", fmt_place(table), fmt_op(module, handle))
        }
        Statement::TableTake { table, handle, swap, dst, .. } => {
            let op = if *swap { "table_swap_take" } else { "table_take" };
            format!("{} = {op}({}, {})", fmt_place(dst), fmt_place(table), fmt_op(module, handle))
        }
        Statement::TableRetainMut { table, callback, extra_args, .. } => {
            let cb = module
                .functions
                .get(callback.index())
                .map_or_else(|| format!("@fn#{}", callback.0), |f| format!("@{}", f.name));
            format!("table_retain_mut({}, {cb}, [{}])", fmt_place(table), fmt_ops(module, extra_args))
        }
        Statement::TablePairMut { table, handle_a, handle_b, callback, extra_args, .. } => {
            let cb = module
                .functions
                .get(callback.index())
                .map_or_else(|| format!("@fn#{}", callback.0), |f| format!("@{}", f.name));
            format!(
                "table_pair_mut({}, {}, {}, {cb}, [{}])",
                fmt_place(table),
                fmt_op(module, handle_a),
                fmt_op(module, handle_b),
                fmt_ops(module, extra_args)
            )
        }
        Statement::TableForEachPairMut { table, callback, extra_args, .. } => {
            let cb = module
                .functions
                .get(callback.index())
                .map_or_else(|| format!("@fn#{}", callback.0), |f| format!("@{}", f.name));
            format!("table_for_each_pair_mut({}, {cb}, [{}])", fmt_place(table), fmt_ops(module, extra_args))
        }
        Statement::ColumnsReserve { columns, additional, .. } => {
            format!("columns_reserve({}, {})", fmt_place(columns), fmt_op(module, additional))
        }
        Statement::ColumnsClear { columns, .. } => {
            format!("columns_clear({})", fmt_place(columns))
        }
        Statement::ColumnsPush { columns, value, .. } => {
            format!("columns_push({}, {})", fmt_place(columns), fmt_op(module, value))
        }
        Statement::ColumnsSetAt { columns, index, value, .. } => format!(
            "columns_set_at({}, {}, {})",
            fmt_place(columns),
            fmt_op(module, index),
            fmt_op(module, value)
        ),
        Statement::ColumnsPop { columns, dst, .. } => {
            let prefix = dst.as_ref().map_or_else(String::new, |p| format!("{} = ", fmt_place(p)));
            format!("{prefix}columns_pop({})", fmt_place(columns))
        }
        Statement::ColumnsRemove { columns, index, dst, .. } => {
            let prefix = dst.as_ref().map_or_else(String::new, |p| format!("{} = ", fmt_place(p)));
            format!("{prefix}columns_remove({}, {})", fmt_place(columns), fmt_op(module, index))
        }
        Statement::ColumnsSwapRemove { columns, index, dst, .. } => {
            let prefix = dst.as_ref().map_or_else(String::new, |p| format!("{} = ", fmt_place(p)));
            format!("{prefix}columns_swap_remove({}, {})", fmt_place(columns), fmt_op(module, index))
        }
        Statement::ColumnsRetainMut { columns, callback, extra_args, .. } => {
            let cb = module
                .functions
                .get(callback.index())
                .map_or_else(|| format!("@fn#{}", callback.0), |f| format!("@{}", f.name));
            format!("columns_retain_mut({}, {cb}, [{}])", fmt_place(columns), fmt_ops(module, extra_args))
        }
        Statement::ColumnsWithAt { columns, index, mutable, callback, extra_args, dst, .. } => {
            let cb = module
                .functions
                .get(callback.index())
                .map_or_else(|| format!("@fn#{}", callback.0), |f| format!("@{}", f.name));
            let prefix = dst.as_ref().map_or_else(String::new, |p| format!("{} = ", fmt_place(p)));
            let mode = if *mutable { "mut" } else { "read" };
            format!("{prefix}columns_with_at({mode}, {}, {}, {cb}, [{}])", fmt_place(columns), fmt_op(module, index), fmt_ops(module, extra_args))
        }
        Statement::Swap { a, b, .. } => format!("swap({}, {})", fmt_place(a), fmt_place(b)),
        Statement::CapabilityCall { cap, method, args, dst, .. } => {
            let prefix = dst.as_ref().map_or_else(String::new, |p| format!("{} = ", fmt_place(p)));
            format!("{prefix}cap {cap}.{method}({})", fmt_ops(module, args))
        }
        Statement::Print { format, value, newline, .. } => {
            let name = if *newline { "println" } else { "print" };
            match value {
                Some(op) => format!("{name}<{format:?}>({})", fmt_op(module, op)),
                None => format!("{name}()"),
            }
        }
        Statement::Drop { place, .. } => format!("drop {}", fmt_place(place)),
        Statement::StorageLive { local, .. } => format!("storage_live %{}", local.0),
        Statement::StorageDead { local, .. } => format!("storage_dead %{}", local.0),
        Statement::Assert { cond, code, .. } => format!("assert({}, {code:?})", fmt_op(module, cond)),
        Statement::Nop { .. } => "nop".to_owned(),
    }
}

fn fmt_term(module: &Module, term: &Terminator) -> String {
    match term {
        Terminator::Goto(b) => format!("goto bb{}", b.0),
        Terminator::Branch { cond, then_block, else_block, .. } => {
            format!("branch {} ? bb{} : bb{}", fmt_op(module, cond), then_block.0, else_block.0)
        }
        Terminator::SwitchInt { discr, targets, otherwise, .. } => {
            let arms: Vec<String> = targets.iter().map(|(v, b)| format!("{v}=>bb{}", b.0)).collect();
            format!("switch {} [{}] else bb{}", fmt_op(module, discr), arms.join(", "), otherwise.0)
        }
        Terminator::Call { callee, args, dst, next, .. } => {
            let prefix = dst.as_ref().map_or_else(String::new, |p| format!("{} = ", fmt_place(p)));
            format!(
                "{prefix}call {}({}) -> bb{}",
                fmt_op(module, callee),
                fmt_ops(module, args),
                next.0
            )
        }
        Terminator::Return { value, .. } => format!("return {}", fmt_op(module, value)),
        Terminator::Trap { code, .. } => format!("trap {code:?}"),
        Terminator::Unreachable { .. } => "unreachable".to_owned(),
    }
}

fn fmt_binop(op: BinOp) -> &'static str {
    match op {
        BinOp::CheckedAdd => "+?",
        BinOp::CheckedSub => "-?",
        BinOp::CheckedMul => "*?",
        BinOp::CheckedDiv => "/?",
        BinOp::CheckedRem => "%?",
        BinOp::WrapAdd => "+%",
        BinOp::WrapSub => "-%",
        BinOp::WrapMul => "*%",
        BinOp::SatAdd => "+|",
        BinOp::SatSub => "-|",
        BinOp::SatMul => "*|",
        BinOp::BitAnd => "&",
        BinOp::BitOr => "|",
        BinOp::BitXor => "^",
        BinOp::Shl => "<<",
        BinOp::Shr => ">>",
        BinOp::FAdd => "f+",
        BinOp::FSub => "f-",
        BinOp::FMul => "f*",
        BinOp::FDiv => "f/",
        BinOp::FRem => "f%",
        BinOp::FMin => "fmin",
        BinOp::FMax => "fmax",
        BinOp::FPow => "fpow",
        BinOp::FAtan2 => "atan2",
        BinOp::VecAdd => "v+",
        BinOp::VecSub => "v-",
        BinOp::VecMul => "v*",
        BinOp::VecDiv => "v/",
        BinOp::VecScale => "vscale",
        BinOp::VecDot => "dot",
        BinOp::VecCross => "cross",
        BinOp::MatVecMul => "m*v",
        BinOp::MatMul => "m*m",
        BinOp::Eq => "==",
        BinOp::Ne => "!=",
        BinOp::Lt => "<",
        BinOp::Le => "<=",
        BinOp::Gt => ">",
        BinOp::Ge => ">=",
        BinOp::And => "&&",
        BinOp::Or => "||",
    }
}

fn fmt_unop(op: UnOp) -> &'static str {
    match op {
        UnOp::CheckedNeg => "neg?",
        UnOp::WrapNeg => "neg%",
        UnOp::FNeg => "fneg",
        UnOp::FExp => "exp",
        UnOp::FLog => "ln",
        UnOp::FLog2 => "log2",
        UnOp::FTan => "tan",
        UnOp::FAbs => "abs",
        UnOp::FSqrt => "sqrt",
        UnOp::FFloor => "floor",
        UnOp::FCeil => "ceil",
        UnOp::FRound => "round",
        UnOp::FSin => "sin",
        UnOp::FCos => "cos",
        UnOp::Not => "!",
        UnOp::BitNot => "~",
        UnOp::CountOnes => "count_ones",
        UnOp::LeadingZeros => "leading_zeros",
        UnOp::TrailingZeros => "trailing_zeros",
        UnOp::VecNeg => "vneg",
        UnOp::VecLen => "vlen",
        UnOp::VecNormalize => "normalize",
    }
}
