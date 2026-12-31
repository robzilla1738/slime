//! Complete rows stay immutable while a single reverse iteration reads them.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_mir::{Operand, Projection, Rvalue, Statement};
use slime_vm::{Value, Vm};

fn projection_count(bound: &str, budget: usize, rows: usize, bytes: usize) -> usize {
    let code = format!(
        "pub fn sequence(x:f32,n:i32)->f32 {{
        let mut y=x
        let mut i=0i32
        while i<{bound} {{
            let r=y.sqrt()
            let k=r*0.25f32
            y=k*y
            i+=1i32
        }}
        y
    }}"
    );
    let mut m = compile_to_mir("seq", &code).expect("series");
    let f = m.func_by_name("sequence").expect("sequence").id;
    let mut build = |name: &str, memory_budget| {
        build_reverse_vjp(
            &mut m,
            f,
            &AutodiffOptions {
                memory_budget,
                generated_name: Some(name.into()),
                ..Default::default()
            },
        )
        .expect("valid derivative")
    };
    let full = build("reference", MemoryBudget::Unlimited);
    let rev = build("bounded", MemoryBudget::Bytes(budget));
    verify_mir(&mut m).expect("valid frame projections");
    let func = &m.functions[rev.func_id.index()];
    let fields = func
        .blocks
        .iter()
        .flat_map(|b| &b.stmts)
        .filter(|s| {
            let Statement::Assign {
                rvalue: Rvalue::BinaryOp { lhs, rhs, .. },
                ..
            } = s
            else {
                return false;
            };
            [lhs, rhs].iter().any(|op| {
                matches!(op,Operand::Copy(p)
            if func.locals[p.local.index()].name=="__ad_win_buf" &&
            matches!(p.projections.as_slice(),[Projection::Index(_),Projection::Field(_)]))
            })
        })
        .count();
    assert_eq!(rev.stats.estimated_tape_bytes, bytes);
    assert_eq!(rev.stats.window_iters, rows);
    assert!(bytes <= budget);
    for x in [
        -0.,
        0.,
        f32::from_bits(1),
        0.5,
        2.,
        -1.,
        f32::INFINITY,
        f32::from_bits(0xff800001),
    ] {
        for seed in [-0., 0., 1., -1.5, f32::NAN] {
            let args = vec![Value::F32(x), Value::I32(10), Value::F32(seed)];
            let want = Vm::new(&m)
                .call_by_name(&full.func_name, args.clone())
                .expect("full");
            let mut vm = Vm::new(&m);
            let got = vm.call_by_name(&rev.func_name, args).expect("bounded");
            assert!(got.bit_eq(&want), "x={x:?}, seed={seed:?}");
            if x == 2. && seed == 1. {
                eprintln!(
                    "{bound} {budget} {} rows {} retained {fields} direct {} steps",
                    rev.stats.window_iters, rev.stats.estimated_tape_bytes, vm.steps
                );
            }
        }
    }
    fields
}

#[test]
fn only_complete_reverse_windows_read_fields_in_place() {
    assert_eq!(projection_count("n", 112, 3, 108), 0);
    assert_eq!(projection_count("10i32", 111, 3, 108), 0);
    assert!(projection_count("10i32", 112, 10, 112) > 0);
}
