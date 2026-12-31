//! Direct stores require a complete row with no intervening writes.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_mir::{AggregateKind, Rvalue, Statement};
use slime_vm::{Value, Vm};

fn series(bound: &str, edit: &str, bytes: usize, frames: usize) -> usize {
    let source = format!(
        "pub fn path(x:f64,n:i32)->f64 {{
        let mut y=x
        let mut z=x+1.0f64
        let mut i=0i32
        while i < {bound} {{
            let yy=y*y
            {edit}
            let r=(yy+z*z).sqrt()
            let k=0.25f64*r
            y=k*y
            z=k*z
            i+=1i32
        }}
        y+z
    }}"
    );
    let mut m = compile_to_mir("path", &source).expect("lower");
    let id = m.func_by_name("path").expect("function").id;
    let mut build = |name: &str, memory_budget| {
        build_reverse_vjp(
            &mut m,
            id,
            &AutodiffOptions {
                generated_name: Some(name.to_owned()),
                memory_budget,
                ..Default::default()
            },
        )
        .expect("VJP")
    };
    let direct = build("bounded", MemoryBudget::Bytes(bytes));
    let reference = build("reference", MemoryBudget::Unlimited);
    verify_mir(&mut m).expect("checked MIR");
    let f = &m.functions[direct.func_id.index()];
    let count=f.blocks.iter().flat_map(|b| &b.stmts).filter(|s|matches!(s,
       Statement::Assign {place,rvalue: Rvalue::Aggregate {kind:AggregateKind::Struct(_),..},..}
         if f.locals[place.local.index()].name=="__ad_win_buf" && !place.is_plain_local()
    )).count();
    let mut steps = 0;
    for x in [
        -0.,
        0.,
        1.,
        -1.,
        f64::from_bits(1),
        f64::INFINITY,
        f64::from_bits(0x7ff0000000000001),
    ] {
        for seed in [-0., 0., 1., -0.25, f64::NAN] {
            let args = vec![Value::F64(x), Value::I32(10), Value::F64(seed)];
            let want = Vm::new(&m)
                .call_by_name(&reference.func_name, args.clone())
                .expect("unlimited");
            let mut vm = Vm::new(&m);
            let got = vm.call_by_name(&direct.func_name, args).expect("bounded");
            assert!(got.bit_eq(&want), "{source}, {x:?}, {seed:?}");
            if x == 1. && seed == 1. {
                steps = vm.steps;
            }
        }
    }
    assert!(direct.stats.estimated_tape_bytes <= bytes);
    assert_eq!(direct.stats.window_iters, frames);
    eprintln!(
        "{bound} {edit:?} {bytes} bytes, {} retained in {} frames, {steps} steps, {count} direct",
        direct.stats.estimated_tape_bytes, direct.stats.window_iters
    );
    count
}

#[test]
fn fixed_rows_pack_once_only_when_complete() {
    assert_eq!(series("n", "", 352, 4), 0);
    assert_eq!(series("10i32", "", 320, 5), 0);
    assert_eq!(series("10i32", "y=y+1.0f64", 448, 10), 0);
    assert_eq!(series("10i32", "", 352, 10), 1);
}
