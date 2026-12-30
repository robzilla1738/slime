#![allow(clippy::unwrap_used, missing_docs)]
//! Comprehensive T03 offline decision replay test suite covering:
//! 1. Order commit capture on Host A -> SLMOFF01 -> disconnected Host B replay (zero live writes,
//!    exact failing step reproduction, receipt verification, causal order & checkpoints).
//! 2. Interrupted upload capture -> full replay AND checkpoint-resume replay -> denied live socket.
//! 3. Missed wake defect: serial execution passes, bounded Flanagan-Godefroid DPOR with fair
//!    schedule model and visible SearchBound finds the exact interleaving while pruning independent
//!    background permutations.
//! 4. Real VM multi-task seeded ordering defect caught by `explore_offline_vm_orders`.
//! 5. Anti-injection invariant (internal/pure namespaces rejected everywhere).
//! 6. Re-evaluating patched logic against same external inputs + flagging changed requests,
//!    unrecorded effects, skipped effects, task-id shifts, and causal violations.
//! 7. Honest coverage claims (missing native interleavings & bound hits never marked exhaustive).
//! 8. Adversarial SLMOFF01 codec & SIMSCH01 bounds validation.

use slime_mir::{
    BasicBlock, BinOp, ConstValue, FuncId, Function, LocalId, MirIntrinsic, Module, Operand, Place,
    Rvalue, Span, Statement, Terminator, TrapCode, Type,
};
use slime_replay::sim::{decode_sim_schedule_from_slimerun, SimEvent};
use slime_replay::slimerun::{ReplayFidelity, SlimerunArchive, SlimerunHeader, SLMRUN_VERSION};
use slime_replay::task_orders::offline::{
    args_sha256, decode_bundle_bin, encode_bundle_bin, is_forbidden_internal_cap, CheckpointEntry,
    Completeness, DenyByDefaultReplayHost, EffectAnnotation, EffectClass, FairnessPolicy,
    OfflineDecisionBundle, RecordedEffect, RecordingHost, ReplayDivergence, ReplayMatchMode,
    ReplayValue, ScheduleModel, ScheduleRecord, SearchBound, MAX_OFFLINE_STRING_LEN,
    MAX_OFFLINE_VALUE_DEPTH, OFFLINE_BUNDLE_MAGIC, OFFLINE_BUNDLE_VERSION,
};
use slime_replay::task_orders::por::{
    explore_offline_vm_orders, explore_por, reconstruct_causal_order, replay_bundle_on_vm,
    CausalLinkKind, SchedStep,
};
use slime_replay::task_orders::OrderError;
use slime_vm::{snapshot_world, CapabilityProvider, Value, Vm};

fn sp(s: u32, e: u32) -> Span {
    Span::new(0, s, e)
}

fn test_digest(label: &[u8]) -> [u8; 32] {
    args_sha256(&[ReplayValue::Bytes(label.to_vec())])
}

fn cap_call(
    bb: &mut BasicBlock,
    cap: &str,
    method: &str,
    args: Vec<Operand>,
    dst: Option<Place>,
    span: Span,
) {
    bb.push(Statement::CapabilityCall {
        cap: cap.into(),
        method: method.into(),
        args,
        dst,
        span,
    });
}

fn add_intr(
    m: &mut Module,
    name: &str,
    params: Vec<(&str, Type, bool)>,
    ret: Type,
    intr: MirIntrinsic,
) -> FuncId {
    let mut f = Function::new(name, ret, Span::synthetic());
    for (pname, pty, is_ref) in params {
        f.add_param(pname, pty, is_ref, Span::synthetic());
    }
    f.intrinsic = Some(intr);
    m.add_function(f)
}

fn call_ret(
    f: &mut Function,
    bb: slime_mir::BlockId,
    callee: FuncId,
    args: Vec<Operand>,
    dst: Option<LocalId>,
    next: slime_mir::BlockId,
) {
    f.block_mut(bb).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args,
        dst: dst.map(Place::local),
        next,
        span: Span::synthetic(),
    });
}

/// Host A live simulated provider for order commit, upload, and wake scenarios.
struct HostALiveProvider {
    live_writes: u64,
    next_clock: u64,
    rng_seq: u64,
    stock: i64,
    upload_chunk_fail: bool,
    committed_orders: Vec<(u64, u64)>,
    uploaded_chunks: Vec<u32>,
}

impl HostALiveProvider {
    fn new(stock: i64, upload_chunk_fail: bool) -> Self {
        Self {
            live_writes: 0,
            next_clock: 1_700_000_000_000,
            rng_seq: 0x1234_5678_9abc_def0,
            stock,
            upload_chunk_fail,
            committed_orders: Vec::new(),
            uploaded_chunks: Vec::new(),
        }
    }
}

impl CapabilityProvider for HostALiveProvider {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        match (cap, method) {
            ("Clock", "now_ns") => {
                let t = self.next_clock;
                self.next_clock += 1_000_000;
                Ok(Value::U64(t))
            }
            ("Random", "next_u64") => {
                let r = self.rng_seq;
                self.rng_seq = self
                    .rng_seq
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1);
                Ok(Value::U64(r))
            }
            ("Db", "query_stock") => Ok(Value::I64(self.stock)),
            ("Db", "commit") => {
                self.live_writes += 1;
                let qty = match args.first() {
                    Some(Value::I64(n)) => *n,
                    _ => return Err(TrapCode::Panic),
                };
                let token = match args.get(1) {
                    Some(Value::U64(n)) => *n,
                    _ => return Err(TrapCode::Panic),
                };
                self.stock -= qty;
                self.committed_orders.push((qty as u64, token));
                Ok(Value::I64(self.stock))
            }
            ("Upload", "start") => {
                self.live_writes += 1;
                Ok(Value::U64(77))
            }
            ("Upload", "put_chunk") => {
                self.live_writes += 1;
                let chunk = match args.get(1) {
                    Some(Value::U32(c)) => *c,
                    _ => return Err(TrapCode::Panic),
                };
                if chunk == 1 && self.upload_chunk_fail {
                    return Err(TrapCode::Panic);
                }
                self.uploaded_chunks.push(chunk);
                Ok(Value::U32(chunk + 1))
            }
            _ => Err(TrapCode::MissingCapability),
        }
    }
}

