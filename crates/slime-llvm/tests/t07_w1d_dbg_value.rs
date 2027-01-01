//! Wave 1D test: verify optimized native builds emit `@llvm.dbg.value` for user-local stores
//! alongside `@llvm.dbg.declare` and faithful `DICompositeType` entries (T07).
use slime_diagnostics::SourceMap;
use slime_llvm::{emit_module_with_sources, CodegenOptions, OptLevel, Target};
use slime_mir::{
    BinOp, ConstValue, FieldDef, Function, Module, Operand, Place, Rvalue, Span,
    StructDef, StructId, Terminator, Type,
};

#[test]
fn optimized_debug_ir_emits_dbg_value_and_map_set_task_composites() {
    let mut sources = SourceMap::new();
    sources.add_file("opt_dbg.slime", "pub fn calc(x: i32) -> i32 { let y = x + 1; y }\n");
    let sp = Span::new(0, 0, 1);
    let mut m = Module::new("opt_dbg");
    for (i, name) in [(0, "OrderedMap"), (1, "BitSet"), (2, "Task")] {
        m.add_struct(StructDef {
            id: StructId(i),
            name: name.into(),
            fields: vec![FieldDef { name: "len".into(), ty: Type::U32, span: sp, default_value: None }],
            is_copy: true,
            is_world: false,
            span: sp,
        });
    }
    let mut f = Function::new("calc", Type::I32, sp);
    f.is_pub = true;
    let x = f.add_param("x", Type::I32, false, sp);
    let y = f.add_local("y", Type::I32, false, sp);
    let _map_l = f.add_local("mp", Type::Struct(StructId(0)), false, sp);
    let _set_l = f.add_local("st", Type::Struct(StructId(1)), false, sp);
    let _task_l = f.add_local("tk", Type::Struct(StructId(2)), false, sp);
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(slime_mir::Statement::Assign {
        place: Place::local(y),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp,
    });
    f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(y), span: sp });
    m.add_function(f);

    let ir = emit_module_with_sources(
        &m,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O2,
            tree_shake: false,
            ..CodegenOptions::default()
        },
        Some(&sources),
    )
    .expect("emit opt debug IR")
    .llvm_ir;

    assert!(ir.contains("declare void @llvm.dbg.value(metadata, metadata, metadata)"));
    assert!(ir.contains("call void @llvm.dbg.value(metadata i32 "), "missing dbg.value:\n{ir}");
    for ty_name in ["OrderedMap", "BitSet", "Task"] {
        assert!(
            ir.contains(&format!("name: \"{ty_name}\"")) && ir.contains("!DICompositeType("),
            "missing DICompositeType for {ty_name}"
        );
    }
}
