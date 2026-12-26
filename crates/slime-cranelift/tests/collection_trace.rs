//! Compare identity through direct ABI moves, conversions, and nested release.
use slime_cranelift::{JitOptions, LiveSession};
use slime_mir::*;
use slime_vm::{
    value::CollectionId::{Columns, Table},
    Vm,
};

#[test]
fn nested_releases_follow_row_order_and_preserve_creation_kind() {
    let mut m = Module::new("collection_trace");
    let scalar = m.add_table_type("scalar", Type::I32);
    let table = m.add_table("scalar", scalar);
    let nested = m.add_table_type("nested", Type::Columns(scalar));
    m.table_types[nested.index()].buffer = Some(BufferLayout { narrow_bits: None });
    let rows = m.add_table("rows", nested);
    let span = Span::synthetic();
    let mut f = Function::new("run", Type::Unit, span);
    f.is_pub = true;
    let block = f.add_block();
    let mut assign = |name: &str, ty, rvalue| {
        let id = f.add_local(name, ty, true, span);
        f.block_mut(block).push(Statement::Assign {
            place: Place::local(id),
            rvalue,
            span,
        });
        id
    };
    let capacity = || Operand::Const(ConstValue::U32(2));
    let parent = assign(
        "rows",
        Type::Table(nested),
        Rvalue::TableNew {
            table_id: rows,
            capacity: capacity(),
        },
    );
    let a = assign(
        "a",
        Type::Table(scalar),
        Rvalue::TableNew {
            table_id: table,
            capacity: capacity(),
        },
    );
    let b = assign(
        "b",
        Type::Columns(scalar),
        Rvalue::ColumnsNew {
            elem_type: scalar,
            capacity: capacity(),
        },
    );
    let converted = assign(
        "converted",
        Type::Columns(scalar),
        Rvalue::TableIntoColumns {
            table: Place::local(a),
        },
    );
    let c = assign(
        "c",
        Type::Columns(scalar),
        Rvalue::ColumnsNew {
            elem_type: scalar,
            capacity: capacity(),
        },
    );
    let last = assign(
        "last",
        Type::Table(scalar),
        Rvalue::ColumnsIntoTable {
            columns: Place::local(c),
            table_id: table,
        },
    );
    for (name, child) in [("first", b), ("second", converted)] {
        assign(
            name,
            Type::Handle(rows),
            Rvalue::TableInsert {
                table: Place::local(parent),
                value: Operand::move_local(child),
            },
        );
    }
    for id in [parent, last] {
        f.block_mut(block).push(Statement::Drop {
            place: Place::local(id),
            span,
        });
    }
    f.block_mut(block).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    m.add_function(f);
    verify_all(&mut m).expect("verified fixture");

    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");
    assert!(jit.collection_releases().is_err());
    for base in [0, 4] {
        vm.trace_collections();
        jit.trace_collections();
        vm.call_by_name("run", vec![]).expect("VM");
        jit.call_by_name("run", vec![]).expect("JIT");
        let (count, releases) = jit.collection_releases().expect("complete JIT history");
        assert_eq!(
            (count, releases.as_slice()),
            vm.collection_releases().expect("VM history")
        );
        assert_eq!(count, base + 4);
        assert_eq!(
            &releases[base as usize..],
            &[
                Columns(base + 3),
                Table(base + 2),
                Table(base + 1),
                Columns(base + 4)
            ]
        );
    }
}