/// Builds MIR for `order_commit(qty: i64) -> i64`.
fn build_order_commit_module(guard_oversell: bool, commit_qty_delta: i64) -> Module {
    let mut m = Module::new("order_commit");
    let mut f = Function::new("order_commit", Type::I64, sp(0, 200));
    let qty = f.add_param("qty", Type::I64, false, sp(0, 3));
    let stock = f.add_local("stock", Type::I64, false, sp(4, 9));
    let ts = f.add_local("ts", Type::U64, false, sp(10, 12));
    let tok = f.add_local("tok", Type::U64, false, sp(13, 16));
    let rem = f.add_local("rem", Type::I64, false, sp(17, 20));
    let adj_qty = f.add_local("adj_qty", Type::I64, false, sp(21, 28));
    let ok = f.add_local("ok", Type::Bool, false, sp(29, 31));
    let can_sell = f.add_local("can_sell", Type::Bool, false, sp(32, 40));

    let b0 = f.add_block();
    let b_commit = f.add_block();
    let b_reject = f.add_block();

    {
        let bb = f.block_mut(b0);
        cap_call(bb, "Db", "query_stock", vec![], Some(Place::local(stock)), sp(10, 20));
        cap_call(bb, "Clock", "now_ns", vec![], Some(Place::local(ts)), sp(21, 30));
        cap_call(bb, "Random", "next_u64", vec![], Some(Place::local(tok)), sp(31, 40));
        bb.push(Statement::Assign {
            place: Place::local(adj_qty),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(qty),
                rhs: Operand::Const(ConstValue::I64(commit_qty_delta)),
            },
            span: sp(41, 45),
        });
        if guard_oversell {
            bb.push(Statement::Assign {
                place: Place::local(can_sell),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::Ge,
                    lhs: Operand::copy_local(stock),
                    rhs: Operand::copy_local(adj_qty),
                },
                span: sp(46, 50),
            });
            bb.set_term(Terminator::Branch {
                cond: Operand::copy_local(can_sell),
                then_block: b_commit,
                else_block: b_reject,
                span: sp(51, 55),
            });
        } else {
            bb.set_term(Terminator::Goto(b_commit));
        }
    }
    {
        let bb = f.block_mut(b_commit);
        cap_call(
            bb,
            "Db",
            "commit",
            vec![Operand::copy_local(adj_qty), Operand::copy_local(tok)],
            Some(Place::local(rem)),
            sp(60, 70),
        );
        bb.push(Statement::Assign {
            place: Place::local(ok),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Ge,
                lhs: Operand::copy_local(rem),
                rhs: Operand::Const(ConstValue::I64(0)),
            },
            span: sp(71, 75),
        });
        bb.push(Statement::Assert {
            cond: Operand::copy_local(ok),
            code: TrapCode::AssertFailed,
            span: sp(76, 80),
        });
        bb.set_term(Terminator::Return {
            value: Operand::copy_local(rem),
            span: sp(81, 85),
        });
    }
    {
        let bb = f.block_mut(b_reject);
        bb.set_term(Terminator::Return {
            value: Operand::Const(ConstValue::I64(-1)),
            span: sp(86, 90),
        });
    }
    m.add_function(f);
    m
}

/// Builds MIR for `run_upload(start_chunk: u32) -> u32`.
fn build_upload_module(extra_live_net: bool) -> Module {
    let mut m = Module::new("upload");
    let mut f = Function::new("run_upload", Type::U32, sp(0, 200));
    let start_chunk = f.add_param("start_chunk", Type::U32, false, sp(0, 11));
    let uid = f.add_local("uid", Type::U64, false, sp(12, 15));
    let c0 = f.add_local("c0", Type::U32, false, sp(16, 18));
    let ts = f.add_local("ts", Type::U64, false, sp(19, 21));
    let jit = f.add_local("jit", Type::U64, false, sp(22, 25));
    let c1 = f.add_local("c1", Type::U32, false, sp(26, 28));
    let is_zero = f.add_local("is_zero", Type::Bool, false, sp(29, 36));

    let b0 = f.add_block();
    let b_full = f.add_block();
    let b_mid = f.add_block();
    {
        let bb = f.block_mut(b0);
        bb.push(Statement::Assign {
            place: Place::local(is_zero),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: Operand::copy_local(start_chunk),
                rhs: Operand::Const(ConstValue::U32(0)),
            },
            span: sp(1, 5),
        });
        bb.set_term(Terminator::Branch {
            cond: Operand::copy_local(is_zero),
            then_block: b_full,
            else_block: b_mid,
            span: sp(6, 10),
        });
    }
    {
        let bb = f.block_mut(b_full);
        cap_call(bb, "Upload", "start", vec![], Some(Place::local(uid)), sp(11, 20));
        cap_call(
            bb,
            "Upload",
            "put_chunk",
            vec![Operand::copy_local(uid), Operand::Const(ConstValue::U32(0))],
            Some(Place::local(c0)),
            sp(21, 30),
        );
        bb.set_term(Terminator::Goto(b_mid));
    }
    {
        let bb = f.block_mut(b_mid);
        cap_call(bb, "Clock", "now_ns", vec![], Some(Place::local(ts)), sp(31, 40));
        cap_call(bb, "Random", "next_u64", vec![], Some(Place::local(jit)), sp(41, 50));
        if extra_live_net {
            cap_call(bb, "Net", "send", vec![], None, sp(51, 60));
        }
        cap_call(
            bb,
            "Upload",
            "put_chunk",
            vec![Operand::Const(ConstValue::U64(77)), Operand::Const(ConstValue::U32(1))],
            Some(Place::local(c1)),
            sp(61, 70),
        );
        bb.set_term(Terminator::Return {
            value: Operand::copy_local(c1),
            span: sp(71, 75),
        });
    }
    m.add_function(f);
    m
}

