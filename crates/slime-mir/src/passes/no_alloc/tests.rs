use super::*;
use crate::{LocalId, StructId, Type};

const CALL: Span = Span::new(1, 5, 12);

fn caller(target: FuncId) -> Function {
    let mut root = Function::new("process", Type::Unit, CALL);
    root.is_no_alloc = true;
    let entry = root.add_block();
    let next = root.add_block();
    root.block_mut(entry).set_term(Terminator::Call {
        callee: Operand::FuncRef(target),
        args: vec![],
        dst: None,
        next,
        span: CALL,
    });
    root
}

#[test]
fn unwind_only_drop_glue_is_part_of_the_allocation_graph() {
    let mut m = Module::new("cleanup");
    let safe = m.add_function(Function::new("work", Type::Unit, CALL));
    let mut drop = Function::new("cleanup", Type::Unit, Span::new(2, 20, 23));
    drop.intrinsic = Some(MirIntrinsic::AtomicU64New);
    let cleanup = m.add_function(drop);
    let root = m.add_function(caller(safe));
    assert!(check_no_alloc(&m).is_ok());
    let f = &mut m.functions[root.index()];
    f.call_cleanup
        .insert(f.blocks[0].id, vec![(LocalId(0), cleanup)]);
    let diagnostics = check_no_alloc(&m).expect_err("unwind cleanup must be checked");
    assert_eq!(diagnostics.len(), 1);
    assert!(diagnostics[0].message.contains("process -> cleanup"));
    assert!(diagnostics[0].message.contains("AtomicNew"));
}

#[test]
fn dynamic_dispatch_and_drop_point_to_the_call_not_the_synthetic_shim() {
    let fat_struct = StructId(0);
    for op in [
        MirIntrinsic::FatPtrCall {
            fat_struct,
            method_index: 0,
            consumes: false,
        },
        MirIntrinsic::FatPtrDrop { fat_struct },
    ] {
        let mut m = Module::new("dynamic");
        let mut shim = Function::new("dispatch", Type::Unit, Span::synthetic());
        shim.intrinsic = Some(op);
        let target = m.add_function(shim);
        let root = m.add_function(caller(target));
        let paths = allocation_paths(&m, &m.functions[root.index()]);
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].kind, "IndirectCall");
        assert_eq!(paths[0].hops, [(root, CALL), (target, CALL)]);
    }
}

#[test]
fn tasks_include_both_normal_and_cancellation_edges() {
    let mut spawn = Function::new("spawn", Type::Unit, CALL);
    spawn.intrinsic = Some(MirIntrinsic::TaskSpawn {
        task_fn: FuncId(1),
        on_cancel: Some(FuncId(2)),
        discard: None,
    });
    let (direct, indirect) = callees_of(&spawn);
    assert!(indirect.is_empty());
    assert_eq!(direct, [(FuncId(1), CALL), (FuncId(2), CALL)]);
}
