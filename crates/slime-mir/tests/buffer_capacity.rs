//! Capacity is defined in elements of contiguous storage, not live rows.
use slime_mir::{
    verify_module, BufferLayout, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};

fn read_capacity(dense: bool) -> Module {
    let mut module = Module::new("storage");
    let id = module.add_table_type("byte", Type::U32);
    if dense {
        module.table_types[id.index()].buffer = Some(BufferLayout {
            narrow_bits: Some(8),
        });
    }
    module.add_table("data", id);
    let span = Span::synthetic();
    let mut f = Function::new("capacity", Type::U32, span);
    let table = f.add_param("storage", Type::Table(id), false, span);
    let result = f.add_local("result", Type::U32, false, span);
    let bb = f.add_block();
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(result),
        rvalue: Rvalue::BufferCapacity {
            table: Place::local(table),
        },
        span,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(result),
        span,
    });
    module.add_function(f);
    module
}

#[test]
fn capacity_requires_a_dense_buffer() {
    verify_module(&read_capacity(true)).expect("a packed byte buffer has capacity");
    let errors = verify_module(&read_capacity(false)).expect_err("not a dense buffer");
    assert!(errors
        .iter()
        .any(|e| e.message.contains("capacity requires a contiguous buffer")));
}
