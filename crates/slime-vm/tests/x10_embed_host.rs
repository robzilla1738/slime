//! Comprehensive tests for X10 reentrant embedded host API (`slime_vm::embed`).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use slime_mir::{
    BinOp, ConstValue, FuncId, Function, GlobalDef, GlobalId, LocalId, Module, Operand, Place,
    Rvalue, Span, Statement, Terminator, TrapCode, Type,
};
use slime_vm::embed::{
    CallRecordKind, CancelToken, CapabilityGrant, DeterminismSeed, EmbedError, EmbedHost,
    HostCallCtx, HostHandler, InstanceSpec, NativePluginSlot, NativeTrustMode, NoHostHandler,
    StateMigration,
};
use slime_vm::Value;

fn sp(file: u32, line: u32) -> Span {
    Span::new(file, line, line.saturating_add(1))
}

fn add_global(m: &mut Module, name: &str, init: i64) -> GlobalId {
    m.add_global(GlobalDef {
        id: GlobalId(0),
        name: name.to_owned(),
        ty: Type::I64,
        init: ConstValue::I64(init),
        is_param: false,
        is_mut: true,
        span: sp(0, 1),
    })
}

fn add_pub_fn(m: &mut Module, name: &str, params: &[(&str, Type)], ret: Type) -> FuncId {
    let mut f = Function::new(name, ret, sp(0, 1));
    f.is_pub = true;
    for (pn, pty) in params {
        f.add_param(*pn, pty.clone(), false, sp(0, 1));
    }
    m.add_function(f)
}

/// Module with mutable global `counter`, `add_to_counter(delta)`, `get_counter()`,
/// and `reenter_via_host(x)` which invokes `Host.bounce(x)` and returns the sum
/// of the capability result and `counter`.
fn build_reentrant_module() -> Module {
    let mut m = Module::new("x10_reentrant");
    let g_counter = add_global(&mut m, "counter", 10);

    let f_add = add_pub_fn(&mut m, "add_to_counter", &[("delta", Type::I64)], Type::I64);
    let cur = m.functions[f_add.index()].add_local("cur", Type::I64, false, sp(0, 2));
    let next = m.functions[f_add.index()].add_local("next", Type::I64, false, sp(0, 3));
    let bb = m.functions[f_add.index()].add_block();
    m.functions[f_add.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(cur),
        rvalue: Rvalue::ReadGlobal(g_counter),
        span: sp(0, 2),
    });
    m.functions[f_add.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(cur)),
            rhs: Operand::Copy(Place::local(LocalId(0))),
        },
        span: sp(0, 3),
    });
    m.functions[f_add.index()].block_mut(bb).push(Statement::WriteGlobal {
        global: g_counter,
        value: Operand::Copy(Place::local(next)),
        span: sp(0, 4),
    });
    m.functions[f_add.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(next)),
        span: sp(0, 5),
    });

    let f_get = add_pub_fn(&mut m, "get_counter", &[], Type::I64);
    let gtmp = m.functions[f_get.index()].add_local("v", Type::I64, false, sp(0, 6));
    let bb = m.functions[f_get.index()].add_block();
    m.functions[f_get.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(gtmp),
        rvalue: Rvalue::ReadGlobal(g_counter),
        span: sp(0, 6),
    });
    m.functions[f_get.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(gtmp)),
        span: sp(0, 7),
    });

    let f_bounce = add_pub_fn(&mut m, "reenter_via_host", &[("x", Type::I64)], Type::I64);
    m.functions[f_bounce.index()].needs.insert("Host");
    let cap_out = m.functions[f_bounce.index()].add_local("cap_out", Type::I64, false, sp(0, 8));
    let cur2 = m.functions[f_bounce.index()].add_local("cur2", Type::I64, false, sp(0, 9));
    let total = m.functions[f_bounce.index()].add_local("total", Type::I64, false, sp(0, 10));
    let bb = m.functions[f_bounce.index()].add_block();
    m.functions[f_bounce.index()].block_mut(bb).push(Statement::CapabilityCall {
        cap: "Host".to_owned(),
        method: "bounce".to_owned(),
        args: vec![Operand::Copy(Place::local(LocalId(0)))],
        dst: Some(Place::local(cap_out)),
        span: sp(0, 8),
    });
    m.functions[f_bounce.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(cur2),
        rvalue: Rvalue::ReadGlobal(g_counter),
        span: sp(0, 9),
    });
    m.functions[f_bounce.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(total),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(cap_out)),
            rhs: Operand::Copy(Place::local(cur2)),
        },
        span: sp(0, 10),
    });
    m.functions[f_bounce.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(total)),
        span: sp(0, 11),
    });
    m
}