/// Builds a two-task VM program with a missed-wake ordering defect:
/// - Default dispatch (task_arm first): sets 1 -> task_wake sees 1, sets 3 -> returns 3.
/// - Alternate dispatch (task_wake first): task_wake sees 0, sets 2 -> task_arm traps AssertFailed.
fn build_missed_wake_vm_module() -> Module {
    let mut m = Module::new("missed_wake_vm");
    let a_new = add_intr(&mut m, "a_new", vec![("v", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64New);
    let a_load = add_intr(&mut m, "a_load", vec![("h", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64Load);
    let a_store = add_intr(&mut m, "a_store", vec![("h", Type::U64, false), ("v", Type::U64, false)], Type::Unit, MirIntrinsic::AtomicU64Store);
    let s_new = add_intr(&mut m, "s_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let s_join = add_intr(&mut m, "s_join", vec![("s", Type::U64, false)], Type::I32, MirIntrinsic::TaskScopeJoin);

    let mut f_arm = Function::new("task_arm", Type::I32, sp(0, 100));
    let cell_a = f_arm.add_param("cell", Type::U64, false, sp(0, 4));
    let cur_a = f_arm.add_local("cur", Type::U64, false, sp(5, 8));
    let ok_a = f_arm.add_local("ok", Type::Bool, false, sp(9, 12));
    let ab0 = f_arm.add_block();
    let ab1 = f_arm.add_block();
    let ab2 = f_arm.add_block();
    call_ret(&mut f_arm, ab0, a_load, vec![Operand::copy_local(cell_a)], Some(cur_a), ab1);
    f_arm.block_mut(ab1).push(Statement::Assign {
        place: Place::local(ok_a),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Ne,
            lhs: Operand::copy_local(cur_a),
            rhs: Operand::Const(ConstValue::U64(2)),
        },
        span: sp(15, 19),
    });
    f_arm.block_mut(ab1).push(Statement::Assert {
        cond: Operand::copy_local(ok_a),
        code: TrapCode::AssertFailed,
        span: sp(20, 24),
    });
    call_ret(
        &mut f_arm,
        ab1,
        a_store,
        vec![Operand::copy_local(cell_a), Operand::Const(ConstValue::U64(1))],
        None,
        ab2,
    );
    f_arm.block_mut(ab2).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(30, 34),
    });
    let fid_arm = m.add_function(f_arm);

    let mut f_wake = Function::new("task_wake", Type::I32, sp(0, 100));
    let cell_b = f_wake.add_param("cell", Type::U64, false, sp(0, 4));
    let cur_b = f_wake.add_local("cur", Type::U64, false, sp(5, 8));
    let is_armed = f_wake.add_local("is_armed", Type::Bool, false, sp(9, 17));
    let wb0 = f_wake.add_block();
    let wb1 = f_wake.add_block();
    let wb_ok = f_wake.add_block();
    let wb_miss = f_wake.add_block();
    let wb_done = f_wake.add_block();
    call_ret(&mut f_wake, wb0, a_load, vec![Operand::copy_local(cell_b)], Some(cur_b), wb1);
    f_wake.block_mut(wb1).push(Statement::Assign {
        place: Place::local(is_armed),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs: Operand::copy_local(cur_b),
            rhs: Operand::Const(ConstValue::U64(1)),
        },
        span: sp(15, 19),
    });
    f_wake.block_mut(wb1).set_term(Terminator::Branch {
        cond: Operand::copy_local(is_armed),
        then_block: wb_ok,
        else_block: wb_miss,
        span: sp(20, 24),
    });
    call_ret(
        &mut f_wake,
        wb_ok,
        a_store,
        vec![Operand::copy_local(cell_b), Operand::Const(ConstValue::U64(3))],
        None,
        wb_done,
    );
    call_ret(
        &mut f_wake,
        wb_miss,
        a_store,
        vec![Operand::copy_local(cell_b), Operand::Const(ConstValue::U64(2))],
        None,
        wb_done,
    );
    f_wake.block_mut(wb_done).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(35, 39),
    });
    let fid_wake = m.add_function(f_wake);

    let sp_arm = add_intr(
        &mut m,
        "sp_arm",
        vec![("s", Type::U64, false), ("c", Type::U64, false)],
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn: fid_arm,
            on_cancel: None,
            discard: None,
        },
    );
    let sp_wake = add_intr(
        &mut m,
        "sp_wake",
        vec![("s", Type::U64, false), ("c", Type::U64, false)],
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn: fid_wake,
            on_cancel: None,
            discard: None,
        },
    );

    let mut f_main = Function::new("main", Type::U64, sp(0, 120));
    let cell = f_main.add_local("cell", Type::U64, false, sp(0, 4));
    let scope = f_main.add_local("scope", Type::U64, false, sp(5, 10));
    let tid1 = f_main.add_local("tid1", Type::U64, false, sp(11, 15));
    let tid2 = f_main.add_local("tid2", Type::U64, false, sp(16, 20));
    let rc = f_main.add_local("rc", Type::I32, false, sp(21, 23));
    let out = f_main.add_local("out", Type::U64, false, sp(24, 27));
    let b0 = f_main.add_block();
    let b1 = f_main.add_block();
    let b2 = f_main.add_block();
    let b3 = f_main.add_block();
    let b4 = f_main.add_block();
    let b5 = f_main.add_block();
    let b6 = f_main.add_block();
    call_ret(&mut f_main, b0, a_new, vec![Operand::Const(ConstValue::U64(0))], Some(cell), b1);
    call_ret(&mut f_main, b1, s_new, vec![], Some(scope), b2);
    call_ret(&mut f_main, b2, sp_arm, vec![Operand::copy_local(scope), Operand::copy_local(cell)], Some(tid1), b3);
    call_ret(&mut f_main, b3, sp_wake, vec![Operand::copy_local(scope), Operand::copy_local(cell)], Some(tid2), b4);
    call_ret(&mut f_main, b4, s_join, vec![Operand::copy_local(scope)], Some(rc), b5);
    call_ret(&mut f_main, b5, a_load, vec![Operand::copy_local(cell)], Some(out), b6);
    f_main.block_mut(b6).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(31, 35),
    });
    m.add_function(f_main);
    m
}

#[test]
fn order_commit_replays_offline_reproduces_failure_and_flags_changed_requests() {
    let buggy = build_order_commit_module(false, 0);
    let mut live = HostALiveProvider::new(5, false);
    let mut rec = RecordingHost::new(&mut live);
    let mut vm_a = Vm::new(&buggy);
    let trap_a = vm_a
        .call_by_name_with_caps("order_commit", vec![Value::I64(8)], &mut rec, None)
        .expect_err("oversold order should trap");
    let failing_seq = rec.last_seq().expect("recorded commit seq");
    assert_eq!(failing_seq, 4);
    rec.record_checkpoint(0, None, test_digest(b"order-commit-cp0"), 0);
    let bundle = rec
        .into_bundle(
            "order_commit",
            "host-a",
            test_digest(b"order-commit-v1"),
            None,
            "order_commit",
            vec![ReplayValue::I64(8)],
            42,
            ScheduleRecord::default(),
            Some(failing_seq),
            Some(trap_a.to_string()),
        )
        .expect("bundle");
    assert_eq!(live.live_writes, 1);

    // Serialize on Host A and decode cold on disconnected Host B.
    let bytes = encode_bundle_bin(&bundle).expect("encode");
    let decoded = decode_bundle_bin(&bytes).expect("decode");
    assert_eq!(decoded, bundle);

    let mut vm_b = Vm::new(&buggy);
    let res = replay_bundle_on_vm(&mut vm_b, &decoded, ReplayMatchMode::StrictOrder, None)
        .expect("replay");
    assert!(res.reproduced_failing_seq);
    assert_eq!(res.host_report.live_writes, 0);
    assert_eq!(res.host_report.live_reads, 0);
    assert_eq!(res.host_report.effects_replayed, 4);
    assert_eq!(res.host_report.receipts_replayed, 1);
    assert_eq!(res.host_report.receipt_ids_replayed, vec!["rcpt:Db.commit:4"]);
    assert!(!res.exhaustive);
    assert!(res.host_report.native_interleavings_missing);
    assert_eq!(res.causal.topo_seqs, vec![1, 2, 3, 4]);
    assert!(res
        .causal
        .links
        .iter()
        .any(|l| l.kind == CausalLinkKind::ProgramOrder && l.from_seq == 1 && l.to_seq == 2));
    assert!(res.causal.checkpoint_cuts[0].downward_closed);

    // Re-evaluate patched logic that checks stock BEFORE committing -> skips Db.commit!
    let guarded = build_order_commit_module(true, 0);
    let mut vm_guard = Vm::new(&guarded);
    let guard_res = replay_bundle_on_vm(&mut vm_guard, &decoded, ReplayMatchMode::StrictOrder, None)
        .expect("guarded replay");
    assert_eq!(guard_res.value, Some(Value::I64(-1)));
    assert!(guard_res.host_report.divergences.iter().any(|d| matches!(
        d,
        ReplayDivergence::SkippedEffect { seq: 4, cap, method, .. } if cap == "Db" && method == "commit"
    )));

    // Mutate commit request arg (+1 qty) -> flagged as ChangedRequest, old receipt NOT served!
    let changed_req = build_order_commit_module(false, 1);
    let mut vm_chg = Vm::new(&changed_req);
    let chg_res = replay_bundle_on_vm(&mut vm_chg, &decoded, ReplayMatchMode::StrictOrder, None)
        .expect("changed request replay");
    assert!(chg_res.trap_message.is_some());
    assert!(chg_res.host_report.divergences.iter().any(|d| matches!(
        d,
        ReplayDivergence::ChangedRequest {
            expected_seq: 4,
            changed_arg_index: Some(0),
            expected_args_sha256,
            got_args_sha256,
            ..
        } if expected_args_sha256 != got_args_sha256
    )));

    // Re-evaluate pure-logic change against identical external inputs (no changed requests!).
    let mut m_clean = Module::new("pure_fix");
    let mut f = Function::new("order_commit", Type::I64, sp(0, 120));
    let qty = f.add_param("qty", Type::I64, false, sp(0, 3));
    let stock = f.add_local("stock", Type::I64, false, sp(4, 9));
    let ts = f.add_local("ts", Type::U64, false, sp(10, 12));
    let tok = f.add_local("tok", Type::U64, false, sp(13, 16));
    let rem = f.add_local("rem", Type::I64, false, sp(17, 20));
    let fixed = f.add_local("fixed", Type::I64, false, sp(21, 26));
    let b = f.add_block();
    let bb = f.block_mut(b);
    cap_call(bb, "Db", "query_stock", vec![], Some(Place::local(stock)), sp(1, 5));
    cap_call(bb, "Clock", "now_ns", vec![], Some(Place::local(ts)), sp(6, 10));
    cap_call(bb, "Random", "next_u64", vec![], Some(Place::local(tok)), sp(11, 15));
    cap_call(
        bb,
        "Db",
        "commit",
        vec![Operand::copy_local(qty), Operand::copy_local(tok)],
        Some(Place::local(rem)),
        sp(16, 20),
    );
    bb.push(Statement::Assign {
        place: Place::local(fixed),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(rem),
            rhs: Operand::Const(ConstValue::I64(10)),
        },
        span: sp(21, 25),
    });
    bb.set_term(Terminator::Return {
        value: Operand::copy_local(fixed),
        span: sp(26, 30),
    });
    m_clean.add_function(f);
    let mut vm_fix = Vm::new(&m_clean);
    let fix_res = replay_bundle_on_vm(&mut vm_fix, &decoded, ReplayMatchMode::StrictOrder, None)
        .expect("pure fix replay");
    assert_eq!(fix_res.value, Some(Value::I64(7)));
    assert!(!fix_res.host_report.has_divergences());
    assert_eq!(fix_res.host_report.live_writes, 0);
}

