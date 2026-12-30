//! Proof-first tests for L11: explicit allocation, zero-sized layouts, atomic
//! two-phase growth, and freestanding no-heap symbol hygiene in `slime-llvm`.

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    AggregateKind, BinOp, BufferLayout, ConstValue, FieldDef, Function, Module, Operand, Place,
    Rvalue, Span, Statement, StructDef, StructId, Terminator, Type,
};
use std::process::Command;

fn pure_no_heap_module() -> Module {
    let sp = Span::default();
    let mut m = Module::new("no_heap");
    let mut f = Function::new("add_mul", Type::I32, sp);
    f.is_pub = true;
    f.is_no_alloc = true;
    let a = f.add_param("a", Type::I32, false, sp);
    let b = f.add_param("b", Type::I32, false, sp);
    let tmp = f.add_local("tmp", Type::I32, false, sp);
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(tmp),
        span: sp,
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m
}

fn zst_alloc_module() -> Module {
    let sp = Span::default();
    let mut m = Module::new("zst_alloc");
    let empty_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Empty".into(),
        fields: vec![],
        is_copy: true,
        is_world: false,
        span: sp,
    });
    let mut f = Function::new("alloc_empty", Type::Unit, sp);
    f.is_pub = true;
    let p = f.add_local(
        "p",
        Type::Ref {
            mutable: false,
            inner: Box::new(Type::Struct(empty_sid)),
        },
        false,
        sp,
    );
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(p),
        rvalue: Rvalue::Alloc {
            ty: Type::Struct(empty_sid),
            count: Operand::Const(ConstValue::U32(16)),
        },
        span: sp,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp,
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m
}

fn zst_containers_module() -> Module {
    let sp = Span::default();
    let mut m = Module::new("zst_containers");
    let buf_etid = m.add_table_type("BufUnit", Type::Unit);
    m.table_types[buf_etid.index()].buffer = Some(BufferLayout { narrow_bits: None });
    let buf_tid = m.add_table("buf_unit", buf_etid);
    let col_etid = m.add_table_type("ColUnit", Type::Unit);
    let tbl_tid = m.add_table("tbl_unit", col_etid);

    let mut f = Function::new("use_zst_containers", Type::U32, sp);
    f.is_pub = true;
    let b_loc = f.add_local("b", Type::Table(buf_etid), false, sp);
    let c_loc = f.add_local("c", Type::Columns(col_etid), false, sp);
    let t_loc = f.add_local("t", Type::Table(col_etid), false, sp);
    let len_loc = f.add_local("len", Type::U32, false, sp);
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(b_loc),
        rvalue: Rvalue::TableNew {
            table_id: buf_tid,
            capacity: Operand::Const(ConstValue::U32(8)),
        },
        span: sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(c_loc),
        rvalue: Rvalue::ColumnsNew {
            elem_type: col_etid,
            capacity: Operand::Const(ConstValue::U32(8)),
        },
        span: sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t_loc),
        rvalue: Rvalue::TableNew {
            table_id: tbl_tid,
            capacity: Operand::Const(ConstValue::U32(8)),
        },
        span: sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(len_loc),
        rvalue: Rvalue::TableLen {
            table: Place::local(b_loc),
        },
        span: sp,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(len_loc),
        span: sp,
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m
}

fn pair_containers_module() -> Module {
    let sp = Span::default();
    let mut m = Module::new("pair_grow");
    let sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Pair".into(),
        fields: vec![
            FieldDef {
                name: "a".into(),
                ty: Type::I32,
                default_value: None,
                span: sp,
            },
            FieldDef {
                name: "b".into(),
                ty: Type::I32,
                default_value: None,
                span: sp,
            },
        ],
        is_copy: true,
        is_world: false,
        span: sp,
    });
    let etid = m.add_table_type("Pair", Type::Struct(sid));
    let tid = m.add_table("pairs", etid);

    let mut f = Function::new("grow_both", Type::U32, sp);
    f.is_pub = true;
    let c_loc = f.add_local("c", Type::Columns(etid), true, sp);
    let t_loc = f.add_local("t", Type::Table(etid), true, sp);
    let p_loc = f.add_local("p", Type::Struct(sid), false, sp);
    let h_loc = f.add_local("h", Type::Handle(tid), false, sp);
    let l_loc = f.add_local("l", Type::U32, false, sp);
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(c_loc),
        rvalue: Rvalue::ColumnsNew {
            elem_type: etid,
            capacity: Operand::Const(ConstValue::U32(2)),
        },
        span: sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(p_loc),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(sid),
            operands: vec![
                Operand::Const(ConstValue::I32(11)),
                Operand::Const(ConstValue::I32(22)),
            ],
        },
        span: sp,
    });
    f.block_mut(bb).push(Statement::ColumnsPush {
        columns: Place::local(c_loc),
        value: Operand::copy_local(p_loc),
        span: sp,
    });
    f.block_mut(bb).push(Statement::ColumnsReserve {
        columns: Place::local(c_loc),
        additional: Operand::Const(ConstValue::U32(16)),
        span: sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t_loc),
        rvalue: Rvalue::TableNew {
            table_id: tid,
            capacity: Operand::Const(ConstValue::U32(2)),
        },
        span: sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(h_loc),
        rvalue: Rvalue::TableInsert {
            table: Place::local(t_loc),
            value: Operand::copy_local(p_loc),
        },
        span: sp,
    });
    f.block_mut(bb).push(Statement::TableReserve {
        table: Place::local(t_loc),
        additional: Operand::Const(ConstValue::U32(16)),
        span: sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(l_loc),
        rvalue: Rvalue::ColumnsLen {
            columns: Place::local(c_loc),
        },
        span: sp,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(l_loc),
        span: sp,
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m
}

fn fn_body<'a>(ir: &'a str, name: &str) -> &'a str {
    let sig = format!("@{name}(");
    let start = ir.find(&sig).unwrap_or_else(|| panic!("missing {sig} in IR:\n{ir}"));
    let rest = &ir[start..];
    let end = rest.find("\n}").unwrap_or(rest.len());
    &rest[..end]
}

