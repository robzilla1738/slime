//! Complete loops keep a single entry snapshot and no unused placeholder writes.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_mir::Statement;
use slime_vm::{Value, Vm};

fn snapshots(bound: &str, n: i32, budget: usize) -> usize {
    let source = format!(
        "pub fn rotate(x:f32,n:i32)->f32 {{
        let mut y=x
        let mut i=0i32
        while i<{bound} {{
            let r=y.sqrt()
            let k=0.5f32*r
            y=k*y
            i+=1i32
        }}
        y
    }}"
    );
    let mut m = compile_to_mir("rot", &source).expect("source");
    let id = m.func_by_name("rotate").expect("function").id;
    let mut build = |name: &str, memory_budget| {
        build_reverse_vjp(
            &mut m,
            id,
            &AutodiffOptions {
                memory_budget,
                generated_name: Some(name.into()),
                ..Default::default()
            },
        )
        .expect("VJP")
    };
    let reference = build("full", MemoryBudget::Unlimited);
    let bounded = build("bounded", MemoryBudget::Bytes(budget));
    verify_mir(&mut m).expect("valid derivative");
    let f = &m.functions[bounded.func_id.index()];
    if bound == "10i32" && budget == 112 {
        assert_eq!(bounded.stats.checkpoint_slots, 1);
        assert_eq!(bounded.stats.window_iters, 10);
        assert_eq!(bounded.stats.estimated_tape_bytes, 112);
        let buf = f
            .locals
            .iter()
            .find(|l| l.name == "__ad_cp_buf")
            .expect("retained checkpoint");
        let slime_mir::Type::Array(ty, 1) = &buf.ty else {
            panic!("single slot")
        };
        // Constructing the singleton array uses the same single struct
        // temporary as zero-initializing the array before the change.
        assert_eq!(f.locals.iter().filter(|l| l.ty == **ty).count(), 1);
    } else {
        assert_eq!(bounded.stats.checkpoint_slots, 2);
        assert_eq!(bounded.stats.window_iters, 3);
        assert_eq!(bounded.stats.estimated_tape_bytes, 108);
    }
    let writes = f
        .blocks
        .iter()
        .flat_map(|b| &b.stmts)
        .filter(|s| {
            matches!(
                s,Statement::Assign{place,..} if f.locals[place.local.index()].name=="__ad_cp_buf"
            )
        })
        .count();
    assert!(bounded.stats.estimated_tape_bytes <= budget);
    let mut cost = 0;
    for x in [
        0.,
        -0.,
        0.75,
        -1.,
        f32::INFINITY,
        f32::from_bits(1),
        f32::from_bits(0xff800001),
    ] {
        for seed in [0., -0., 1., -1.5, f32::NAN] {
            let args = vec![Value::F32(x), Value::I32(n), Value::F32(seed)];
            let expect = Vm::new(&m)
                .call_by_name(&reference.func_name, args.clone())
                .expect("full");
            let mut vm = Vm::new(&m);
            let actual = vm.call_by_name(&bounded.func_name, args).expect("bounded");
            assert!(actual.bit_eq(&expect), "{bound} {x:?} {seed:?}");
            if x == 0.75 && seed == 1. {
                cost = vm.steps;
            }
        }
    }
    eprintln!(
        "{bound} n={n} limit={budget} retained={} rows={} slots={} writes={writes} steps={cost}",
        bounded.stats.estimated_tape_bytes,
        bounded.stats.window_iters,
        bounded.stats.checkpoint_slots
    );
    writes
}

#[test]
fn entry_snapshot_written_once_only_for_a_complete_fixed_loop() {
    for n in [0, 1, 10, 17] {
        assert!(snapshots("n", n, 112) >= 2);
    }
    assert_eq!(snapshots("0i32", 0, 112), 3);
    assert!(snapshots("10i32", 10, 111) >= 2);
    assert_eq!(snapshots("10i32", 10, 112), 1);
}