#[test]
fn interrupted_upload_replays_full_and_from_checkpoint_with_denied_live_net() {
    let upload = build_upload_module(false);
    let mut live = HostALiveProvider::new(10, true);
    let mut rec = RecordingHost::new(&mut live);

    // Record prefix explicitly so we can attach a real mid-upload checkpoint after chunk 0.
    let uid = rec.call("Upload", "start", &[]).expect("start");
    let _ = rec.call("Upload", "put_chunk", &[uid.clone(), Value::U32(0)]).expect("chunk 0");
    let cp_world = snapshot_world(&Value::U32(1)).expect("snap").bytes;
    rec.record_checkpoint(1, Some(cp_world), test_digest(b"after-chunk-0"), 0);
    let _ = rec.call("Clock", "now_ns", &[]).expect("clock");
    let _ = rec.call("Random", "next_u64", &[]).expect("rng");
    let err = rec
        .call("Upload", "put_chunk", &[uid, Value::U32(1)])
        .expect_err("chunk 1 interrupted");
    assert_eq!(err, TrapCode::Panic);
    let failing_seq = rec.last_seq().unwrap();

    let bundle = rec
        .into_bundle(
            "interrupted_upload",
            "host-a",
            test_digest(b"upload-v1"),
            None,
            "run_upload",
            vec![ReplayValue::U32(0)],
            7,
            ScheduleRecord::default(),
            Some(failing_seq),
            Some("Panic".into()),
        )
        .expect("upload bundle");
    let decoded = decode_bundle_bin(&encode_bundle_bin(&bundle).unwrap()).unwrap();

    // Full offline replay from seq 1.
    let mut vm_full = Vm::new(&upload);
    let full_res = replay_bundle_on_vm(&mut vm_full, &decoded, ReplayMatchMode::StrictOrder, None)
        .expect("full replay");
    assert!(full_res.reproduced_failing_seq);
    assert_eq!(full_res.host_report.live_writes, 0);
    assert_eq!(full_res.host_report.receipts_replayed, 3);

    // Resume directly from checkpoint 1 (start_chunk = 1 -> skips Upload.start & chunk 0).
    let mut resume_bundle = decoded.clone();
    resume_bundle.entry_args = vec![ReplayValue::U32(1)];
    let mut vm_resume = Vm::new(&upload);
    let res_cp =
        replay_bundle_on_vm(&mut vm_resume, &resume_bundle, ReplayMatchMode::StrictOrder, Some(1))
            .expect("checkpoint resume replay");
    assert!(res_cp.reproduced_failing_seq);
    assert_eq!(res_cp.host_report.effects_replayed, 3);
    assert_eq!(res_cp.host_report.live_writes, 0);

    // Extra live Net.send is denied by default.
    let bad_upload = build_upload_module(true);
    let mut vm_bad = Vm::new(&bad_upload);
    let bad_res = replay_bundle_on_vm(&mut vm_bad, &decoded, ReplayMatchMode::StrictOrder, None)
        .expect("bad upload replay");
    assert!(bad_res.host_report.denied_calls >= 1);
    assert!(bad_res.host_report.divergences.iter().any(|d| matches!(
        d,
        ReplayDivergence::ChangedRequest { got_cap, got_method, .. }
            if got_cap == "Net" && got_method == "send"
    )));
}

