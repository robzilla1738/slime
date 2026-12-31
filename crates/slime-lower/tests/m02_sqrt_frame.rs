//! Exercise both branches of the guarded square-root rule. Compare the
//! primal and seeded derivatives bitwise across repeated checkpoint replay.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{build_forward_jvp, build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_vm::{Value, Vm};

const STEPS: usize = 17;

fn normalized(x: f64) -> f64 {
    if x.is_nan() {
        f64::NAN
    } else {
        x
    }
}

fn chain(seed: f64, values: impl Iterator<Item = f64>, reverse: bool) -> f64 {
    values.fold(seed, |d, y| {
        if d == 0. {
            return 0.;
        }
        let next = normalized(d / (2. * y));
        if reverse {
            next + 0.
        } else {
            next
        }
    })
}

#[test]
fn repeated_square_roots_preserve_special_values_and_branch_costs() {
    let src = format!(
        "pub fn series(x:f64)->f64 {{
        let mut y=x
        let mut i=0i32
        while i < {STEPS}i32 {{
            y=y.sqrt()
            i+=1i32
        }}
        y
    }}"
    );
    let mut m = compile_to_mir("roots", &src).expect("source");
    let id = m.func_by_name("series").expect("series").id;
    let jvp = build_forward_jvp(&mut m, id, &Default::default()).expect("forward");
    let vjp = build_reverse_vjp(
        &mut m,
        id,
        &AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(192),
            ..Default::default()
        },
    )
    .expect("bounded reverse");
    assert_eq!(vjp.stats.checkpointed_loops, 1);
    assert!(vjp.stats.estimated_tape_bytes <= 192);
    assert!(vjp.stats.window_iters < STEPS);
    verify_mir(&mut m).expect("valid derivatives");
    let mut costs = [0; 2];
    for x in [
        -0.0_f64,
        0.,
        1.,
        -1.,
        f64::from_bits(1),
        f64::MAX,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::from_bits(0xfff0000000000037),
    ] {
        let mut values = Vec::new();
        let mut y = x;
        for _ in 0..STEPS {
            y = normalized(y.sqrt());
            values.push(y);
        }
        for seed in [-0., 0., 1., -1., f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
            let forward = chain(seed, values.iter().copied(), false);
            let reverse = chain(seed, values.iter().rev().copied(), true);
            for (index, (name, expected)) in [(&jvp.func_name, forward), (&vjp.func_name, reverse)]
                .into_iter()
                .enumerate()
            {
                let mut vm = Vm::new(&m);
                let result = vm
                    .call_by_name(name, vec![Value::F64(x), Value::F64(seed)])
                    .expect("seeded derivative");
                assert!(
                    result.bit_eq(&Value::Tuple(vec![Value::F64(y), Value::F64(expected)])),
                    "{index} x={x:?}, seed={seed:?}, got {result:?}, expected ({y:?},{expected:?})"
                );
                if x == 1. && seed == 1. {
                    costs[index] = vm.steps;
                }
            }
        }
    }
    eprintln!(
        "JVP/VJP {costs:?}, bytes {}, window {}",
        vjp.stats.estimated_tape_bytes, vjp.stats.window_iters
    );
    // Previously 354 and 1,489 with a nonzero seed. Require both
    // implementations to avoid redundant work on every trip.
    assert!(costs[0] <= 354 - STEPS as u64 && costs[1] <= 1489 - 2 * STEPS as u64);
}

#[test]
fn indexed_root_load_is_checked_before_a_zero_seed() {
    use slime_mir::autodiff::derivatives::{emit_forward_unop, EmitCtx};
    use slime_mir::{Function, Module, Operand, Place, Span, Terminator, TrapCode, Type, UnOp};
    use slime_vm::VmError;

    let span = Span::new(3, 7, 9);
    let mut f = Function::new("root", Type::F32, span);
    let results = f.add_param("roots", Type::Array(Box::new(Type::F32), 1), false, span);
    let i = f.add_param("index", Type::U32, false, span);
    let seed = f.add_param("seed", Type::F32, false, span);
    let entry = f.add_block();
    let mut ctx = EmitCtx::new(&mut f, entry, span);
    let tangent = emit_forward_unop(
        &mut ctx,
        UnOp::FSqrt,
        &Type::F32,
        &Type::F32,
        Operand::copy_local(seed),
        Some(Operand::copy_local(seed)),
        Operand::Copy(Place::local(results).index(i)),
    )
    .expect("sqrt tangent");
    let end = ctx.cur_bb;
    f.block_mut(end).set_term(Terminator::Return {
        value: tangent,
        span,
    });
    let mut m = Module::new("checked");
    m.add_function(f);
    verify_mir(&mut m).expect("valid guarded reads");
    for seed in [0.0, -0.0, 1.0] {
        let call = |index| {
            Vm::new(&m).call_by_name(
                "root",
                vec![
                    Value::Array(vec![Value::F32(0.)]),
                    Value::U32(index),
                    Value::F32(seed),
                ],
            )
        };
        let expected = if seed == 0. { 0. } else { f32::INFINITY };
        assert!(call(0).expect("in bounds").bit_eq(&Value::F32(expected)));
        assert!(
            matches!(call(1),Err(VmError::Trap{code:TrapCode::OutOfBounds,span:site,..}) if site==span)
        );
    }
}
