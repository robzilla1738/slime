//! G02 proof-first regressions for LLVM SoA layout bugs (plus passing controls):
//! 1. `columns<T>.retain_mut` with ZST field or all-ZST rows dereferences `null`
//!    and emits `llvm.memmove` on a null column buffer (`col_meta_for` lied `sz.max(1)`).
//! 2. `table<T>.retain_mut` with ZST field or all-ZST rows dereferences `null`.
//! 3. `table<vec2>` with `Rvalue::TableGetMut` flattens `vec2` into two `f32`
//!    columns even though `TableGetMut` indexes column 0 as `[2 x float]`.

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::{
    AggregateKind, BinOp, ConstValue, FieldDef, Function, Module, Operand, Place, Rvalue, Span,
    Statement, StructDef, StructId, Terminator, Type,
};

fn sp() -> Span {
    Span::synthetic()
}

fn fn_body<'a>(ir: &'a str, name: &str) -> &'a str {
    let needle = format!("@{name}(");
    let start = ir.find(&needle).unwrap_or_else(|| panic!("missing @{name} in IR:\n{ir}"));
    let rest = &ir[start..];
    let end = rest.find("\n}\n").unwrap_or(rest.len());
    &rest[..end]
}

fn build_zst_columns_retain_module(all_zst: bool) -> Module {
    let mut m = Module::new(if all_zst { "col_all_zst" } else { "col_mixed_zst" });
    let empty_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Empty".into(),
        fields: vec![],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let fields = if all_zst {
        vec![FieldDef {
            name: "tag".into(),
            ty: Type::Struct(empty_sid),
            default_value: None,
            span: sp(),
        }]
    } else {
        vec![
            FieldDef { name: "x".into(), ty: Type::F32, default_value: None, span: sp() },
            FieldDef { name: "pad".into(), ty: Type::Unit, default_value: None, span: sp() },
        ]
    };
    let row_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Row".into(),
        fields,
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let etid = m.add_table_type("Row", Type::Struct(row_sid));

    let mut cb = Function::new("keep_cb", Type::Bool, sp());
    let p = cb.add_param(
        "r",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::Struct(row_sid)),
        },
        true,
        sp(),
    );
    let bb = cb.add_block();
    cb.entry_block = bb;
    if all_zst {
        cb.block_mut(bb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Bool(true)),
            span: sp(),
        });
    } else {
        let keep = cb.add_local("keep", Type::Bool, false, sp());
        cb.block_mut(bb).push(Statement::Assign {
            place: Place::local(keep),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Gt,
                lhs: Operand::Copy(Place::local(p).deref().field(0)),
                rhs: Operand::Const(ConstValue::F32(0.0)),
            },
            span: sp(),
        });
        cb.block_mut(bb).set_term(Terminator::Return {
            value: Operand::copy_local(keep),
            span: sp(),
        });
    }
    let cb_id = m.add_function(cb);

    let mut f = Function::new("run_retain", Type::U32, sp());
    f.is_pub = true;
    let c = f.add_local("c", Type::Columns(etid), false, sp());
    let v = f.add_local("v", Type::Struct(row_sid), false, sp());
    let len = f.add_local("len", Type::U32, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::ColumnsNew {
            elem_type: etid,
            capacity: Operand::Const(ConstValue::U32(4)),
        },
        span: sp(),
    });
    let ops = if all_zst {
        vec![Operand::Const(ConstValue::Unit)]
    } else {
        vec![Operand::Const(ConstValue::F32(1.0)), Operand::Const(ConstValue::Unit)]
    };
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(v),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(row_sid),
            operands: ops,
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::ColumnsPush {
        columns: Place::local(c),
        value: Operand::copy_local(v),
        span: sp(),
    });
    f.block_mut(bb).push(Statement::ColumnsRetainMut {
        columns: Place::local(c),
        callback: cb_id,
        extra_args: vec![],
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(len),
        rvalue: Rvalue::ColumnsLen { columns: Place::local(c) },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Drop { place: Place::local(c), span: sp() });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(len),
        span: sp(),
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m
}

fn build_zst_table_retain_module(all_zst: bool) -> Module {
    let mut m = Module::new(if all_zst { "tbl_all_zst" } else { "tbl_mixed_zst" });
    let fields = if all_zst {
        vec![FieldDef { name: "pad".into(), ty: Type::Unit, default_value: None, span: sp() }]
    } else {
        vec![
            FieldDef { name: "x".into(), ty: Type::F32, default_value: None, span: sp() },
            FieldDef { name: "pad".into(), ty: Type::Unit, default_value: None, span: sp() },
        ]
    };
    let row_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "TRow".into(),
        fields,
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let etid = m.add_table_type("TRow", Type::Struct(row_sid));
    let tid = m.add_table("trows", etid);

    let mut cb = Function::new("keep_tbl", Type::Bool, sp());
    let _p = cb.add_param(
        "r",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::Struct(row_sid)),
        },
        true,
        sp(),
    );
    let bb = cb.add_block();
    cb.entry_block = bb;
    cb.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Bool(false)),
        span: sp(),
    });
    let cb_id = m.add_function(cb);

    let mut f = Function::new("run_tbl_retain", Type::U32, sp());
    f.is_pub = true;
    let t = f.add_local("t", Type::Table(etid), false, sp());
    let v = f.add_local("v", Type::Struct(row_sid), false, sp());
    let h = f.add_local("h", Type::Handle(tid), false, sp());
    let len = f.add_local("len", Type::U32, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::TableNew {
            table_id: tid,
            capacity: Operand::Const(ConstValue::U32(4)),
        },
        span: sp(),
    });
    let ops = if all_zst {
        vec![Operand::Const(ConstValue::Unit)]
    } else {
        vec![Operand::Const(ConstValue::F32(1.0)), Operand::Const(ConstValue::Unit)]
    };
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(v),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(row_sid), operands: ops },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(h),
        rvalue: Rvalue::TableInsert { table: Place::local(t), value: Operand::copy_local(v) },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::TableRetainMut {
        table: Place::local(t),
        callback: cb_id,
        extra_args: vec![],
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(len),
        rvalue: Rvalue::TableLen { table: Place::local(t) },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Drop { place: Place::local(t), span: sp() });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(len),
        span: sp(),
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m
}