#[test]
fn missed_wake_missed_by_serial_found_by_bounded_dpor_and_prunes_independent_tasks() {
    #[derive(Clone)]
    struct WakeState {
        armed: bool,
        wake_sent: bool,
        waiter_pc: u8,
        notifier_pc: u8,
        bg_a_pc: u8,
        bg_b_pc: u8,
        missed: bool,
    }

    let init = WakeState {
        armed: false,
        wake_sent: false,
        waiter_pc: 0,
        notifier_pc: 0,
        bg_a_pc: 0,
        bg_b_pc: 0,
        missed: false,
    };
    let enabled = |s: &WakeState| {
        let mut out = Vec::new();
        if s.waiter_pc == 0 {
            out.push(SchedStep {
                task_id: 1,
                label: "waiter.arm".into(),
                resource_key: Some("wake_flag".into()),
                is_write: true,
            });
        } else if s.waiter_pc == 1 {
            out.push(SchedStep {
                task_id: 1,
                label: "waiter.park_check".into(),
                resource_key: Some("wake_flag".into()),
                is_write: false,
            });
        }
        if s.notifier_pc == 0 {
            out.push(SchedStep {
                task_id: 2,
                label: "notifier.check_and_wake".into(),
                resource_key: Some("wake_flag".into()),
                is_write: true,
            });
        }
        if s.bg_a_pc < 2 {
            out.push(SchedStep {
                task_id: 3,
                label: "bg_a".into(),
                resource_key: Some("metrics_a".into()),
                is_write: true,
            });
        }
        if s.bg_b_pc < 2 {
            out.push(SchedStep {
                task_id: 4,
                label: "bg_b".into(),
                resource_key: Some("metrics_b".into()),
                is_write: true,
            });
        }
        out
    };
    let step = |s: &WakeState, tid: u32| {
        let mut n = s.clone();
        match tid {
            1 if n.waiter_pc == 0 => {
                n.armed = true;
                n.waiter_pc = 1;
            }
            1 => {
                n.waiter_pc = 2;
                if n.armed && !n.wake_sent && n.notifier_pc == 1 {
                    n.missed = true;
                }
            }
            2 => {
                n.wake_sent = !(n.waiter_pc == 1 && n.armed);
                n.notifier_pc = 1;
            }
            3 => n.bg_a_pc += 1,
            4 => n.bg_b_pc += 1,
            _ => {}
        }
        n
    };
    let check = |s: &WakeState, _trace: &[SchedStep]| {
        s.missed.then(|| {
            (
                "no_missed_wake".to_owned(),
                "notifier woke between waiter arm and park".to_owned(),
            )
        })
    };

    let report = explore_por(
        init,
        SearchBound::new(64, 16, 16),
        FairnessPolicy::RoundRobin { max_consecutive: 4 },
        true,
        enabled,
        step,
        check,
    )
    .expect("dpor");
    assert!(report.serial_passed, "serial execution must miss the seeded defect");
    let viol = report.violation.as_ref().expect("DPOR must catch missed wake");
    assert!(viol.missed_by_serial);
    assert_eq!(viol.invariant, "no_missed_wake");
    assert!(report.bound.pruned_independent > 0 || report.bound.explored < 10);
    assert!(!report.exhaustive);
    assert!(report.native_interleavings_missing);
    assert!(report.description().contains("non-exhaustive"));

    // Prove sleep-set POR collapses 2 fully independent 2-step tasks (6 brute-force -> 1 DPOR).
    #[derive(Clone)]
    struct Indep {
        a: u8,
        b: u8,
    }
    let indep = explore_por(
        Indep { a: 0, b: 0 },
        SearchBound::new(64, 16, 16),
        FairnessPolicy::Unbounded,
        false,
        |s| {
            let mut v = Vec::new();
            if s.a < 2 {
                v.push(SchedStep {
                    task_id: 1,
                    label: "a".into(),
                    resource_key: Some("res_a".into()),
                    is_write: true,
                });
            }
            if s.b < 2 {
                v.push(SchedStep {
                    task_id: 2,
                    label: "b".into(),
                    resource_key: Some("res_b".into()),
                    is_write: true,
                });
            }
            v
        },
        |s, tid| {
            let mut n = s.clone();
            if tid == 1 {
                n.a += 1;
            } else {
                n.b += 1;
            }
            n
        },
        |_, _| None,
    )
    .expect("indep dpor");
    assert_eq!(indep.bound.explored, 1);
    assert!(indep.exhaustive);

    // Visible search bound reports hit_bound=true and exhaustive=false.
    let bounded = explore_por(
        Indep { a: 0, b: 0 },
        SearchBound::new(1, 1, 1),
        FairnessPolicy::Unbounded,
        false,
        |s| {
            let mut v = Vec::new();
            if s.a < 2 {
                v.push(SchedStep {
                    task_id: 1,
                    label: "a".into(),
                    resource_key: Some("shared".into()),
                    is_write: true,
                });
            }
            if s.b < 2 {
                v.push(SchedStep {
                    task_id: 2,
                    label: "b".into(),
                    resource_key: Some("shared".into()),
                    is_write: true,
                });
            }
            v
        },
        |s, tid| {
            let mut n = s.clone();
            if tid == 1 {
                n.a += 1;
            } else {
                n.b += 1;
            }
            n
        },
        |_, _| None,
    )
    .expect("bounded dpor");
    assert!(bounded.bound.hit_bound);
    assert!(bounded.bound.bound_reason.is_some());
    assert!(!bounded.exhaustive);
}

#[test]
fn real_vm_offline_explorer_finds_seeded_ordering_defect_missed_by_default_order() {
    let m = build_missed_wake_vm_module();
    let default_val = Vm::new(&m)
        .call_by_name("main", vec![])
        .expect("default order passes");
    assert_eq!(default_val, Value::U64(3));

    let bundle = OfflineDecisionBundle {
        version: OFFLINE_BUNDLE_VERSION,
        scenario: "missed_wake_vm".into(),
        source_host: "host-a".into(),
        program_sha256: test_digest(b"missed-wake-vm"),
        initial_world_bytes: None,
        entry_fn: "main".into(),
        entry_args: vec![],
        seed: 0,
        effects: vec![],
        schedule: ScheduleRecord::default(),
        checkpoints: vec![],
        failing_seq: None,
        expected_failure: None,
        completeness: Completeness::NativeInterleavingsUnobserved {
            reason: "vm model only".into(),
        },
    };
    let (bound, err) = explore_offline_vm_orders(
        &m,
        &bundle,
        SearchBound::new(8, 16, 100_000),
        &Value::U64(3),
        "",
    )
    .expect("explore vm");
    assert_eq!(bound.explored, 2);
    let (hist, order_err) = err.expect("alternate VM order must detect missed wake");
    assert!(!hist.is_empty());
    let OrderError::StillBroken(msg) = order_err else {
        panic!("expected StillBroken on alternate VM order");
    };
    assert!(msg.contains("returned U64(2)"), "unexpected message: {msg}");
}

