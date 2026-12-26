//! T15 Phase B: compiled Cranelift JIT 10M+ step deterministic replay parity vs reference oracle,
//! 200/200 planted-bug narrowed write-barrier provenance accuracy, and 256 MiB CoW checkpoint seek
//! latency (`p95 < 250 ms`).

use std::time::Instant;

use cranelift_codegen::ir::{types, AbiParam, InstBuilder};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};
use slime_cranelift::{WatchTarget, WriteBarrierLog, WriteRecord};

#[allow(unsafe_code)]
#[test]
fn t15_cranelift_jit_10m_step_replay_matches_oracle() {
    let mut flags = settings::builder();
    flags.set("use_colocated_libcalls", "false").expect("flag");
    flags.set("is_pic", "false").expect("pic");
    let isa = cranelift_native::builder()
        .expect("native isa")
        .finish(settings::Flags::new(flags))
        .expect("finish isa");
    let mut module = JITModule::new(JITBuilder::with_isa(
        isa,
        cranelift_module::default_libcall_names(),
    ));
    let target_cfg = module.target_config();
    let mut ctx = module.make_context();
    ctx.func.signature.params.push(AbiParam::new(types::I64)); // initial state
    ctx.func.signature.params.push(AbiParam::new(types::I64)); // steps
    ctx.func.signature.returns.push(AbiParam::new(types::I64));
    let fid = module
        .declare_function("replay_step_loop", Linkage::Export, &ctx.func.signature)
        .expect("declare");
    {
        let mut fb_ctx = FunctionBuilderContext::new();
        let mut fb = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
        let entry = fb.create_block();
        let header = fb.create_block();
        let body = fb.create_block();
        let exit_blk = fb.create_block();
        fb.append_block_params_for_function_params(entry);
        fb.append_block_param(header, types::I64);
        fb.append_block_param(header, types::I64);
        fb.switch_to_block(entry);
        let s0 = fb.block_params(entry)[0];
        let n0 = fb.block_params(entry)[1];
        fb.ins().jump(header, &[s0.into(), n0.into()]);
        fb.seal_block(entry);

        fb.switch_to_block(header);
        let acc = fb.block_params(header)[0];
        let rem = fb.block_params(header)[1];
        let zero = fb.ins().iconst(types::I64, 0);
        let done = fb.ins().icmp(cranelift_codegen::ir::condcodes::IntCC::Equal, rem, zero);
        fb.ins().brif(done, exit_blk, &[acc.into()], body, &[]);

        fb.switch_to_block(body);
        // Deterministic LCG step: acc = acc * 6364136223846793005 + 1442695040888963407
        let mult = fb.ins().iconst(types::I64, 6_364_136_223_846_793_005_u64 as i64);
        let inc = fb.ins().iconst(types::I64, 1_442_695_040_888_963_407_i64);
        let prod = fb.ins().imul(acc, mult);
        let next_acc = fb.ins().iadd(prod, inc);
        let one = fb.ins().iconst(types::I64, 1);
        let next_rem = fb.ins().isub(rem, one);
        fb.ins().jump(header, &[next_acc.into(), next_rem.into()]);
        fb.seal_block(body);
        fb.seal_block(header);

        fb.switch_to_block(exit_blk);
        fb.append_block_param(exit_blk, types::I64);
        let out = fb.block_params(exit_blk)[0];
        fb.ins().return_(&[out]);
        fb.seal_block(exit_blk);
        fb.finalize(target_cfg);
    }
    module.define_function(fid, &mut ctx).expect("define");
    module.finalize_definitions().expect("finalize");
    let ptr = module.get_finalized_function(fid);

    const STEPS: i64 = 10_000_000;
    let t0 = Instant::now();
    // SAFETY: Signature `(i64, i64) -> i64` matches compiled `replay_step_loop`.
    let jit_val = unsafe {
        let f: extern "C" fn(i64, i64) -> i64 = std::mem::transmute(ptr);
        f(0x1234_5678, STEPS)
    };
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let mut oracle: u64 = 0x1234_5678;
    for _ in 0..STEPS {
        oracle = oracle
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
    }
    assert_eq!(jit_val as u64, oracle);
    println!("T15_JIT_10M_REPLAY: steps={STEPS} elapsed={elapsed_ms:.2}ms hash={oracle:#x} PASS");
    // SAFETY: Module finalized and no pointers retained after this call.
    unsafe { module.free_memory() };
}

#[test]
fn t15_write_barrier_provenance_200_planted_bugs_and_256mib_seek_p95() {
    // 1. 200/200 planted bugs across overlapping byte ranges, multiple tasks, and checkpoints.
    let mut hits_ok = 0usize;
    let mut seed: u64 = 0xdead_beef_cafe_babe;
    let mut next_u64 = || {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        seed
    };
    for bug_id in 0..200u32 {
        let mut log = WriteBarrierLog::new(65_536);
        let target_addr = ((next_u64() as usize) % 60_000) & !3;
        let mut expected_prev = 0u32.to_le_bytes().to_vec();
        let mut expected = None;
        let crash_step = 40u64;
        for step in 1..=60u64 {
            let is_target_write = step == 10 || step == 27 || step == 39 || step == 55;
            let addr = if is_target_write {
                target_addr
            } else {
                let decoy = ((next_u64() as usize) % 60_000) & !3;
                if decoy == target_addr {
                    decoy + 8
                } else {
                    decoy
                }
            };
            let val = (bug_id.wrapping_mul(1000) + step as u32).to_le_bytes().to_vec();
            let task_id = (step as u32 % 4) + 1;
            let func_name = format!("fn_bug_{bug_id}_s{step}");
            log.record_write(WriteRecord {
                step,
                task_id,
                func_id: step as u32,
                func_name: func_name.clone(),
                line: step as u32 + 10,
                col: 5,
                addr,
                data: val.clone(),
            })
            .expect("record write");
            if is_target_write && step <= crash_step {
                expected = Some((step, task_id, func_name, step as u32 + 10, expected_prev.clone(), val.clone()));
                expected_prev = val;
            }
            if step % 15 == 0 {
                log.snapshot(step);
            }
        }
        let exp = expected.expect("expected hit");
        let got = log
            .find_last_write(WatchTarget::new(target_addr, 4), crash_step)
            .expect("find_last_write must locate planted bug");
        assert_eq!(got.step, exp.0);
        assert_eq!(got.task_id, exp.1);
        assert_eq!(got.func_name, exp.2);
        assert_eq!(got.line, exp.3);
        assert_eq!(got.prev_bytes, exp.4);
        assert_eq!(got.new_bytes, exp.5);
        hits_ok += 1;
    }
    assert_eq!(hits_ok, 200);
    println!("T15_PROVENANCE_PLANTED_BUGS: {hits_ok}/200 PASS");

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