#[test]
fn control_freestanding_no_heap_caller_pulls_zero_allocator_symbols() {
    let m = pure_no_heap_module();
    for target in [Target::Native, Target::Wasm32] {
        let opts = CodegenOptions {
            target,
            opt_level: OptLevel::O2,
            trap_mode: TrapMode::Unreachable,
            ..Default::default()
        };
        let emitted = emit_module(&m, &opts).expect("emit no_heap");
        assert!(!emitted.uses_allocator, "{target:?} must not mark uses_allocator");
        for forbidden in ["@__slime_alloc", "@__slime_free", "@__slime_try_alloc", "@malloc", "@free"] {
            assert!(
                !emitted.llvm_ir.contains(forbidden),
                "{target:?} no-heap IR must not contain {forbidden}:\n{}",
                emitted.llvm_ir
            );
        }
        if target == Target::Native {
            let dir = std::env::temp_dir().join(format!("slime-l11-noheap-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let ll = dir.join("no_heap.ll");
            let obj = dir.join("no_heap.o");
            std::fs::write(&ll, &emitted.llvm_ir).unwrap();
            let status = Command::new("clang")
                .args(["-c", "-O2", "-ffreestanding", "-x", "ir"])
                .arg(&ll)
                .arg("-o")
                .arg(&obj)
                .status()
                .expect("clang compile .ll");
            assert!(status.success(), "clang failed");
            let nm = Command::new("nm").args(["-u"]).arg(&obj).output().expect("nm");
            let undef = String::from_utf8_lossy(&nm.stdout);
            for sym in ["malloc", "calloc", "realloc", "free", "slime_alloc", "__slime_alloc"] {
                assert!(!undef.contains(sym), "unexpected undefined symbol {sym} in:\n{undef}");
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[test]
fn l11_zst_alloc_does_not_call_heap_or_inflate_bytes() {
    let m = zst_alloc_module();
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit zst_alloc");
    let body = fn_body(&emitted.llvm_ir, "alloc_empty");
    assert!(
        !body.contains("call ptr @__slime_alloc"),
        "ZST Rvalue::Alloc must not allocate on the heap:\n{body}"
    );
    assert!(
        !body.contains("mul.with.overflow.i64(i64") || !body.contains(", i64 1)"),
        "ZST Rvalue::Alloc must not inflate element size to 1 byte:\n{body}"
    );
}

#[test]
fn l11_zst_containers_do_not_allocate_element_data_buffers() {
    let m = zst_containers_module();
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit zst_containers");
    let buf_new = fn_body(&emitted.llvm_ir, "__slime_tbl0_new");
    assert!(
        !buf_new.contains("@__slime_alloc("),
        "ZST buffer new must not call __slime_alloc:\n{buf_new}"
    );
    let col_new = fn_body(&emitted.llvm_ir, "__slime_col1_new");
    assert!(
        !col_new.contains("@__slime_alloc("),
        "ZST columns new must not call __slime_alloc:\n{col_new}"
    );
}

#[test]
fn l11_container_growth_allocates_all_buffers_before_freeing_or_mutating() {
    let m = pair_containers_module();
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit pair_grow");

    for helper in ["__slime_col0_reserve", "__slime_tbl0_grow", "__slime_tbl0_grow_slots"] {
        let body = fn_body(&emitted.llvm_ir, helper);
        let section = body.find("realloc_cols:").map_or(body, |i| &body[i..]);
        let last_alloc = section
            .rfind("call ptr @__slime_alloc")
            .or_else(|| section.rfind("call ptr @__slime_try_alloc"));
        let first_free = section.find("call void @__slime_free");
        if let (Some(la), Some(ff)) = (last_alloc, first_free) {
            assert!(
                la < ff,
                "{helper} frees old storage before all replacement allocations finish:\n{section}"
            );
        }
    }
}