#[test]
fn rejects_internal_injection_non_exhaustive_claims_and_tampered_codecs() {
    // 1. RecordingHost refuses internal/pure namespaces.
    let mut live = HostALiveProvider::new(10, false);
    let mut rec = RecordingHost::new(&mut live);
    assert_eq!(
        rec.call("Internal", "answer", &[]).expect_err("forbidden internal"),
        TrapCode::MissingCapability
    );
    assert!(rec.capture_error().is_some());

    // 2. Native interleavings or missing native interleavings can never claim exhaustive.
    let mut bad_native = OfflineDecisionBundle {
        version: OFFLINE_BUNDLE_VERSION,
        scenario: "bad".into(),
        source_host: "h".into(),
        program_sha256: [0; 32],
        initial_world_bytes: None,
        entry_fn: "main".into(),
        entry_args: vec![],
        seed: 0,
        effects: vec![],
        schedule: ScheduleRecord {
            model: ScheduleModel::NativeInterleaving {
                observed_runs: 100,
                exhaustive: true,
            },
            native_interleavings_missing: true,
            exhaustive: true,
            ..ScheduleRecord::default()
        },
        checkpoints: vec![],
        failing_seq: None,
        expected_failure: None,
        completeness: Completeness::Complete,
    };
    assert!(encode_bundle_bin(&bad_native).is_err());
    bad_native.schedule.model = ScheduleModel::BoundedPor;
    assert!(encode_bundle_bin(&bad_native).is_err());

    // 3. PerTaskCausal allows independent task reordering and rejects causal violations.
    let mk_eff = |seq, task_id, cap: &str, method: &str, deps: Vec<u64>, rk: &str, is_write| RecordedEffect {
        seq,
        task_id,
        cap: cap.into(),
        method: method.into(),
        class: if cap == "Clock" {
            EffectClass::Time
        } else {
            EffectClass::ProviderResult
        },
        args: vec![],
        outcome: Ok(ReplayValue::U64(seq)),
        receipt_id: None,
        causal_deps: deps,
        resource_key: Some(rk.into()),
        is_write,
        checkpoint_ref: None,
    };
    let causal_bundle = OfflineDecisionBundle {
        version: OFFLINE_BUNDLE_VERSION,
        scenario: "causal".into(),
        source_host: "host-a".into(),
        program_sha256: test_digest(b"causal"),
        initial_world_bytes: None,
        entry_fn: "main".into(),
        entry_args: vec![],
        seed: 0,
        effects: vec![
            mk_eff(1, 1, "Clock", "now_ns", vec![], "t1_clk", false),
            mk_eff(2, 2, "Db", "read_a", vec![], "row_a", false),
            mk_eff(3, 2, "Db", "read_b", vec![1], "row_b", true),
        ],
        schedule: ScheduleRecord::default(),
        checkpoints: vec![CheckpointEntry {
            id: 0,
            at_seq: 1,
            world_bytes: None,
            state_digest: [1; 32],
            consumed_effects: 1,
            schedule_cursor: 0,
        }],
        failing_seq: None,
        expected_failure: None,
        completeness: Completeness::Complete,
    };
    let mut host = DenyByDefaultReplayHost::new(&causal_bundle, ReplayMatchMode::PerTaskCausal).unwrap();
    assert_eq!(host.call_in_task(2, "Db", "read_a", &[]), Ok(Value::U64(2)));
    assert_eq!(host.call_in_task(1, "Clock", "now_ns", &[]), Ok(Value::U64(1)));
    assert_eq!(host.call_in_task(2, "Db", "read_b", &[]), Ok(Value::U64(3)));
    assert!(!host.finish().has_divergences());

    // Calling task 2's seq 3 before task 1's seq 1 triggers CausalOrderViolation.
    let mut host_viol =
        DenyByDefaultReplayHost::new(&causal_bundle, ReplayMatchMode::PerTaskCausal).unwrap();
    assert_eq!(host_viol.call_in_task(2, "Db", "read_a", &[]), Ok(Value::U64(2)));
    assert_eq!(host_viol.call_in_task(2, "Db", "read_b", &[]), Err(TrapCode::MissingCapability));
    assert!(host_viol.finish().divergences.iter().any(|d| matches!(
        d,
        ReplayDivergence::CausalOrderViolation { seq: 3, missing_dep: 1, .. }
    )));

    // 4. Bit-exact float preservation + SHA-256 tamper, truncation, trailing bytes, bad magic.
    let mut float_live = HostALiveProvider::new(1, false);
    let mut float_rec = RecordingHost::new(&mut float_live);
    float_rec.annotate_next(EffectAnnotation {
        class: Some(EffectClass::ProviderResult),
        receipt_id: None,
        resource_key: Some("sensor".into()),
        is_write: Some(false),
        extra_causal_deps: vec![],
        checkpoint_ref: None,
    });
    let _ = float_rec.call("Db", "query_stock", &[]);
    let mut fb = float_rec
        .into_bundle(
            "floats",
            "h",
            [2; 32],
            None,
            "main",
            vec![
                ReplayValue::F32((-0.0f32).to_bits()),
                ReplayValue::F64(0x7ff8_0000_0000_0007),
            ],
            0,
            ScheduleRecord::default(),
            None,
            None,
        )
        .unwrap();
    fb.effects[0].args = vec![ReplayValue::F32((-0.0f32).to_bits())];
    let enc = encode_bundle_bin(&fb).unwrap();
    let dec = decode_bundle_bin(&enc).unwrap();
    assert_eq!(dec.entry_args[0], ReplayValue::F32(0x8000_0000));
    assert_eq!(dec.entry_args[1], ReplayValue::F64(0x7ff8_0000_0000_0007));

    let mut host_f = DenyByDefaultReplayHost::new(&dec, ReplayMatchMode::StrictOrder).unwrap();
    // Passing +0.0 instead of recorded -0.0 must be flagged as ChangedRequest!
    assert_eq!(
        host_f.call("Db", "query_stock", &[Value::F32(0.0)]),
        Err(TrapCode::MissingCapability)
    );
    assert!(host_f.finish().divergences.iter().any(|d| matches!(
        d,
        ReplayDivergence::ChangedRequest { changed_arg_index: Some(0), .. }
    )));

    let mut flipped = enc.clone();
    flipped[OFFLINE_BUNDLE_MAGIC.len() + 6] ^= 0x01;
    assert!(decode_bundle_bin(&flipped).is_err());
    assert!(decode_bundle_bin(&enc[..enc.len() - 1]).is_err());
    let mut trailed = enc.clone();
    trailed.push(0);
    assert!(decode_bundle_bin(&trailed).is_err());

    // 5. Internal namespace rejected directly by DenyByDefaultReplayHost too.
    let mut host_int = DenyByDefaultReplayHost::new(&dec, ReplayMatchMode::StrictOrder).unwrap();
    assert_eq!(host_int.call("Pure", "cached", &[]), Err(TrapCode::MissingCapability));
    assert!(host_int
        .finish()
        .divergences
        .iter()
        .any(|d| matches!(d, ReplayDivergence::ForbiddenInternalInjection { .. })));

    // 6. Causal graph catches invalid dangling deps cleanly.
    let mut bad_cp = causal_bundle.clone();
    bad_cp.effects[2].causal_deps = vec![99];
    assert!(reconstruct_causal_order(&bad_cp.effects, &[]).is_err());

    // 7. SIMSCH01 out-of-bounds node/key and bogus count rejected without panic.
    let make_sim_archive = |payload: Vec<u8>| SlimerunArchive {
        header: SlimerunHeader {
            version: SLMRUN_VERSION,
            build_sha256: [0; 32],
            iface_sha256: [0; 32],
            target_triple: "sim".into(),
            seed: 0,
            fidelity: ReplayFidelity::Exact,
            ring_tasks: 3,
            ring_bytes_per_task: 1024,
            portable: true,
        },
        events: vec![],
        fs_refs: vec![],
        snapshots: vec![],
        payloads: vec![payload],
        embedded_tape: None,
        gpu_math_modes: vec![],
    };
    let mut bad_node = b"SIMSCH01".to_vec();
    bad_node.extend_from_slice(&1u32.to_le_bytes());
    bad_node.extend_from_slice(&[2u8, 9, 0]);
    assert!(decode_sim_schedule_from_slimerun(&make_sim_archive(bad_node)).is_err());

    let mut bad_count = b"SIMSCH01".to_vec();
    bad_count.extend_from_slice(&u32::MAX.to_le_bytes());
    assert!(decode_sim_schedule_from_slimerun(&make_sim_archive(bad_count)).is_err());

    // Valid SIMSCH01 still decodes cleanly.
    let mut ok_sim = b"SIMSCH01".to_vec();
    ok_sim.extend_from_slice(&1u32.to_le_bytes());
    ok_sim.extend_from_slice(&[2u8, 0, 2]);
    assert_eq!(
        decode_sim_schedule_from_slimerun(&make_sim_archive(ok_sim)).unwrap(),
        vec![SimEvent::Partition { from: 0, to: 2 }]
    );
}

