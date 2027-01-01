//! The counter is a read of execution state. It is never a caller-supplied value.
use slime_mir::{verify_module, Function, MirIntrinsic, Module, Span, Type};

fn snapshot(ret: Type, extra_arg: bool) -> Module {
    let mut module = Module::new("heap_observer");
    let mut reader = Function::new("snapshot", ret, Span::synthetic());
    if extra_arg {
        reader.add_param("fake", Type::U64, false, Span::synthetic());
    }
    reader.intrinsic = Some(MirIntrinsic::HeapAllocs);
    module.add_function(reader);
    module
}

#[test]
fn allocation_observer_requires_exact_signature() {
    verify_module(&snapshot(Type::U64, false)).expect("valid snapshot");
    for invalid in [snapshot(Type::U32, false), snapshot(Type::U64, true)] {
        let errors = verify_module(&invalid).expect_err("bad heap snapshot signature");
        assert!(errors.iter().any(|e| e.code == "E_BAD_INTRINSIC"));
    }
}