/// Module with deterministic `score(x)` computing `x * factor + offset`, plus optional `init()`.
fn build_policy_module(name: &str, factor: i64, offset: i64, trap_init: bool) -> Module {
    let mut m = Module::new(name);
    let g_ver = add_global(&mut m, "version", factor);
    let f_score = add_pub_fn(&mut m, "score", &[("x", Type::I64)], Type::I64);
    let t1 = m.functions[f_score.index()].add_local("t1", Type::I64, false, sp(0, 2));
    let t2 = m.functions[f_score.index()].add_local("t2", Type::I64, false, sp(0, 3));
    let bb = m.functions[f_score.index()].add_block();
    m.functions[f_score.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(t1),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::Copy(Place::local(LocalId(0))),
            rhs: Operand::Const(ConstValue::I64(factor)),
        },
        span: sp(0, 2),
    });
    m.functions[f_score.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(t2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(t1)),
            rhs: Operand::Const(ConstValue::I64(offset)),
        },
        span: sp(0, 3),
    });
    m.functions[f_score.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(t2)),
        span: sp(0, 4),
    });

    let f_ver = add_pub_fn(&mut m, "get_version", &[], Type::I64);
    let vloc = m.functions[f_ver.index()].add_local("v", Type::I64, false, sp(0, 5));
    let bb = m.functions[f_ver.index()].add_block();
    m.functions[f_ver.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(vloc),
        rvalue: Rvalue::ReadGlobal(g_ver),
        span: sp(0, 5),
    });
    m.functions[f_ver.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(vloc)),
        span: sp(0, 6),
    });

    let f_init = add_pub_fn(&mut m, "init", &[], Type::Unit);
    let ibb = m.functions[f_init.index()].add_block();
    if trap_init {
        m.functions[f_init.index()].block_mut(ibb).set_term(Terminator::Trap {
            code: TrapCode::Panic,
            span: sp(0, 7),
        });
    } else {
        m.functions[f_init.index()].block_mut(ibb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(0, 7),
        });
    }
    m
}

fn build_infinite_loop_module(name: &str) -> Module {
    let mut m = Module::new(name);
    let f = add_pub_fn(&mut m, "run", &[("x", Type::I64)], Type::I64);
    let bb0 = m.functions[f.index()].add_block();
    let bb_loop = m.functions[f.index()].add_block();
    m.functions[f.index()].block_mut(bb0).set_term(Terminator::Goto(bb_loop));
    m.functions[f.index()].block_mut(bb_loop).push(Statement::Nop { span: sp(0, 2) });
    m.functions[f.index()].block_mut(bb_loop).set_term(Terminator::Goto(bb_loop));
    m
}

fn build_cap_probe_module(name: &str, cap: &str, method: &str) -> Module {
    let mut m = Module::new(name);
    let f = add_pub_fn(&mut m, "run", &[("x", Type::I64)], Type::I64);
    m.functions[f.index()].needs.insert(cap);
    let dst = m.functions[f.index()].add_local("out", Type::I64, false, sp(0, 2));
    let bb = m.functions[f.index()].add_block();
    m.functions[f.index()].block_mut(bb).push(Statement::CapabilityCall {
        cap: cap.to_owned(),
        method: method.to_owned(),
        args: vec![Operand::Copy(Place::local(LocalId(0)))],
        dst: Some(Place::local(dst)),
        span: sp(0, 2),
    });
    m.functions[f.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(dst)),
        span: sp(0, 3),
    });
    m
}

