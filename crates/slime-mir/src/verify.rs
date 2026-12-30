pub use crate::passes::verify::{contains_borrow, place_type, verify_module, verify_module_reusing};

#[cfg(test)]
mod operand_diagnostics {
    use crate::ir::{BinOp, Module};
    use crate::passes::verify::check_binop;
    use crate::types::{StructId, Type};
    use crate::{Span, StructDef};

    #[test]
    fn operand_errors_name_records_and_collections() {
        let mut module = Module::new("types");
        let id = module.add_struct(StructDef {
            id: StructId(0),
            name: "Record".to_owned(),
            fields: vec![],
            is_copy: false,
            is_world: false,
            span: Span::synthetic(),
        });
        let element = module.add_table_type("internal", Type::Struct(id));
        let error = check_binop(&module, BinOp::CheckedMul, &Type::Struct(id), &Type::Table(element))
            .expect_err("unsupported operands");
        assert!(error.contains("Record and table<Record>"), "{error}");
        assert!(!error.contains("Id("));
    }
}
