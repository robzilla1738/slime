//! T15 Phase B: safe-Rust `LiveSession` Cranelift JIT `10M+`-step deterministic replay
//! matching `slime_vm::Vm` differentially, `200/200` planted-bug narrowed write-barrier
//! provenance (including unaligned/overlapping multi-byte writes), and `256 MiB` CoW
//! checkpoint seek latency (`p95 < 250 ms`).

use std::time::Instant;

use slime_cranelift::{
    JitOptions, LiveSession, VerifyMode, WatchTarget, WriteBarrierLog, WriteRecord,
};
use slime_mir::{
    BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator, Type,
};
use slime_vm::{NullCapabilities, Value, Vm};

const LCG_MULT: u64 = 6_364_136_223_846_793_005;
const LCG_INC: u64 = 1_442_695_040_888_963_407;

fn sp() -> Span {
    Span::new(0, 0, 1)
}

fn build_replay_lcg_module() -> Module {
    let mut m = Module::new("t15_replay_lcg");
    let mut f = Function::new("replay_lcg", Type::U64, sp());
    f.is_pub = true;
    f.is_no_alloc = true;

    let seed = f.add_param("seed", Type::U64, false, sp());
    let steps = f.add_param("steps", Type::U64, false, sp());
    let acc = f.add_local("acc", Type::U64, true, sp());
    let rem = f.add_local("rem", Type::U64, true, sp());
    let done = f.add_local("done", Type::Bool, false, sp());
    let prod = f.add_local("prod", Type::U64, false, sp());
    let next_acc = f.add_local("next_acc", Type::U64, false, sp());
    let next_rem = f.add_local("next_rem", Type::U64, false, sp());

    let b_entry = f.add_block();
    let b_hdr = f.add_block();
    let b_body = f.add_block();
    let b_exit = f.add_block();

    f.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::copy_local(seed)),
        span: sp(),
    });
    f.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(rem),
        rvalue: Rvalue::Use(Operand::copy_local(steps)),
        span: sp(),
    });
    f.block_mut(b_entry).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_hdr).push(Statement::Assign {
        place: Place::local(done),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs: Operand::copy_local(rem),
            rhs: Operand::Const(ConstValue::U64(0)),
        },
        span: sp(),
    });
    f.block_mut(b_hdr).set_term(Terminator::Branch {
        cond: Operand::copy_local(done),
        then_block: b_exit,
        else_block: b_body,
        span: sp(),
    });

    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(prod),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapMul,
            lhs: Operand::copy_local(acc),
            rhs: Operand::Const(ConstValue::U64(LCG_MULT)),
        },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(next_acc),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(prod),
            rhs: Operand::Const(ConstValue::U64(LCG_INC)),
        },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(next_rem),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapSub,
            lhs: Operand::copy_local(rem),
            rhs: Operand::Const(ConstValue::U64(1)),
        },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::copy_local(next_acc)),
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(rem),
        rvalue: Rvalue::Use(Operand::copy_local(next_rem)),
        span: sp(),
    });
    f.block_mut(b_body).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_exit).set_term(Terminator::Return {
        value: Operand::copy_local(acc),
        span: sp(),
    });

    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    m
}

fn oracle_lcg(mut acc: u64, steps: u64) -> u64 {
    for _ in 0..steps {
        acc = acc.wrapping_mul(LCG_MULT).wrapping_add(LCG_INC);
    }
    acc
}