fn build_oom_module(name: &str, count: u32) -> Module {
    let mut m = Module::new(name);
    let f = add_pub_fn(&mut m, "run", &[("x", Type::I64)], Type::I64);
    let ptr = m.functions[f.index()].add_local(
        "buf",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::I64),
        },
        false,
        sp(0, 2),
    );
    let bb = m.functions[f.index()].add_block();
    m.functions[f.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(ptr),
        rvalue: Rvalue::Alloc {
            ty: Type::I64,
            count: Operand::Const(ConstValue::U32(count)),
        },
        span: sp(0, 2),
    });
    m.functions[f.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(LocalId(0))),
        span: sp(0, 3),
    });
    m
}

fn build_deterministic_cap_module() -> Module {
    let mut m = Module::new("x10_det");
    let f = add_pub_fn(&mut m, "sample", &[], Type::U64);
    m.functions[f.index()].needs.insert("Clock");
    m.functions[f.index()].needs.insert("Rand");
    let t = m.functions[f.index()].add_local("t", Type::U64, false, sp(0, 2));
    let r = m.functions[f.index()].add_local("r", Type::U64, false, sp(0, 3));
    let sum = m.functions[f.index()].add_local("sum", Type::U64, false, sp(0, 4));
    let bb = m.functions[f.index()].add_block();
    m.functions[f.index()].block_mut(bb).push(Statement::CapabilityCall {
        cap: "Clock".to_owned(),
        method: "now_ns".to_owned(),
        args: vec![],
        dst: Some(Place::local(t)),
        span: sp(0, 2),
    });
    m.functions[f.index()].block_mut(bb).push(Statement::CapabilityCall {
        cap: "Rand".to_owned(),
        method: "next_u64".to_owned(),
        args: vec![],
        dst: Some(Place::local(r)),
        span: sp(0, 3),
    });
    m.functions[f.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(sum),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::Copy(Place::local(t)),
            rhs: Operand::Copy(Place::local(r)),
        },
        span: sp(0, 4),
    });
    m.functions[f.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(sum)),
        span: sp(0, 5),
    });
    m
}

fn build_trap_module(name: &str, code: TrapCode) -> Module {
    let mut m = Module::new(name);
    let f = add_pub_fn(&mut m, "run", &[("x", Type::I64)], Type::I64);
    let bb = m.functions[f.index()].add_block();
    m.functions[f.index()].block_mut(bb).set_term(Terminator::Trap {
        code,
        span: sp(0, 2),
    });
    m
}

struct ReentrantHandler {
    recurse: bool,
    other_target: Option<slime_vm::embed::InstanceId>,
    saw_other_err: bool,
}

impl HostHandler for ReentrantHandler {
    fn handle(
        &mut self,
        cap: &str,
        method: &str,
        args: &[Value],
        ctx: &mut HostCallCtx<'_, '_, '_>,
    ) -> Result<Value, EmbedError> {
        if cap == "Host" && method == "bounce" {
            let delta = match args.first() {
                Some(Value::I64(v)) => *v,
                _ => return Err(EmbedError::Runtime("expected i64 arg".into())),
            };
            if let Some(other) = self.other_target.take() {
                let res = ctx.call_instance(other, "run", vec![Value::I64(delta)], self);
                if res.is_err() {
                    self.saw_other_err = true;
                }
            }
            if self.recurse {
                self.recurse = false;
                return ctx.call_same("add_to_counter", vec![Value::I64(delta)], self);
            }
            return ctx.call_same("reenter_via_host", vec![Value::I64(delta)], self);
        }
        Err(EmbedError::CapabilityDenied {
            instance: ctx.instance_id(),
            cap: cap.to_owned(),
            method: method.to_owned(),
        })
    }
}

struct SecretGuardHandler {
    host_secret_touched: Arc<AtomicBool>,
    calls: u64,
}

impl HostHandler for SecretGuardHandler {
    fn handle(
        &mut self,
        cap: &str,
        method: &str,
        args: &[Value],
        ctx: &mut HostCallCtx<'_, '_, '_>,
    ) -> Result<Value, EmbedError> {
        self.calls += 1;
        if cap == "Fs" || cap == "Net" || cap == "Host" {
            self.host_secret_touched.store(true, Ordering::SeqCst);
            return Err(EmbedError::CapabilityDenied {
                instance: ctx.instance_id(),
                cap: cap.to_owned(),
                method: method.to_owned(),
            });
        }
        match (cap, method) {
            ("Clock", "now_ns") => Ok(Value::U64(ctx.advance_virtual_clock_ns(1_000))),
            ("Rand", "next_u64") => Ok(Value::U64(ctx.next_rand_u64())),
            ("Editor", "transform") => match args.first() {
                Some(Value::I64(v)) => Ok(Value::I64(v * 2 + 1)),
                _ => Err(EmbedError::Runtime("expected i64 arg".into())),
            },
            _ => Err(EmbedError::CapabilityDenied {
                instance: ctx.instance_id(),
                cap: cap.to_owned(),
                method: method.to_owned(),
            }),
        }
    }
}

