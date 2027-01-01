//! Mix simultaneous slice captures with separate offsets and alignment.
#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

use slime_check::{Edition, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession};
use slime_vm::{Value, Vm};

const INPUTS: &str = r#"
fn work(weights: [u16], corrections: [i32], salt: i32) -> i32 {
    let results = forks(10i32, 4103u64) |mut w, i| {
        w += weights[(i % 3u64).to_usize()].to_i32()
        w += corrections[(i % 2u64).to_usize()]
        w += salt
    }
    for i in 0usize..results.len() {
        let w = if i % 3usize == 0usize { 1001i32 } else if i % 3usize == 1usize { 2002i32 } else { 3003i32 }
        let c = if i % 2usize == 0usize { -6i32 } else { 23i32 }
        if results[i] != 14i32 + w + c { return -1i32 }
    }
    weights[1usize].to_i32() + corrections[0usize]
}
pub fn replay() -> i32 {
    let weights = [30000u16,1001u16,2002u16,3003u16,40000u16]
    let corr = [98i32,99i32,-6i32,23i32,101i32]
    work(weights[1usize..4usize], corr[2usize..4usize], 4i32)
}
"#;

#[test]
fn mixed_offsets_are_still_partitioned() {
    let m = support::compile_mir_opts(
        "offsets",
        INPUTS,
        PointerWidth::W64,
        Edition::V05,
        None,
        false,
    );
    let n = m
        .functions
        .iter()
        .filter(|f| {
            matches!(&f.intrinsic,
                Some(slime_mir::MirIntrinsic::ParForReduce { disjoint_writes: Some(w), .. })
                if w.write_fields.len() == 1
            )
        })
        .count();
    assert_eq!(n, 1);
    support::run_4_backends_i32("offsets", INPUTS, &[("replay", 1996)], true);
}

#[test]
fn retained_capacity_does_not_count_as_replaced() {
    let source = r#"
pub fn grow() -> i32 {
    let mut names: Vec<u16> = Vec.with_capacity(4usize)
    names.push(900u16)
    names.reserve(0usize)
    names.reserve(4096usize)
    names.reserve(2usize)
    names.push(3u16)
    names[0usize].to_i32() + names[1usize].to_i32()
}
"#;
    let m = support::compile_mir_opts(
        "capacities",
        source,
        PointerWidth::W64,
        Edition::V05,
        None,
        false,
    );
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("grow", vec![]), Ok(Value::I32(903)));
    assert_eq!((vm.alloc_count, vm.free_count, vm.drop_count), (2, 2, 1));
    let mut jit = LiveSession::new(m.clone(), JitOptions::default().with_verify(true))
        .expect("compile capacity probe");
    assert_eq!(
        jit.call_by_name("grow", vec![]).expect("reserve"),
        Value::I32(903)
    );
    assert_eq!(
        (jit.alloc_count(), jit.free_count(), jit.drop_count()),
        (2, 2, 1)
    );
}