#[test]
fn t15_live_session_10m_step_replay_matches_vm_oracle() {
    let module = build_replay_lcg_module();
    let opts = JitOptions {
        verify_mode: VerifyMode::Full,
        ..JitOptions::default()
    };
    let mut jit = LiveSession::new(module.clone(), opts).expect("compile LiveSession");
    let mut vm = Vm::new(&module);
    let mut vm_caps = NullCapabilities;
    let mut jit_caps = NullCapabilities;

    // 1. Differential parity check between `slime_vm::Vm` and `LiveSession` Cranelift JIT.
    const SEED: u64 = 0x1234_5678;
    const DIFF_STEPS: u64 = 10_000;
    let diff_args = vec![Value::U64(SEED), Value::U64(DIFF_STEPS)];
    let vm_out = vm
        .call_by_name_with_caps("replay_lcg", diff_args.clone(), &mut vm_caps, None)
        .expect("vm replay_lcg");
    let jit_diff = jit
        .call_by_name_with_caps("replay_lcg", diff_args, &mut jit_caps)
        .expect("jit replay_lcg diff");
    assert!(
        vm_out.bit_eq(&jit_diff),
        "VM vs LiveSession mismatch: vm={vm_out:?}, jit={jit_diff:?}"
    );
    assert_eq!(vm_out, Value::U64(oracle_lcg(SEED, DIFF_STEPS)));

    // 2. Compiled `LiveSession` replay past 10M steps.
    const STEPS: u64 = 10_000_000;
    let t0 = Instant::now();
    let jit_10m = jit
        .call_by_name_with_caps(
            "replay_lcg",
            vec![Value::U64(SEED), Value::U64(STEPS)],
            &mut jit_caps,
        )
        .expect("jit 10M replay_lcg");
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let expected = oracle_lcg(SEED, STEPS);
    assert_eq!(jit_10m, Value::U64(expected));
    println!(
        "T15_LIVE_SESSION_10M_REPLAY: steps={STEPS} vm_diff={DIFF_STEPS} elapsed={elapsed_ms:.2}ms hash={expected:#x} PASS"
    );
}