#[test]
fn reentrant_same_and_cross_instance_calls_keep_isolation_and_record() {
    let mut host = EmbedHost::new(256);
    let mut spec_a = InstanceSpec::sandboxed("editor_a");
    spec_a.grants = vec![CapabilityGrant::methods("Host", ["bounce"])];
    spec_a.trace_writes = true;
    let inst_a = host.load_instance(build_reentrant_module(), spec_a).expect("x10 test step");

    // Isolated neighbor that traps; calling it reentrantly from A must NOT harm A.
    let inst_b = host
        .load_instance(build_trap_module("faulty_b", TrapCode::DivideByZero), InstanceSpec::sandboxed("faulty_b"))
        .expect("x10 test step");

    let mut handler = ReentrantHandler {
        recurse: true,
        other_target: Some(inst_b),
        saw_other_err: false,
    };
    let out = host
        .call_with_handler(inst_a, "reenter_via_host", vec![Value::I64(5)], &mut handler)
        .expect("reentrant call succeeds");
    // counter starts at 10; bounce calls add_to_counter(5) -> 15; reenter_via_host adds 15 + 15 = 30.
    assert_eq!(out, Value::I64(30));
    assert!(handler.saw_other_err, "A must observe B's contained trap");
    assert_eq!(host.call(inst_a, "get_counter", vec![]).expect("x10 test step"), Value::I64(15));
    assert_eq!(host.instance_stats(inst_b).expect("x10 test step").fault_count, 1);
    assert_eq!(host.instance_stats(inst_a).expect("x10 test step").fault_count, 0);

    let recs = host.recording().records();
    assert!(recs.iter().any(|r| r.kind == CallRecordKind::ReentrantEntry && r.reentrancy_depth == 1));
    assert!(recs.iter().any(|r| r.kind == CallRecordKind::Capability && r.name == "Host.bounce"));
    assert!(recs.iter().any(|r| r.kind == CallRecordKind::Fault && r.instance == inst_b));
    assert!(recs.iter().any(|r| r.kind == CallRecordKind::Write && r.instance == inst_a));

    // Reentrancy depth cap stops runaway host<->guest recursion.
    let mut capped = InstanceSpec::sandboxed("capped");
    capped.limits.max_reentrancy_depth = 2;
    capped.grants = vec![CapabilityGrant::methods("Host", ["bounce"])];
    let inst_c = host.load_instance(build_reentrant_module(), capped).expect("x10 test step");
    let mut loop_handler = ReentrantHandler {
        recurse: false,
        other_target: None,
        saw_other_err: false,
    };
    let err = host
        .call_with_handler(inst_c, "reenter_via_host", vec![Value::I64(1)], &mut loop_handler)
        .expect_err("unbounded reentrancy must stop");
    assert!(matches!(err, EmbedError::ReentrancyLimitExceeded { .. }), "unexpected {err:?}");
}

#[test]
fn deterministic_inputs_produce_identical_outputs_and_recordings_offline() {
    let seed = DeterminismSeed {
        virtual_clock_ns: 1_000_000,
        rng_seed: 0x1234_5678_9abc_def0,
        input_digest: 42,
    };
    let run_once = || {
        let mut host = EmbedHost::new(128);
        let mut spec = InstanceSpec::sandboxed("det");
        spec.determinism = seed;
        spec.grants = vec![
            CapabilityGrant::methods("Clock", ["now_ns"]),
            CapabilityGrant::methods("Rand", ["next_u64"]),
        ];
        let id = host.load_instance(build_deterministic_cap_module(), spec).expect("x10 test step");
        let mut h = SecretGuardHandler {
            host_secret_touched: Arc::new(AtomicBool::new(false)),
            calls: 0,
        };
        let a = host.call_with_handler(id, "sample", vec![], &mut h).expect("x10 test step");
        let b = host.call_with_handler(id, "sample", vec![], &mut h).expect("x10 test step");
        ((a, b), host.recording().format_canonical())
    };
    let (res1, rec1) = run_once();
    let (res2, rec2) = run_once();
    assert_eq!(res1, res2);
    assert_eq!(rec1, rec2);
}

