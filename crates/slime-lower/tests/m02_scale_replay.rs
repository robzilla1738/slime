//! A complete fixed window can reconstruct one constant scale from an
//! earlier saved result. Never use a stale definition on replay.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_mir::{layout::type_size_align, LayoutRule};
use slime_vm::{Value, Vm};

fn check(edit: &str, limit: &str, budget: usize) -> usize {
    let source = format!(
        "pub fn series(x:f64, n:i32)->f64 {{
        let mut y=x
        let mut i=0i32
        while i < {limit} {{
            let mut r=y.sqrt()
            {edit}
            y=g*y
            i+=1i32
        }}
        y
    }}"
    );
    let mut m = compile_to_mir("scale", &source).expect("source");
    let f = m.func_by_name("series").expect("series").id;
    let mut generate = |name: &str, memory_budget| {
        build_reverse_vjp(
            &mut m,
            f,
            &AutodiffOptions {
                generated_name: Some(name.into()),
                memory_budget,
                ..Default::default()
            },
        )
        .expect("VJP")
    };
    let full = generate("full", MemoryBudget::Unlimited);
    let bounded = generate("bounded", MemoryBudget::Bytes(budget));
    verify_mir(&mut m).expect("valid derivatives");
    let bytes: usize = m.functions[bounded.func_id.index()]
        .locals
        .iter()
        .filter(|l| {
            [
                "__ad_sv_",
                "__ad_pr_",
                "__ad_cp_buf",
                "__ad_win_buf",
                "__ad_exit_fr",
                "__ad_cur_fr",
                "__ad_ret_sv",
            ]
            .iter()
            .any(|p| l.name.starts_with(p))
        })
        .map(|l| {
            type_size_align(&m, &l.ty, LayoutRule::Abi)
                .expect("field layout")
                .0 as usize
        })
        .sum();
    assert_eq!(bounded.stats.estimated_tape_bytes, bytes);
    assert!(bytes <= budget && bounded.stats.tape_is_stack_only);
    let mut cost = 0;
    for x in [
        -0.,
        0.,
        -1.,
        f64::from_bits(1),
        1.,
        f64::INFINITY,
        f64::from_bits(0xfff0000000000001),
    ] {
        for seed in [-0., 0., 1., -1.5, f64::INFINITY, f64::NAN] {
            let args = vec![Value::F64(x), Value::I32(10), Value::F64(seed)];
            let reference = Vm::new(&m)
                .call_by_name(&full.func_name, args.clone())
                .expect("full");
            let mut vm = Vm::new(&m);
            let actual = vm.call_by_name(&bounded.func_name, args).expect("bounded");
            assert!(
                actual.bit_eq(&reference),
                "{x:?}, seed {seed:?}, {source}: {actual:?}, expected {reference:?}"
            );
            if x == 1. && seed == 1. {
                cost = vm.steps;
            }
        }
    }
    let window = bounded.stats.window_iters;
    eprintln!("{edit}, {limit}, {budget} B, {bytes} retained, {window} frames, {cost} steps");
    if window == 10 {
        // All ten frames fit. Neither direction needs a ring index.
        assert!(!m.functions[bounded.func_id.index()]
            .blocks
            .iter()
            .flat_map(|b| &b.stmts)
            .any(|stmt| matches!(
                stmt,
                slime_mir::Statement::Assign {
                    rvalue: slime_mir::Rvalue::BinaryOp {
                        op: slime_mir::BinOp::CheckedRem,
                        ..
                    },
                    ..
                }
            )));
    }
    window
}

#[test]
fn full_fixed_window_recomputes_only_the_original_scale() {
    for edit in ["let g=r*0.25f64", "let g=0.25f64*r"] {
        assert_eq!(check(edit, "10i32", 256), 10);
        assert_eq!(check(edit, "10i32", 224), 10);
        assert!(check(edit, "10i32", 223) < 10);
    }
}

#[test]
fn dynamic_trip_and_overwrites_keep_their_snapshots() {
    assert!(check("let g=r*0.25f64", "n", 256) < 10);
    assert!(check("let g=if i<5i32 {r*0.25f64} else {r*0.5f64}", "10i32", 256) < 10);
    assert!(check("r=y+1.0f64\nlet g=r*0.25f64", "10i32", 256) < 10);
    assert!(check("let mut g=r*0.25f64\ng=y+0.75f64", "10i32", 256) < 10);
}
