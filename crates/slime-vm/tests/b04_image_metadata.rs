//! The image cache must discover literals in every block while keeping the first step.
use std::sync::Arc;

use slime_mir::{Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator, Type};
use slime_vm::{NullCapabilities, RefTarget, Value, VmImage, VmImageCache};

fn reader(name: &str, step: bool, in_successor: bool, literal: &[u8]) -> Function {
    let span = Span::default();
    let ty = Type::Slice {
        mutable: false,
        elem: Box::new(Type::U32),
    };
    let mut f = Function::new(name, ty.clone(), span);
    f.is_step = step;
    let local = f.add_local("literal", ty, false, span);
    let entry = f.add_block();
    let exit = f.add_block();
    f.block_mut(if in_successor { exit } else { entry })
        .push(Statement::Assign {
            place: Place::local(local),
            rvalue: Rvalue::StaticBytes(literal.to_vec()),
            span,
        });
    f.block_mut(entry).set_term(Terminator::Goto(exit));
    f.block_mut(exit).set_term(Terminator::Return {
        value: Operand::copy_local(local),
        span,
    });
    f
}

#[test]
fn shared_literals_cross_functions_and_blocks() {
    let mut module = Module::new("image");
    let first = module.add_function(reader("first", false, false, b"ab\0"));
    let step = module.add_function(reader("step", true, true, b"abc"));
    let last = module.add_function(reader("last", true, true, b"ab\0"));
    let cache = VmImageCache::new(&module);
    let image = VmImage::from_cache(&module, &cache);
    assert_eq!(image.default_step(), Some(step));

    let read = |id| {
        let result = image
            .instantiate()
            .call(id, Vec::new(), &mut NullCapabilities, None)
            .expect("cached call");
        let Value::Slice {
            target: RefTarget::StaticBytes { bytes, .. },
            start: 0,
            len: 3,
        } = result
        else {
            panic!("expected a three-byte static slice");
        };
        bytes
    };
    let early = read(first);
    assert_eq!(&*early, b"ab\0");
    assert_eq!(&*read(step), b"abc");
    assert!(Arc::ptr_eq(&early, &read(last)));
}