#[test]
fn cooperative_cancellation_stops_nonterminating_guest_and_keeps_neighbor_live() {
    let mut host = EmbedHost::new(128);
    let cancel = CancelToken::new();
    let mut spin_spec = InstanceSpec::sandboxed("spinner");
    spin_spec.cancel = cancel.clone();
    spin_spec.limits.max_fuel = 50_000_000;
    let spinner = host
        .load_instance(build_infinite_loop_module("spinner"), spin_spec)
        .expect("x10 test step");
    let neighbor = host
        .load_instance(build_policy_module("neighbor", 3, 7, false), InstanceSpec::sandboxed("neighbor"))
        .expect("x10 test step");

    let trigger = cancel.clone();
    let canceller = thread::spawn(move || {
        thread::sleep(Duration::from_millis(2));
        trigger.cancel();
    });
    let err = host
        .call(spinner, "run", vec![Value::I64(0)])
        .expect_err("nonterminating guest must cancel");
    canceller.join().expect("x10 test step");
    assert!(matches!(err, EmbedError::Cancelled { instance } if instance == spinner));

    // Neighbor remains fully responsive and exact.
    assert_eq!(host.call(neighbor, "score", vec![Value::I64(10)]).expect("x10 test step"), Value::I64(37));
}

#[test]
fn hot_replace_rolls_back_every_failure_and_keeps_previous_guest_usable() {
    let mut host = EmbedHost::new(128);
    let id = host
        .load_instance(build_policy_module("policy", 2, 1, false), InstanceSpec::sandboxed("policy"))
        .expect("x10 test step");
    assert_eq!(host.call(id, "score", vec![Value::I64(10)]).expect("x10 test step"), Value::I64(21));
    assert_eq!(host.instance_stats(id).expect("x10 test step").generation, 1);

    let mut no_handler = NoHostHandler;
    // 1. Failing init trap leaves v1 active.
    let err_init = host
        .hot_replace(
            id,
            build_policy_module("policy", 9, 9, true),
            StateMigration::FreshInit,
            None,
            Some(("init", vec![])),
            &mut no_handler,
        )
        .expect_err("trapping init must roll back");
    assert!(matches!(err_init, EmbedError::HotReplaceFailed { .. }));
    assert_eq!(host.instance_stats(id).expect("x10 test step").generation, 1);
    assert_eq!(host.call(id, "score", vec![Value::I64(10)]).expect("x10 test step"), Value::I64(21));

    // 2. Signature mismatch leaves v1 active.
    let mut broken_sig = build_policy_module("policy", 5, 0, false);
    broken_sig.functions[0].ret_ty = Type::I32;
    let err_sig = host
        .hot_replace(id, broken_sig, StateMigration::FreshInit, None, None, &mut no_handler)
        .expect_err("signature break must roll back");
    assert!(matches!(err_sig, EmbedError::HotReplaceFailed { .. }));
    assert_eq!(host.call(id, "score", vec![Value::I64(10)]).expect("x10 test step"), Value::I64(21));

    // 3. Custom validator failure leaves v1 active.
    let reject = |_m: &slime_mir::Module| Err("policy rejected by validator".to_owned());
    let err_val = host
        .hot_replace(
            id,
            build_policy_module("policy", 4, 2, false),
            StateMigration::FreshInit,
            Some(&reject),
            None,
            &mut no_handler,
        )
        .expect_err("validator failure must roll back");
    assert!(matches!(err_val, EmbedError::HotReplaceFailed { .. }));
    assert_eq!(host.call(id, "score", vec![Value::I64(10)]).expect("x10 test step"), Value::I64(21));

    // 4. Valid upgrade commits atomically and preserves matching global `version`.
    let new_gen = host
        .hot_replace(
            id,
            build_policy_module("policy", 5, 3, false),
            StateMigration::PreserveMatchingGlobals,
            None,
            Some(("init", vec![])),
            &mut no_handler,
        )
        .expect("valid upgrade succeeds");
    assert_eq!(new_gen, 2);
    assert_eq!(host.call(id, "score", vec![Value::I64(10)]).expect("x10 test step"), Value::I64(53));
    assert_eq!(host.call(id, "get_version", vec![]).expect("x10 test step"), Value::I64(2));
}

