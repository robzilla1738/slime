//! Distinguish a shared slice header from its backing array.
use slime_mir::*;

fn verify_rebind(mutate_owner: bool) -> Result<(), Vec<MirDiagnostic>> {
    let span = Span::synthetic();
    let mut f = Function::new("rebind", Type::U32, span);
    let array = Type::Array(Box::new(Type::U32), 2);
    let first = f.add_param("first", array.clone(), true, span);
    let second = f.add_param("second", array, true, span);
    let index = f.add_param("index", Type::U32, false, span);
    let header = f.add_local(
        "header",
        Type::Slice {
            mutable: false,
            elem: Box::new(Type::U32),
        },
        true,
        span,
    );
    let item = f.add_local(
        "item",
        Type::Ref {
            mutable: false,
            inner: Box::new(Type::U32),
        },
        false,
        span,
    );
    let entry = f.add_block();
    let view = |owner| Statement::Assign {
        place: Place::local(header),
        rvalue: Rvalue::Subslice {
            place: Place::local(owner),
            start: Operand::Const(ConstValue::U64(0)),
            end: Operand::Const(ConstValue::U64(2)),
            mutable: false,
        },
        span,
    };
    let block = f.block_mut(entry);
    block.push(view(first));
    block.push(Statement::Assign {
        place: Place::local(item),
        rvalue: Rvalue::Borrow {
            place: Place::local(header).index(index),
            mutable: false,
        },
        span,
    });
    if mutate_owner {
        block.push(Statement::Assign {
            place: Place::local(first).index(index),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(8))),
            span,
        });
    }
    block.push(view(second));
    block.set_term(Terminator::Return {
        value: Operand::Copy(Place::local(item).deref()),
        span,
    });
    let mut module = Module::new("header");
    module.add_function(f);
    verify_all(&mut module).map(|_| ())
}

#[test]
fn item_survives_shared_header_replacement() {
    verify_rebind(false).expect("the backing owner stays live");
}

#[test]
fn item_still_protects_original_array() {
    let errors = verify_rebind(true).expect_err("a borrowed item protects the original array");
    assert!(
        errors
            .iter()
            .any(|e| e.code == "E_ALIAS_CONFLICT" && e.message.contains("first")),
        "{errors:?}"
    );
}