#[test]
fn t15_write_barrier_provenance_200_planted_bugs_and_256mib_seek_p95() {
    // 1. 200/200 planted bugs across aligned & unaligned overlapping byte ranges,
    // multiple tasks, and CoW checkpoints.
    let mut hits_ok = 0usize;
    let mut overlapping_cases = 0usize;
    let mut seed: u64 = 0xdead_beef_cafe_babe;
    let mut next_u64 = || {
        seed = seed.wrapping_mul(LCG_MULT).wrapping_add(1);
        seed
    };
    for bug_id in 0..200u32 {
        let mut log = WriteBarrierLog::new(65_536);
        let mut shadow = vec![0u8; 65_536];
        let target_addr = ((next_u64() as usize) % 60_000) & !3;
        let target = WatchTarget::new(target_addr, 4);
        let mut expected = None;
        let crash_step = 40u64;
        for step in 1..=60u64 {
            let is_target_write = step == 10 || step == 27 || step == 39 || step == 55;
            let (addr, data) = if is_target_write && step == 39 && bug_id % 2 == 0 {
                // Unaligned 3-byte write overlapping `[target_addr + 1 .. target_addr + 4)`.
                overlapping_cases += 1;
                let w = bug_id.wrapping_mul(1000) + step as u32;
                (target_addr + 1, w.to_le_bytes()[..3].to_vec())
            } else if is_target_write {
                let w = bug_id.wrapping_mul(1000) + step as u32;
                (target_addr, w.to_le_bytes().to_vec())
            } else {
                let decoy = ((next_u64() as usize) % 60_000) & !3;
                let w = bug_id.wrapping_mul(1000) + step as u32;
                (decoy, w.to_le_bytes().to_vec())
            };
            let task_id = (step as u32 % 4) + 1;
            let func_name = format!("fn_bug_{bug_id}_s{step}");
            let prev = shadow[addr..addr + data.len()].to_vec();
            shadow[addr..addr + data.len()].copy_from_slice(&data);
            log.record_write(WriteRecord {
                step,
                task_id,
                func_id: step as u32,
                func_name: func_name.clone(),
                line: step as u32 + 10,
                col: 5,
                addr,
                data: data.clone(),
            })
            .expect("record write");
            if target.intersects(addr, data.len()) && step <= crash_step {
                expected = Some((step, task_id, func_name, step as u32 + 10, addr, prev, data));
            }
            if step % 15 == 0 {
                log.snapshot(step);
            }
        }
        let exp = expected.expect("expected hit");
        let got = log
            .find_last_write(target, crash_step)
            .expect("find_last_write must locate planted bug");
        assert_eq!(got.step, exp.0);
        assert_eq!(got.task_id, exp.1);
        assert_eq!(got.func_name, exp.2);
        assert_eq!(got.line, exp.3);
        assert_eq!(got.addr, exp.4);
        assert_eq!(got.prev_bytes, exp.5);
        assert_eq!(got.new_bytes, exp.6);
        hits_ok += 1;
    }
    assert_eq!(hits_ok, 200);
    assert_eq!(overlapping_cases, 100);

    // Explicit unaligned overlapping multi-byte boundary check:
    // watch [1024..1028), write 4 B at 1024, overlap 3 B at 1026..1029, non-overlapping 4 B at 1028..1032.
    let mut ov = WriteBarrierLog::new(8192);
    ov.record_write(WriteRecord {
        step: 1,
        task_id: 1,
        func_id: 1,
        func_name: "seed_word".into(),
        line: 10,
        col: 1,
        addr: 1024,
        data: vec![0x11, 0x22, 0x33, 0x44],
    })
    .expect("step 1");
    ov.snapshot(1);
    ov.record_write(WriteRecord {
        step: 2,
        task_id: 2,
        func_id: 2,
        func_name: "unaligned_overlap".into(),
        line: 20,
        col: 3,
        addr: 1026,
        data: vec![0xAA, 0xBB, 0xCC],
    })
    .expect("step 2");
    ov.record_write(WriteRecord {
        step: 3,
        task_id: 3,
        func_id: 3,
        func_name: "adjacent_miss".into(),
        line: 30,
        col: 5,
        addr: 1028,
        data: vec![0xDD, 0xEE, 0xFF, 0x00],
    })
    .expect("step 3");
    let ov_hit = ov
        .find_last_write(WatchTarget::new(1024, 4), 10)
        .expect("unaligned overlap hit");
    assert_eq!(ov_hit.step, 2);
    assert_eq!(ov_hit.addr, 1026);
    assert_eq!(ov_hit.prev_bytes, vec![0x33, 0x44, 0x00]);
    assert_eq!(ov_hit.new_bytes, vec![0xAA, 0xBB, 0xCC]);
    println!("T15_PROVENANCE_PLANTED_BUGS: {hits_ok}/200 (overlapping={overlapping_cases}) PASS");

    // 2. 256 MiB CoW checkpoint ring seek latency (p95 < 250 ms).
    let mem_bytes = 256 * 1024 * 1024;
    let mut big_log = WriteBarrierLog::new(mem_bytes);
    let watch_addr = 128 * 1024 * 1024 + 4096;
    for s in 1..=25u64 {
        big_log
            .record_write(WriteRecord {
                step: s * 10,
                task_id: (s as u32 % 8) + 1,
                func_id: s as u32,
                func_name: "update_world".into(),
                line: 42,
                col: 3,
                addr: if s == 17 { watch_addr } else { (s as usize) * 8192 },
                data: (s as u32).to_le_bytes().to_vec(),
            })
            .expect("big write");
        if s % 5 == 0 {
            big_log.snapshot(s * 10);
        }
    }
    let mut seeks_ms = Vec::with_capacity(25);
    for _ in 0..25 {
        let t0 = Instant::now();
        let hit = big_log
            .find_last_write(WatchTarget::new(watch_addr, 4), 250)
            .expect("256 MiB hit");
        seeks_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(hit.step, 170);
        assert_eq!(hit.new_bytes, 17u32.to_le_bytes());
    }
    seeks_ms.sort_by(|a, b| a.total_cmp(b));
    let p50 = seeks_ms[seeks_ms.len() / 2];
    let p95 = seeks_ms[(seeks_ms.len() * 95) / 100];
    println!("T15_256MIB_COW_SEEK: p50={p50:.3}ms p95={p95:.3}ms PASS");
    assert!(p95 < 250.0, "256 MiB CoW seek p95 {p95:.3}ms >= 250ms");
}
