//! A generic table counter cannot interpret a dense buffer as a slot map.
use slime_mir::{
    verify_module, BufferLayout, Function, Module, Operand, Place, Rvalue, Span, Statement,
    TableMetric, Terminator, Type,
};

#[test]
fn table_metrics_require_row_identity() {
    let mut module = Module::new("typed_metrics");
    let id = module.add_table_type("integer", Type::U32);
    module.add_table("rows", id);
    let span = Span::synthetic();
    let mut f = Function::new("metadata", Type::U32, span);
    let table = f.add_param("rows", Type::Table(id), false, span);
    let result = f.add_local("result", Type::U32, true, span);
    let bb = f.add_block();
    for metric in [TableMetric::Capacity, TableMetric::Holes, TableMetric::Retired, TableMetric::Growth] {
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(result),
            rvalue: Rvalue::TableMetric { table: Place::local(table), metric },
            span,
        });
    }
    f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(result), span });
    module.add_function(f);
    verify_module(&module).expect("valid table metadata");
    module.table_types[id.index()].buffer = Some(BufferLayout { narrow_bits: Some(8) });
    let errors = verify_module(&module).expect_err("dense buffers have no slot map");
    assert!(errors.iter().any(|d| d.message.contains("require a generational table")));
}