#[test]
fn ten_plugin_editor_blocks_three_hostile_plugins_and_records_all_calls() {
    let mut host = EmbedHost::new(1_024);
    let secret_touched = Arc::new(AtomicBool::new(false));
    let mut handler = SecretGuardHandler {
        host_secret_touched: Arc::clone(&secret_touched),
        calls: 0,
    };

    // 7 benign isolated editor plugins.
    let benign_specs = [
        ("word_count", 1, 10),
        ("trim_trailing", 2, 0),
        ("indent_fix", 3, 1),
        ("todo_marker", 4, 2),
        ("line_length_warn", 5, 3),
        ("quote_balance", 6, 4),
        ("header_lint", 7, 5),
    ];
    let mut benign_ids = Vec::new();
    for (name, f, o) in benign_specs {
        let id = host
            .load_instance(build_policy_module(name, f, o, false), InstanceSpec::sandboxed(name))
            .expect("x10 test step");
        benign_ids.push((name, id, f, o));
    }

    // Hostile #1: tries to call undeclared Fs.read_secret.
    let h_reader = host
        .load_instance(
            build_cap_probe_module("hostile_reader", "Fs", "read_secret"),
            InstanceSpec::sandboxed("hostile_reader"),
        )
        .expect("x10 test step");

    // Hostile #2: infinite loop trying to slow/stall the editor.
    let mut spin_spec = InstanceSpec::sandboxed("hostile_spinner");
    spin_spec.limits.max_fuel = 2_000;
    let h_spinner = host
        .load_instance(build_infinite_loop_module("hostile_spinner"), spin_spec)
        .expect("x10 test step");

    // Hostile #3: tries to allocate past memory budget AND fails hot-reload.
    let mut oom_spec = InstanceSpec::sandboxed("hostile_oom");
    oom_spec.limits.max_memory_bytes = 256;
    let h_oom = host
        .load_instance(build_oom_module("hostile_oom", 1024), oom_spec)
        .expect("x10 test step");

    let err_r = host
        .call_with_handler(h_reader, "run", vec![Value::I64(1)], &mut handler)
        .expect_err("undeclared Fs.read_secret must fail");
    assert!(matches!(err_r, EmbedError::CapabilityDenied { ref cap, ref method, .. } if cap == "Fs" && method == "read_secret"));
    assert!(!secret_touched.load(Ordering::SeqCst), "denied capability must never reach host handler");

    let start = Instant::now();
    let err_s = host
        .call_with_handler(h_spinner, "run", vec![Value::I64(1)], &mut handler)
        .expect_err("spinner must exhaust fuel");
    assert!(matches!(err_s, EmbedError::FuelExhausted { used: 2_000, limit: 2_000, .. }));
    assert!(start.elapsed() < Duration::from_secs(2), "fuel stop must keep host fast");

    let err_m = host
        .call_with_handler(h_oom, "run", vec![Value::I64(1)], &mut handler)
        .expect_err("oom plugin must trap on memory budget");
    assert!(matches!(err_m, EmbedError::MemoryExhausted { .. }), "unexpected {err_m:?}");

    // All 7 benign plugins stay healthy and produce exact outputs.
    for (name, id, f, o) in benign_ids {
        let got = host
            .call_with_handler(id, "score", vec![Value::I64(12)], &mut handler)
            .unwrap_or_else(|e| panic!("benign plugin {name} failed: {e}"));
        assert_eq!(got, Value::I64(12 * f + o));
        assert_eq!(host.instance_stats(id).expect("x10 test step").fault_count, 0);
    }

    let recs = host.recording().records();
    assert!(recs.iter().any(|r| r.kind == CallRecordKind::CapabilityDenied && r.name == "Fs.read_secret"));
    assert!(recs.iter().filter(|r| r.kind == CallRecordKind::Fault).count() >= 3);
    assert!(recs.iter().filter(|r| r.kind == CallRecordKind::GuestEntry).count() >= 14);
}

