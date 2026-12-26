//! T18 Cranelift JIT (`verify_memory: true`) vs `slime-vm` bit-exact parity for
//! `MirIntrinsic::{FAsinF32, FAcosF32, FAsinF64, FAcosF64}`.

use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_mir::{
    check_no_alloc, verify_module, Function, MirIntrinsic, Module, Operand, Place, Span,
    Terminator, Type,
};
use slime_vm::{Value, Vm};

fn sp() -> Span {
    Span::new(0, 0, 1)
}

fn add_unary_intr(m: &mut Module, name: &str, ty: Type, intr: MirIntrinsic) -> slime_mir::FuncId {
    let mut f = Function::new(name, ty.clone(), sp());
    f.add_param("x", ty, false, sp());
    f.intrinsic = Some(intr);
    m.add_function(f)
}

fn add_pub_wrapper(m: &mut Module, name: &str, ty: Type, target: slime_mir::FuncId) -> slime_mir::FuncId {
    let mut f = Function::new(name, ty.clone(), sp());
    f.is_pub = true;
    f.is_no_alloc = true;
    let x = f.add_param("x", ty.clone(), false, sp());
    let y = f.add_local("y", ty, false, sp());
    let b0 = f.add_block();
    let b1 = f.add_block();
    f.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(target),
        args: vec![Operand::copy_local(x)],
        dst: Some(Place::local(y)),
        next: b1,
        span: sp(),
    });
    f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(y), span: sp() });
    m.add_function(f)
}

#[test]
fn t18_asin_acos_jit_matches_vm_bit_exact() {
    let mut m = Module::new("t18_asin_acos_jit");
    let i_asinf = add_unary_intr(&mut m, "i_asinf", Type::F32, MirIntrinsic::FAsinF32);
    let i_acosf = add_unary_intr(&mut m, "i_acosf", Type::F32, MirIntrinsic::FAcosF32);
    let i_asin = add_unary_intr(&mut m, "i_asin", Type::F64, MirIntrinsic::FAsinF64);
    let i_acos = add_unary_intr(&mut m, "i_acos", Type::F64, MirIntrinsic::FAcosF64);

    let w_asinf = add_pub_wrapper(&mut m, "slime_asinf", Type::F32, i_asinf);
    let w_acosf = add_pub_wrapper(&mut m, "slime_acosf", Type::F32, i_acosf);
    let w_asin = add_pub_wrapper(&mut m, "slime_asin", Type::F64, i_asin);
    let w_acos = add_pub_wrapper(&mut m, "slime_acos", Type::F64, i_acos);
    m.entry_points = vec![w_asinf, w_acosf, w_asin, w_acos];

    verify_module(&m).expect("verify module");
    check_no_alloc(&m).expect("asin/acos allowed in @no_alloc");

    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(
        m.clone(),
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..JitOptions::default()
        },
    )
    .expect("compile jit");

    let f32_inputs: &[f32] = &[
        0.0, -0.0, 0.25, -0.25, 0.5, -0.5, 0.70710677, -0.70710677,
        0.99999994, -0.99999994, 1.0, -1.0, 1e-38, -1e-38,
        1.5, -1.5, f32::INFINITY, f32::NEG_INFINITY, f32::NAN,
    ];
    for &x in f32_inputs {
        let Value::F32(vs) = vm.call_by_name("slime_asinf", vec![Value::F32(x)]).expect("vm asinf") else { panic!() };
        let Value::F32(js) = jit.call_by_name("slime_asinf", vec![Value::F32(x)]).expect("jit asinf") else { panic!() };
        assert_eq!(vs.to_bits(), js.to_bits(), "asinf mismatch on {x}");

        let Value::F32(vc) = vm.call_by_name("slime_acosf", vec![Value::F32(x)]).expect("vm acosf") else { panic!() };
        let Value::F32(jc) = jit.call_by_name("slime_acosf", vec![Value::F32(x)]).expect("jit acosf") else { panic!() };
        assert_eq!(vc.to_bits(), jc.to_bits(), "acosf mismatch on {x}");
    }

    let f64_inputs: &[f64] = &[
        0.0, -0.0, 0.25, -0.25, 0.5, -0.5, std::f64::consts::FRAC_1_SQRT_2, -std::f64::consts::FRAC_1_SQRT_2,
        0.9999999999999999, -0.9999999999999999, 1.0, -1.0, 1e-300, -1e-300,
        1.5, -1.5, f64::INFINITY, f64::NEG_INFINITY, f64::NAN,
    ];
    for &x in f64_inputs {
        let Value::F64(vs) = vm.call_by_name("slime_asin", vec![Value::F64(x)]).expect("vm asin") else { panic!() };
        let Value::F64(js) = jit.call_by_name("slime_asin", vec![Value::F64(x)]).expect("jit asin") else { panic!() };
        assert_eq!(vs.to_bits(), js.to_bits(), "asin mismatch on {x}");

        let Value::F64(vc) = vm.call_by_name("slime_acos", vec![Value::F64(x)]).expect("vm acos") else { panic!() };
        let Value::F64(jc) = jit.call_by_name("slime_acos", vec![Value::F64(x)]).expect("jit acos") else { panic!() };
        assert_eq!(vc.to_bits(), jc.to_bits(), "acos mismatch on {x}");
    }
}
