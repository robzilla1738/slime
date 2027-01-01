//! A copied nested record contains inline array storage. The ordinal
//! chooses a different cell in each lane. A captured bias and a projected
//! read must see the parent, while the other lanes keep the old balance.
use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::MirIntrinsic;
use slime_vm::{NullCapabilities, Value, Vm};

const SOURCE: &str = r#"
@copy
struct Purse { cells: [u64; 3] }
@copy
struct Batch { purse: Purse, surcharge: u64 }

pub fn checksum(n: u64) -> u64 {
    let input = Batch { purse: Purse { cells: [3u64, 5u64, 11u64] }, surcharge: 7u64 }
    let bias = input.purse.cells[1usize] + 8u64
    let outputs = forks(input, n) |mut lane, i| {
        let pos = (i % 3u64).to_usize()
        lane.purse.cells[pos] = lane.purse.cells[pos] + bias + 2u64 * i
        lane.surcharge += lane.purse.cells[(2u64 - i % 3u64).to_usize()]
    }
    let mut sum = input.purse.cells[0usize] + input.purse.cells[1usize] + input.purse.cells[2usize] + input.surcharge
    let mut rank = 1u64
    for out in outputs {
        sum += rank * (out.purse.cells[0usize] + 2u64 * out.purse.cells[1usize] + 4u64 * out.purse.cells[2usize] + out.surcharge)
        rank += 1u64
    }
    sum
}
"#;

fn expected(n: u64) -> Value {
    let mut sum = 26u64;
    for i in 0..n {
        let pos = i % 3;
        let delta = 13 + 2 * i;
        let charge = match pos {
            0 => 18,
            1 => 12 + delta,
            _ => 10,
        };
        sum += (i + 1) * (57 + (1 << pos) * delta + charge);
    }
    Value::U64(sum)
}

#[test]
fn nested_array_snapshots_are_independent_and_stay_in_order() {
    let mut mir = compile_to_mir("projection.slime", SOURCE).expect("lower snapshots");
    verify_mir(&mut mir).expect("verify disjoint output");
    assert!(
        mir.functions
            .iter()
            .any(|f| matches!(&f.intrinsic, Some(MirIntrinsic::ParForReduce { .. }))),
        "missing dispatch"
    );
    let fid = mir.func_by_name("checksum").expect("entry").id;
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
    let mut vm = Vm::new(&mir);
    for n in [0, 1, 13, 2053, 0] {
        let args = vec![Value::U64(n)];
        let actual = vm
            .call(fid, args.clone(), &mut NullCapabilities, None)
            .expect("vm");
        assert_eq!(actual, expected(n), "vm n={n}");
        let actual = jit.call(fid, args, &mut NullCapabilities).expect("jit");
        assert_eq!(actual, expected(n), "jit n={n}");
    }
}

#[test]
fn dropping_nested_empty_and_reserved_children_counts_storage_separately() {
    let mut mir = compile_to_mir(
        "nested.slime",
        r#"
pub fn count() -> i32 {
    let mut rows: Vec<Vec<u64>> = Vec.with_capacity(3usize)
    let empty: Vec<u64> = Vec.with_capacity(0usize)
    let mut full: Vec<u64> = Vec.with_capacity(4usize)
    let spare: Vec<u64> = Vec.with_capacity(0usize)
    full.push(13u64)
    rows.push(empty)
    rows.push(full)
    rows.push(spare)
    rows.len().to_i32()
}
"#,
    )
    .expect("nested collection owners");
    verify_mir(&mut mir).expect("verified nested collection owners");
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
    let mut vm = Vm::new(&mir);
    assert_eq!(vm.call_by_name("count", vec![]).expect("vm"), Value::I32(3));
    assert_eq!(
        jit.call_by_name("count", vec![]).expect("jit"),
        Value::I32(3)
    );
    assert_eq!((vm.alloc_count, vm.free_count, vm.drop_count), (2, 2, 4));
    assert_eq!(
        (jit.alloc_count(), jit.free_count(), jit.drop_count()),
        (2, 2, 4)
    );
}