#[test]
fn round2_regressions_cover_all_review_defects_and_minor_notes() {
    // Defect 1: anti-injection blocks separator, prefix, case, and whitespace variants.
    let forbidden = [
        "internal::answer",
        "internal/answer",
        "pure.cached",
        "pure_eval",
        "vm.slot",
        "compute.add",
        "eval_cached",
        "local.memo",
        "replay.inject",
        " Internal ",
        "mock_internal::x",
        "MockInternal",
    ];
    for cap in forbidden {
        assert!(is_forbidden_internal_cap(cap), "must reject `{cap}`");
        let mut live = HostALiveProvider::new(1, false);
        let mut rec = RecordingHost::new(&mut live);
        assert_eq!(
            rec.call(cap, "op", &[]).unwrap_err(),
            TrapCode::MissingCapability,
            "RecordingHost must reject `{cap}`"
        );
        let empty = OfflineDecisionBundle {
            version: OFFLINE_BUNDLE_VERSION,
            scenario: "anti".into(),
            source_host: "h".into(),
            program_sha256: [0; 32],
            initial_world_bytes: None,
            entry_fn: "main".into(),
            entry_args: vec![],
            seed: 0,
            effects: vec![],
            schedule: ScheduleRecord::default(),
            checkpoints: vec![],
            failing_seq: None,
            expected_failure: None,
            completeness: Completeness::Complete,
        };
        let mut host = DenyByDefaultReplayHost::new(&empty, ReplayMatchMode::StrictOrder).unwrap();
        assert_eq!(
            host.call(cap, "op", &[]).unwrap_err(),
            TrapCode::MissingCapability,
            "DenyByDefaultReplayHost must reject `{cap}`"
        );
        assert!(host.finish().divergences.iter().any(|d| matches!(
            d,
            ReplayDivergence::ForbiddenInternalInjection { .. }
        )));
    }
    for allowed in ["Clock", "Random", "Db", "Upload", "Wake", "Net", "Fs"] {
        assert!(!is_forbidden_internal_cap(allowed), "must allow `{allowed}`");
    }

    // Defect 2: Truncated and Redacted bundles can never claim exhaustive: true.
    for completeness in [
        Completeness::Truncated {
            reason: "dropped".into(),
        },
        Completeness::Redacted {
            fields: vec!["secret".into()],
        },
        Completeness::NativeInterleavingsUnobserved {
            reason: "single".into(),
        },
    ] {
        let mut b = OfflineDecisionBundle {
            version: OFFLINE_BUNDLE_VERSION,
            scenario: "incomplete".into(),
            source_host: "h".into(),
            program_sha256: [0; 32],
            initial_world_bytes: None,
            entry_fn: "main".into(),
            entry_args: vec![],
            seed: 0,
            effects: vec![],
            schedule: ScheduleRecord {
                native_interleavings_missing: false,
                exhaustive: true,
                ..ScheduleRecord::default()
            },
            checkpoints: vec![],
            failing_seq: None,
            expected_failure: None,
            completeness: completeness.clone(),
        };
        assert!(
            encode_bundle_bin(&b).is_err(),
            "encode must reject exhaustive=true with {:?}",
            completeness
        );
        assert!(DenyByDefaultReplayHost::new(&b, ReplayMatchMode::StrictOrder).is_err());
        b.schedule.exhaustive = false;
        let enc = encode_bundle_bin(&b).unwrap();
        let dec = decode_bundle_bin(&enc).unwrap();
        assert!(!dec.schedule.exhaustive);
    }
    let mut live_red = HostALiveProvider::new(1, false);
    let mut rec_red = RecordingHost::new(&mut live_red);
    rec_red.record_redacted_field("token");
    assert!(rec_red
        .into_bundle(
            "red",
            "h",
            [0; 32],
            None,
            "main",
            vec![],
            0,
            ScheduleRecord {
                native_interleavings_missing: false,
                exhaustive: true,
                ..ScheduleRecord::default()
            },
            None,
            None,
        )
        .is_err());

    // Defect 3: non-portable call arg records a ReplayDivergence (no silent false ok).
    let single_eff_bundle = OfflineDecisionBundle {
        version: OFFLINE_BUNDLE_VERSION,
        scenario: "non_portable".into(),
        source_host: "h".into(),
        program_sha256: [0; 32],
        initial_world_bytes: None,
        entry_fn: "main".into(),
        entry_args: vec![],
        seed: 0,
        effects: vec![RecordedEffect {
            seq: 1,
            task_id: 0,
            cap: "Clock".into(),
            method: "now_ns".into(),
            class: EffectClass::Time,
            args: vec![],
            outcome: Ok(ReplayValue::U64(1)),
            receipt_id: None,
            causal_deps: vec![],
            resource_key: None,
            is_write: false,
            checkpoint_ref: None,
        }],
        schedule: ScheduleRecord::default(),
        checkpoints: vec![],
        failing_seq: Some(1),
        expected_failure: None,
        completeness: Completeness::Complete,
    };
    let mut host_np =
        DenyByDefaultReplayHost::new(&single_eff_bundle, ReplayMatchMode::StrictOrder).unwrap();
    assert_eq!(host_np.call("Clock", "now_ns", &[]), Ok(Value::U64(1)));
    assert_eq!(
        host_np.call("Db", "bad_arg", &[Value::Func(FuncId(0))]),
        Err(TrapCode::MissingCapability)
    );
    let rep_np = host_np.finish();
    assert_eq!(rep_np.denied_calls, 1);
    assert!(rep_np.has_divergences());
    assert!(rep_np.divergences.iter().any(|d| matches!(
        d,
        ReplayDivergence::NonPortableArgument { cap, method, .. }
            if cap == "Db" && method == "bad_arg"
    )));
    let mut deep_val = Value::Unit;
    for _ in 0..=(MAX_OFFLINE_VALUE_DEPTH + 2) {
        deep_val = Value::Array(vec![deep_val]);
    }
    let mut host_deep =
        DenyByDefaultReplayHost::new(&single_eff_bundle, ReplayMatchMode::StrictOrder).unwrap();
    assert_eq!(
        host_deep.call("Db", "deep", &[deep_val]),
        Err(TrapCode::MissingCapability)
    );
    assert!(host_deep.finish().divergences.iter().any(|d| matches!(
        d,
        ReplayDivergence::NonPortableArgument { cap, method, .. }
            if cap == "Db" && method == "deep"
    )));

    // Defect 4: unrelated trap right after failing_seq is NOT reproduced_failing_seq.
    let mut m_div = Module::new("wrong_trap");
    let mut f_div = Function::new("main", Type::U64, sp(0, 40));
    let ts = f_div.add_local("ts", Type::U64, false, sp(0, 4));
    let b = f_div.add_block();
    let bb = f_div.block_mut(b);
    cap_call(bb, "Clock", "now_ns", vec![], Some(Place::local(ts)), sp(1, 5));
    bb.push(Statement::Assert {
        cond: Operand::Const(ConstValue::Bool(false)),
        code: TrapCode::DivideByZero,
        span: sp(6, 10),
    });
    bb.set_term(Terminator::Return {
        value: Operand::copy_local(ts),
        span: sp(11, 15),
    });
    m_div.add_function(f_div);
    let mut b_wrong = single_eff_bundle.clone();
    b_wrong.expected_failure = Some("assertion failed".into());
    let mut vm_div = Vm::new(&m_div);
    let res_div =
        replay_bundle_on_vm(&mut vm_div, &b_wrong, ReplayMatchMode::StrictOrder, None).unwrap();
    assert!(res_div.trap_message.is_some());
    assert!(!res_div.reproduced_failing_seq);

    // Same trap code matches expected_failure = "DivideByZero".
    let mut b_right = single_eff_bundle.clone();
    b_right.expected_failure = Some("DivideByZero".into());
    let mut vm_div_ok = Vm::new(&m_div);
    let res_div_ok =
        replay_bundle_on_vm(&mut vm_div_ok, &b_right, ReplayMatchMode::StrictOrder, None).unwrap();
    assert!(res_div_ok.reproduced_failing_seq);

    // Defect 5: args_sha256 distinguishes oversized strings and deeply nested values.
    let big_a = ReplayValue::String("a".repeat(MAX_OFFLINE_STRING_LEN + 16));
    let big_b = ReplayValue::String("b".repeat(MAX_OFFLINE_STRING_LEN + 16));
    assert_ne!(args_sha256(&[big_a]), args_sha256(&[big_b]));
    let mut deep_a = ReplayValue::U32(1);
    let mut deep_b = ReplayValue::U32(2);
    for _ in 0..(MAX_OFFLINE_VALUE_DEPTH + 4) {
        deep_a = ReplayValue::Array(vec![deep_a]);
        deep_b = ReplayValue::Array(vec![deep_b]);
    }
    assert_ne!(args_sha256(&[deep_a]), args_sha256(&[deep_b]));

    // Defect 6 + minor note 2: stale annotation cleared on rejected calls & bad extra_causal_deps rejected.
    let mut live_ann = HostALiveProvider::new(10, false);
    let mut rec_ann = RecordingHost::new(&mut live_ann);
    rec_ann.annotate_next(EffectAnnotation {
        receipt_id: Some("stale-rcpt-should-not-leak".into()),
        ..EffectAnnotation::default()
    });
    assert_eq!(
        rec_ann.call("Internal", "bad", &[]).unwrap_err(),
        TrapCode::MissingCapability
    );
    let _ = rec_ann.call("Db", "query_stock", &[]).unwrap();
    assert_eq!(rec_ann.effects()[0].receipt_id, None);

    let mut live_dep = HostALiveProvider::new(10, false);
    let mut rec_dep = RecordingHost::new(&mut live_dep);
    rec_dep.annotate_next(EffectAnnotation {
        extra_causal_deps: vec![5],
        ..EffectAnnotation::default()
    });
    assert_eq!(
        rec_dep.call("Db", "query_stock", &[]).unwrap_err(),
        TrapCode::Panic
    );
    assert!(rec_dep.capture_error().is_some());

    // Defect 7 + minor note 4: max_steps_per_exec applies per execution, and incomplete bundles rejected.
    let wake_mod = build_missed_wake_vm_module();
    let mut vm_measure = Vm::new(&wake_mod);
    assert_eq!(vm_measure.call_by_name("main", vec![]).unwrap(), Value::U64(3));
    let single_steps = vm_measure.steps as usize;
    let wake_bundle = OfflineDecisionBundle {
        version: OFFLINE_BUNDLE_VERSION,
        scenario: "missed_wake_budget".into(),
        source_host: "h".into(),
        program_sha256: [0; 32],
        initial_world_bytes: None,
        entry_fn: "main".into(),
        entry_args: vec![],
        seed: 0,
        effects: vec![],
        schedule: ScheduleRecord::default(),
        checkpoints: vec![],
        failing_seq: None,
        expected_failure: None,
        completeness: Completeness::NativeInterleavingsUnobserved {
            reason: "vm only".into(),
        },
    };
    let (b_out, err_out) = explore_offline_vm_orders(
        &wake_mod,
        &wake_bundle,
        SearchBound::new(8, 16, single_steps + 10),
        &Value::U64(3),
        "",
    )
    .unwrap();
    assert_eq!(b_out.explored, 2);
    assert!(matches!(err_out, Some((_, OrderError::StillBroken(_)))));

    let mut trunc_wake = wake_bundle.clone();
    trunc_wake.completeness = Completeness::Truncated {
        reason: "ring wrapped".into(),
    };
    assert!(explore_offline_vm_orders(
        &wake_mod,
        &trunc_wake,
        SearchBound::new(8, 16, 100_000),
        &Value::U64(3),
        "",
    )
    .is_err());

    // Defect 8 + minor note 3: world_bytes replaces arg[0] on matching arity, rejects bad arity & non-zero schedule_cursor.
    let upload = build_upload_module(false);
    let mut live_up = HostALiveProvider::new(10, true);
    let mut rec_up = RecordingHost::new(&mut live_up);
    let uid = rec_up.call("Upload", "start", &[]).unwrap();
    let _ = rec_up.call("Upload", "put_chunk", &[uid.clone(), Value::U32(0)]).unwrap();
    let cp_world = snapshot_world(&Value::U32(1)).unwrap().bytes;
    rec_up.record_checkpoint(1, Some(cp_world), test_digest(b"cp1"), 0);
    let _ = rec_up.call("Clock", "now_ns", &[]).unwrap();
    let _ = rec_up.call("Random", "next_u64", &[]).unwrap();
    let _ = rec_up.call("Upload", "put_chunk", &[uid, Value::U32(1)]).unwrap_err();
    let fseq = rec_up.last_seq().unwrap();
    let mut up_bundle = rec_up
        .into_bundle(
            "up_cp",
            "h",
            [0; 32],
            None,
            "run_upload",
            vec![ReplayValue::U32(0)], // intentionally 0; cp.world_bytes=U32(1) must replace arg[0]
            0,
            ScheduleRecord::default(),
            Some(fseq),
            Some("Panic".into()),
        )
        .unwrap();
    let mut vm_up = Vm::new(&upload);
    let res_up =
        replay_bundle_on_vm(&mut vm_up, &up_bundle, ReplayMatchMode::StrictOrder, Some(1)).unwrap();
    assert!(res_up.reproduced_failing_seq);
    assert_eq!(res_up.host_report.effects_replayed, 3);

    up_bundle.schedule.choices.push((1, 0));
    up_bundle.checkpoints[0].schedule_cursor = 1;
    let mut vm_cur = Vm::new(&upload);
    assert!(
        replay_bundle_on_vm(&mut vm_cur, &up_bundle, ReplayMatchMode::StrictOrder, Some(1)).is_err()
    );
}
