use super::*;
use crate::span::Span;
use crate::types::{TrapCode, Type};

fn chain() -> Function {
    let mut f = Function::new("jumps", Type::Unit, Span::new(1, 10, 50));
    let entry = f.add_block();
    let hop = f.add_block();
    let trap = f.add_block();
    f.block_mut(entry).set_term(Terminator::Goto(hop));
    f.block_mut(hop).set_term(Terminator::Goto(trap));
    f.block_mut(trap).set_term(Terminator::Trap {
        code: TrapCode::IntegerOverflow,
        span: Span::new(1, 29, 41),
    });
    f
}

#[test]
fn entry_and_trap_keep_their_source_locations() {
    let mut f = chain();
    let trap = f.blocks[2].terminator.clone();
    join_blocks(&mut f);
    assert_eq!(f.entry_block, BlockId(0));
    assert_eq!(f.blocks.len(), 2);
    assert_eq!(f.blocks[0].terminator, Terminator::Goto(BlockId(1)));
    assert_eq!(f.blocks[1].terminator, trap);
}

#[test]
fn preserve_disconnected_code_and_mapped_blocks() {
    let mut dead = chain();
    dead.add_block();
    let mut alternate = chain();
    alternate.entry_block = BlockId(1);
    alternate.blocks[1].set_term(Terminator::Goto(BlockId(0)));
    alternate.blocks[0].set_term(Terminator::Goto(BlockId(2)));
    let mut debug = chain();
    debug.lexical_scopes.push(Span::new(1, 12, 48));
    let mut cleanup = chain();
    cleanup.call_cleanup.insert(BlockId(1), Vec::new());
    let mut trap = chain();
    trap.trap_cleanup.insert(BlockId(1), BlockId(2));
    for mut f in [dead, alternate, debug, cleanup, trap] {
        let original = f.clone();
        join_blocks(&mut f);
        assert_eq!(f, original);
    }
}

#[test]
fn empty_cycle_remains_an_infinite_loop() {
    let mut f = chain();
    f.blocks[2].set_term(Terminator::Goto(BlockId(1)));
    join_blocks(&mut f);
    assert_eq!(f.blocks.len(), 2);
    assert_eq!(f.blocks[1].terminator, Terminator::Goto(BlockId(1)));
}

#[test]
fn switch_and_call_resolve_to_the_same_trap() {
    use crate::ir::{ConstValue, Operand};
    use crate::types::FuncId;
    let mut f = chain();
    let call = f.add_block();
    let span = Span::new(1, 18, 23);
    let trap = f.blocks[2].terminator.clone();
    f.block_mut(call).set_term(Terminator::Call {
        callee: Operand::FuncRef(FuncId(4)),
        args: vec![],
        dst: None,
        next: BlockId(1),
        span,
    });
    f.block_mut(BlockId(0)).set_term(Terminator::SwitchInt {
        discr: Operand::Const(ConstValue::U32(1)),
        targets: vec![(1, call)],
        otherwise: BlockId(1),
        span,
    });
    join_blocks(&mut f);
    assert_eq!(f.blocks.len(), 3);
    let Terminator::SwitchInt {
        targets,
        otherwise,
        span: choice,
        ..
    } = &f.blocks[0].terminator
    else {
        panic!("switch must remain")
    };
    assert_eq!(*choice, span);
    assert_eq!(targets.len(), 1);
    let Terminator::Call {
        next, span: site, ..
    } = f.blocks[targets[0].1.index()].terminator
    else {
        panic!("call must remain")
    };
    assert_eq!(site, span);
    assert_eq!(next, *otherwise);
    assert_eq!(f.blocks[next.index()].terminator, trap);
}
