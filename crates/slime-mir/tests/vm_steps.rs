//! The VM owns the step counter. Neither its value nor a write target
//! can be supplied by the caller.
use slime_mir::{verify_module, Function, MirIntrinsic, Module, Span, Type};

#[test]
fn validate_step_reader_signature() {
    for (ret, extra, valid) in [
        (Type::U64, false, true),
        (Type::U32, false, false),
        (Type::U64, true, false),
    ] {
        let mut module = Module::new("progress");
        let mut read = Function::new("steps", ret, Span::synthetic());
        read.intrinsic = Some(MirIntrinsic::VmSteps);
        if extra {
            read.add_param("count", Type::U64, false, Span::synthetic());
        }
        module.add_function(read);
        let result = verify_module(&module);
        if valid {
            result.expect("step counter must be readable");
        } else {
            let errors = result.expect_err("unexpected step signature");
            assert!(errors.iter().any(|e| e.code == "E_BAD_INTRINSIC"));
        }
    }
}