#[inline(never)]
fn native_score_fn(x: i64) -> i64 {
    x.wrapping_mul(3).wrapping_add(7)
}

#[test]
fn native_plugin_requires_separate_trust_model_and_meets_sub_5ns_fast_path() {
    let artifact = b"x10-native-plugin-v1";
    let tampered = b"tampered-native-plugin";
    let digest = NativePluginSlot::digest_bytes(artifact);
    let mut host = EmbedHost::new(64);

    // Refused via load_instance (must use register_native_plugin).
    let mut nat_spec = InstanceSpec::sandboxed("fast_vm");
    nat_spec.kind = slime_vm::embed::PluginKind::Native {
        trust: NativeTrustMode::ExplicitlyTrusted {
            trust_label: "local-signed".to_owned(),
            expected_sha256_hex: digest.clone(),
            allow_boundary_taint: true,
        },
        sha256_hex: digest.clone(),
    };
    assert!(matches!(
        host.load_instance(build_policy_module("fast_vm", 1, 0, false), nat_spec),
        Err(EmbedError::NativeTrustDenied { .. })
    ));

    // Refused under default SandboxOnly policy.
    assert!(matches!(
        host.register_native_plugin("fast", native_score_fn, artifact, NativeTrustMode::SandboxOnly),
        Err(EmbedError::NativeTrustDenied { .. })
    ));
    // Refused when actual artifact bytes do not hash to expected_sha256_hex.
    assert!(matches!(
        host.register_native_plugin(
            "fast",
            native_score_fn,
            tampered,
            NativeTrustMode::ExplicitlyTrusted {
                trust_label: "local-signed".to_owned(),
                expected_sha256_hex: digest.clone(),
                allow_boundary_taint: true,
            },
        ),
        Err(EmbedError::NativeTrustDenied { .. })
    ));
    // Accepted under explicit trust matching hashed artifact bytes.
    let slot = host
        .register_native_plugin(
            "fast",
            native_score_fn,
            artifact,
            NativeTrustMode::ExplicitlyTrusted {
                trust_label: "local-signed".to_owned(),
                expected_sha256_hex: digest.clone(),
                allow_boundary_taint: true,
            },
        )
        .expect("explicit trusted native plugin accepted");
    assert_eq!(host.call_native_recorded("fast", 10).expect("x10 test step"), 37);
    assert!(host.recording().is_tainted(), "native call must mark recording tainted");

    // Honest benchmark of validated direct slot call: both pipelined and serial chained.
    let iters: u64 = 10_000_000;
    let sink = AtomicU64::new(0);
    let t0 = Instant::now();
    let mut acc = 0i64;
    for i in 0..iters {
        acc = acc.wrapping_add(slot.call_fast(std::hint::black_box(i as i64)));
    }
    let pipe_ns = t0.elapsed().as_nanos() as f64 / iters as f64;
    sink.store(acc as u64, Ordering::Relaxed);

    let t1 = Instant::now();
    let mut x = 1i64;
    for _ in 0..iters {
        x = slot.call_fast(std::hint::black_box(x));
    }
    let serial_ns = t1.elapsed().as_nanos() as f64 / iters as f64;
    sink.store(x as u64, Ordering::Relaxed);

    eprintln!(
        "X10_RUST_NATIVE_FAST_NS={pipe_ns:.3} X10_RUST_NATIVE_SERIAL_NS={serial_ns:.3} iters={iters} sink={}",
        sink.load(Ordering::Relaxed)
    );
    if !cfg!(debug_assertions) {
        assert!(
            serial_ns < 5.0,
            "serial native plugin call exceeded 5 ns budget: {serial_ns:.3} ns/call"
        );
    }
}

