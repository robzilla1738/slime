//! An image cache owns its bytes independently of the module it scanned.
use slime_mir::{Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator, Type};
use slime_vm::{NullCapabilities, RefTarget, Value, VmImage, VmImageCache};

fn image_source(values: &[&[u8]]) -> Module {
    let mut module = Module::new("rebind");
    let sp = Span::synthetic();
    let ty = Type::Slice {
        elem: Box::new(Type::U32),
        mutable: false,
    };
    for (n, bytes) in values.iter().enumerate() {
        let mut f = Function::new(format!("bytes{n}"), ty.clone(), sp);
        let local = f.add_local("slice", ty.clone(), false, sp);
        let first = f.add_block();
        let last = f.add_block();
        f.block_mut(first).set_term(Terminator::Goto(last));
        f.block_mut(last).push(Statement::Assign {
            place: Place::local(local),
            rvalue: Rvalue::StaticBytes(bytes.to_vec()),
            span: sp,
        });
        f.block_mut(last).set_term(Terminator::Return {
            value: Operand::copy_local(local),
            span: sp,
        });
        module.add_function(f);
    }
    module
}

#[test]
fn rebind_after_source_drop_preserves_zero_length_prefixes_and_embedded_nuls() {
    let mut values: [&[u8]; 5] = [b"", b"a", b"a\0", b"a\0\xff", b"\xffa"];
    let cache = VmImageCache::new(&image_source(&values));
    values.reverse();
    let module = image_source(&values);
    let image = VmImage::from_cache(&module, &cache);
    drop(cache);
    for (f, expected) in module.functions.iter().zip(values) {
        let value = image
            .instantiate()
            .call(f.id, vec![], &mut NullCapabilities, None)
            .expect("execute cached function");
        let Value::Slice {
            target: RefTarget::StaticBytes { bytes, steps },
            start,
            len,
        } = value
        else {
            panic!("expected a static slice");
        };
        assert!(steps.is_empty());
        assert_eq!((start, len), (0, expected.len()));
        assert_eq!(bytes.as_ref(), expected);
    }
}