fn build_table_get_mut_module(elem_ty: Type) -> Module {
    let mut m = Module::new("tbl_get_mut_layout");
    let etid = m.add_table_type("Elem", elem_ty.clone());
    let tid = m.add_table("elems", etid);
    let mut f = Function::new("mutate_one", Type::U32, sp());
    f.is_pub = true;
    let t = f.add_local("t", Type::Table(etid), false, sp());
    let h = f.add_local("h", Type::Handle(tid), false, sp());
    let r = f.add_local(
        "r",
        Type::Ref { mutable: true, inner: Box::new(elem_ty.clone()) },
        false,
        sp(),
    );
    let len = f.add_local("len", Type::U32, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::TableNew {
            table_id: tid,
            capacity: Operand::Const(ConstValue::U32(4)),
        },
        span: sp(),
    });
    let init = match elem_ty {
        Type::Vec2 => Operand::Const(ConstValue::Vec2([1.0, 2.0])),
        _ => Operand::Const(ConstValue::F32(1.0)),
    };
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(h),
        rvalue: Rvalue::TableInsert { table: Place::local(t), value: init },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::TableGetMut { table: Place::local(t), handle: Operand::copy_local(h) },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(len),
        rvalue: Rvalue::TableLen { table: Place::local(t) },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Drop { place: Place::local(t), span: sp() });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(len),
        span: sp(),
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m
}

#[test]
fn control_plain_columns_and_scalar_table_get_mut_are_clean() {
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, ..Default::default() };
    let scalar_m = build_table_get_mut_module(Type::F32);
    let scalar_ir = emit_module(&scalar_m, &opts).expect("emit scalar get_mut").llvm_ir;
    let tbl_new = fn_body(&scalar_ir, "__slime_tbl0_new");
    assert!(tbl_new.contains("call ptr @__slime_alloc(i64 8)"), "single f32 column ptr table:\n{tbl_new}");
    let mutate = fn_body(&scalar_ir, "mutate_one");
    assert!(mutate.contains("getelementptr float, ptr"), "{mutate}");
}

#[test]
fn columns_retain_with_zst_field_must_not_touch_null_column_or_memmove_null() {
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, ..Default::default() };
    for all_zst in [false, true] {
        let m = build_zst_columns_retain_module(all_zst);
        let ir = emit_module(&m, &opts).expect("emit zst columns").llvm_ir;
        let retain = fn_body(&ir, "__slime_col0_retain_0");
        assert!(
            !retain.contains("load {}") && !retain.contains("store {}") && !retain.contains("getelementptr inbounds {}"),
            "ZST column must not load/store/gep null buffer (all_zst={all_zst}):\n{retain}"
        );
        if all_zst {
            let caller = fn_body(&ir, "run_retain");
            assert!(
                !caller.contains("getelementptr ptr, ptr %"),
                "all-ZST columns_retain_mut must not dereference null cols pointer:\n{caller}"
            );
            assert!(
                !retain.contains("llvm.memmove"),
                "all-ZST compactor must not call memmove:\n{retain}"
            );
        } else {
            // Only the f32 column (4 B) may be memmoved; never a 1-byte fake ZST column.
            assert!(
                !retain.contains("mul i64 %rlen64, 1\n"),
                "ZST column must not be memmoved as 1-byte elements:\n{retain}"
            );
        }
    }
}

#[test]
fn table_retain_with_zst_field_must_not_load_or_store_null_column() {
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, ..Default::default() };
    for all_zst in [false, true] {
        let m = build_zst_table_retain_module(all_zst);
        let ir = emit_module(&m, &opts).expect("emit zst table").llvm_ir;
        let caller = fn_body(&ir, "run_tbl_retain");
        assert!(
            !caller.contains("load {}") && !caller.contains("store {}") && !caller.contains("getelementptr inbounds {}"),
            "table retain must not load/store/gep null ZST column (all_zst={all_zst}):\n{caller}"
        );
        if all_zst {
            assert!(
                !caller.contains("getelementptr inbounds ptr, ptr %"),
                "all-ZST table retain must not dereference null cols array:\n{caller}"
            );
        }
    }
}

#[test]
fn table_get_mut_on_vec2_must_keep_packed_vec2_column_layout() {
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, ..Default::default() };
    let m = build_table_get_mut_module(Type::Vec2);
    let ir = emit_module(&m, &opts).expect("emit vec2 get_mut").llvm_ir;
    let tbl_new = fn_body(&ir, "__slime_tbl0_new");
    let mutate = fn_body(&ir, "mutate_one");
    assert!(
        mutate.contains("getelementptr [2 x float], ptr") && tbl_new.contains("call ptr @__slime_alloc(i64 8)"),
        "TableGetMut on table<vec2> requires packed single [2 x float] column (1*8 B ptr table), not flattened f32 columns:\n{tbl_new}\n{mutate}"
    );
}
