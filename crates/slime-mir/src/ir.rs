pub use crate::ops::*;

#[cfg(test)]
mod relocation_tests {
    use super::*;
    use crate::span::Span;
    use crate::types::{FuncId, LocalId, Type};


    #[test]
    fn rekeys_direct_calls_and_table_callback_slots_or_rejects_missing_targets() {
        let span = Span::new(0, 10, 30);
        let mut function = Function::new("caller", Type::Unit, span);
        let block = function.add_block();
        function.block_mut(block).push(Statement::TableRetainMut {
            table: Place::local(LocalId(0)),
            callback: FuncId(2),
            extra_args: vec![Operand::FuncRef(FuncId(3))],
            span,
        });
        function.block_mut(block).push(Statement::TableForEachPairMut {
            table: Place::local(LocalId(0)),
            callback: FuncId(2),
            extra_args: Vec::new(),
            span,
        });
        function.block_mut(block).push(Statement::TablePairMut {
            table: Place::local(LocalId(0)),
            handle_a: Operand::FuncRef(FuncId(3)),
            handle_b: Operand::Const(ConstValue::U32(0)),
            callback: FuncId(2),
            extra_args: Vec::new(),
            span,
        });
        function.block_mut(block).set_term(Terminator::Call {
            callee: Operand::FuncRef(FuncId(2)),
            args: vec![Operand::FuncRef(FuncId(3))],
            dst: None,
            next: block,
            span,
        });
        let ids = std::collections::HashMap::from([(FuncId(2), FuncId(5)), (FuncId(3), FuncId(6))]);
        let mut mapped = function.clone();
        mapped.remap_function_ids(FuncId(7), &ids).expect("all references map");
        assert_eq!(mapped.id, FuncId(7));
        for statement in &mapped.blocks[0].stmts {
            match statement {
                Statement::TableRetainMut { callback, extra_args, .. } => {
                    assert_eq!(*callback, FuncId(5));
                    assert!(matches!(extra_args[0], Operand::FuncRef(FuncId(6))));
                }
                Statement::TableForEachPairMut { callback, .. }
                | Statement::TablePairMut { callback, .. } => assert_eq!(*callback, FuncId(5)),
                _ => unreachable!(),
            }
        }
        assert!(matches!(mapped.blocks[0].terminator, Terminator::Call { callee: Operand::FuncRef(FuncId(5)), .. }));
        let mut missing = function;
        assert!(missing.remap_function_ids(FuncId(7), &std::collections::HashMap::from([(FuncId(2), FuncId(5))])).is_none());
    }

    #[test]
    fn moves_every_function_location_and_rejects_foreign_spans() {
        let old = Span::new(3, 100, 150);
        let new = Span::new(3, 200, 250);
        let mut function = Function::new("f", Type::Unit, old);
        function.lexical_scopes.push(Span::new(3, 110, 140));
        function.carried_transfer.push(crate::semantics::Fact::proven(
            crate::semantics::TransferObligation {
                subject: "return".into(),
                requirement: crate::semantics::TransferRequirement::Send,
                status: crate::semantics::TransferStatus::Satisfied,
                detail: "()".into(),
            },
            Span::new(3, 105, 109),
            crate::semantics::FactOrigin::Declared,
        ));
        function.add_local("x", Type::U32, false, Span::new(3, 112, 113));
        let block = function.add_block();
        function.block_mut(block).push(Statement::StorageLive {
            local: LocalId(0),
            span: Span::new(3, 113, 114),
        });
        function.block_mut(block).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: Span::new(3, 145, 149),
        });

        let moved = function.relocated_source_spans(old, new).expect("all spans relocate");
        assert_eq!(moved.span, new);
        assert_eq!(moved.carried_transfer[0].span, Span::new(3, 205, 209));
        assert_eq!(moved.lexical_scopes, [Span::new(3, 210, 240)]);
        assert_eq!(moved.locals[0].span, Span::new(3, 212, 213));
        assert_eq!(moved.blocks[0].stmts[0].span(), Span::new(3, 213, 214));
        assert_eq!(moved.blocks[0].terminator.span(), Span::new(3, 245, 249));
        assert_eq!(function.span, old);

        let mut bad_transfer = function.clone();
        bad_transfer.carried_transfer[0].span = Span::new(3, 99, 100);
        assert!(bad_transfer.relocated_source_spans(old, new).is_none());

        function.locals[0].span = Span::new(3, 99, 100);
        assert!(function.relocated_source_spans(old, new).is_none());
    }

    #[test]
    fn dbg_byte_offset_label_blocks_span_relocation_when_moved() {
        let old = Span::new(3, 100, 150);
        let new = Span::new(3, 200, 250);
        let mut function = Function::new("f", Type::Unit, old);
        let block = function.add_block();
        function.block_mut(block).push(Statement::Assign {
            place: Place::local(LocalId(0)),
            rvalue: Rvalue::StaticBytes(b"dbg@112: ".to_vec()),
            span: Span::new(3, 112, 120),
        });
        assert!(function.can_relocate_source_spans(old, old));
        assert!(!function.can_relocate_source_spans(old, new));
        assert!(!function.relocate_source_spans_in_place(old, new));
        assert_eq!(function.span, old);
    }

    #[test]
    fn failed_relocation_leaves_function_spans_unmodified() {
        let old = Span::new(3, 100, 150);
        let new = Span::new(3, 200, 250);
        let mut function = Function::new("f", Type::Unit, old);
        function.lexical_scopes.push(Span::new(3, 110, 140));
        function.carried_transfer.push(crate::semantics::Fact::proven(
            crate::semantics::TransferObligation {
                subject: "return".into(),
                requirement: crate::semantics::TransferRequirement::Send,
                status: crate::semantics::TransferStatus::Satisfied,
                detail: "()".into(),
            },
            Span::new(3, 105, 109),
            crate::semantics::FactOrigin::Declared,
        ));
        function.add_local("x", Type::U32, false, Span::new(3, 112, 113));
        let block = function.add_block();
        function.block_mut(block).push(Statement::StorageLive {
            local: LocalId(0),
            span: Span::new(3, 113, 114),
        });
        function.block_mut(block).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: Span::new(3, 90, 95),
        });
        let before = function.clone();
        assert!(!function.relocate_source_spans_in_place(old, new));
        assert_eq!(function.span, before.span);
        assert_eq!(function.carried_transfer, before.carried_transfer);
        assert_eq!(function.lexical_scopes, before.lexical_scopes);
        assert_eq!(function.locals[0].span, before.locals[0].span);
        assert_eq!(
            function.blocks[0].stmts[0].span(),
            before.blocks[0].stmts[0].span()
        );
        assert_eq!(
            function.blocks[0].terminator.span(),
            before.blocks[0].terminator.span()
        );
    }
}