#[test]
fn cross_instance_budget_and_redaction_and_rollback_isolation() {
    let mut host = EmbedHost::new(128);

    // 1. Cross-instance budget: hostile A (fuel=12) calling neighbor B (fuel=50000) stops at A's budget.
    let mut spec_a = InstanceSpec::sandboxed("small_a");
    spec_a.limits.max_fuel = 12;
    spec_a.grants = vec![CapabilityGrant::methods("Host", ["bounce"])];
    let inst_a = host.load_instance(build_reentrant_module(), spec_a).expect("load a");
    let mut spec_b = InstanceSpec::sandboxed("big_b");
    spec_b.limits.max_fuel = 50_000;
    let inst_b = host.load_instance(build_infinite_loop_module("big_b"), spec_b).expect("load b");
    let mut h = ReentrantHandler {
        recurse: false,
        other_target: Some(inst_b),
        saw_other_err: false,
    };
    let err = host
        .call_with_handler(inst_a, "reenter_via_host", vec![Value::I64(1)], &mut h)
        .expect_err("caller fuel must cap callee");
    assert!(
        matches!(err, EmbedError::FuelExhausted { .. } | EmbedError::ReentrancyLimitExceeded { .. }),
        "unexpected {err:?}"
    );
    assert!(host.instance_stats(inst_b).expect("stats b").total_fuel_used <= 12);

    // 2. contains_secrets redacts error outcomes in recording.
    let mut secret_mod = build_trap_module("secret_mod", TrapCode::Panic);
    secret_mod.contains_secrets = true;
    let secret_id = host
        .load_instance(secret_mod, InstanceSpec::sandboxed("secret_mod"))
        .expect("load secret");
    let _ = host.call(secret_id, "run", vec![Value::I64(7)]);
    let secret_recs = host.recording().records_for(secret_id);
    assert!(secret_recs.iter().any(|r| r.kind == CallRecordKind::Fault && r.outcome == "<redacted>"));

    // 3. Failed hot_replace init does not leak uncommitted g2 records or cancel v1.
    struct CancelOnInitHandler;
    impl HostHandler for CancelOnInitHandler {
        fn handle(
            &mut self,
            cap: &str,
            method: &str,
            _args: &[Value],
            ctx: &mut HostCallCtx<'_, '_, '_>,
        ) -> Result<Value, EmbedError> {
            if cap == "Host" && method == "abort_init" {
                ctx.cancel_current();
                return Err(EmbedError::Cancelled {
                    instance: ctx.instance_id(),
                });
            }
            Err(EmbedError::CapabilityDenied {
                instance: ctx.instance_id(),
                cap: cap.to_owned(),
                method: method.to_owned(),
            })
        }
    }
    let mut v1_spec = InstanceSpec::sandboxed("hot_v1");
    v1_spec.grants = vec![CapabilityGrant::methods("Host", ["abort_init"])];
    let v1_id = host
        .load_instance(build_policy_module("hot_v1", 2, 1, false), v1_spec)
        .expect("load v1");
    let mut bad_init = build_policy_module("hot_v1", 9, 9, false);
    let f_abort = add_pub_fn(&mut bad_init, "abort_init", &[], Type::I64);
    bad_init.functions[f_abort.index()].needs.insert("Host");
    let dst = bad_init.functions[f_abort.index()].add_local("o", Type::I64, false, sp(0, 2));
    let bb = bad_init.functions[f_abort.index()].add_block();
    bad_init.functions[f_abort.index()].block_mut(bb).push(Statement::CapabilityCall {
        cap: "Host".to_owned(),
        method: "abort_init".to_owned(),
        args: vec![],
        dst: Some(Place::local(dst)),
        span: sp(0, 2),
    });
    bad_init.functions[f_abort.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(dst)),
        span: sp(0, 3),
    });
    let mut ah = CancelOnInitHandler;
    let _ = host
        .hot_replace(
            v1_id,
            bad_init,
            StateMigration::FreshInit,
            None,
            Some(("abort_init", vec![])),
            &mut ah,
        )
        .expect_err("aborting init must roll back");
    assert!(!host.cancel_token(v1_id).expect("token").is_cancelled(), "v1 token must stay uncancelled");
    assert!(
        host.recording()
            .records_for(v1_id)
            .iter()
            .all(|r| r.generation == 1),
        "failed staging init must not leak g2 records"
    );
    assert_eq!(host.call(v1_id, "score", vec![Value::I64(10)]).expect("v1 still runs"), Value::I64(21));
}
