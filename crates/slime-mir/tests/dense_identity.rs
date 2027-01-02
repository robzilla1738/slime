//! Dense buffers support indexed removal but do not own a generational slot map.
use slime_mir::{
    verify_module, BufferLayout, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};

#[test]
fn slot_map_identity_is_distinct_from_dense_storage() {
    let mut module = Module::new("slots");
    let id = module.add_table_type("item", Type::U32);
    let table_id = module.add_table("items", id);
    let span = Span::synthetic();
    let mut f = Function::new("probe", Type::Bool, span);
    let table = f.add_param("items", Type::Table(id), false, span);
    let handle = f.add_param("key", Type::Handle(table_id), false, span);
    let result = f.add_local("result", Type::Bool, true, span);
    let bb = f.add_block();
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(result),
        rvalue: Rvalue::TableContains {
            table: Place::local(table),
            handle: Operand::copy_local(handle),
        },
        span,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(result),
        span,
    });
    module.add_function(f);
    verify_module(&module).expect("generational table permits a handle lookup");
    module.table_types[id.index()].buffer = Some(BufferLayout { narrow_bits: None });
    let errors = verify_module(&module).expect_err("dense buffers lack a slot map");
    assert!(errors
        .iter()
        .any(|d| d.message.contains("generational table")));
}
