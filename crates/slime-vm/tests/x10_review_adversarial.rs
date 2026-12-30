//! Blind adversarial tests for X10 embedded host API (`slime_vm::embed`).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use slime_mir::{
    BinOp, ConstValue, FuncId, Function, GlobalDef, GlobalId, LocalId, Module, Operand, Place,
    PrintFormat, Rvalue, Span, Statement, Terminator, TrapCode, Type,
};
use slime_vm::embed::{
    CallRecordKind, CancelToken, CapabilityGrant, DeterminismSeed, EmbedError, EmbedHost,
    HostCallCtx, HostHandler, InstanceId, InstanceSpec, NativePluginSlot, NativeTrustMode,
    PluginKind, StateMigration,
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

fn build_cap_module(name: &str, cap: &str, method: &str, contains_secrets: bool) -> Module {
    let mut m = Module::new(name);
    m.contains_secrets = contains_secrets;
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

fn build_spin_n_module(name: &str, count: i64) -> Module {
    let mut m = Module::new(name);
    let f = add_pub_fn(&mut m, "spin", &[], Type::I64);
    let i = m.functions[f.index()].add_local("i", Type::I64, true, sp(0, 2));
    let cond = m.functions[f.index()].add_local("cond", Type::Bool, false, sp(0, 3));
    let next = m.functions[f.index()].add_local("next", Type::I64, false, sp(0, 4));
    let bb0 = m.functions[f.index()].add_block();
    let bb_hdr = m.functions[f.index()].add_block();
    let bb_body = m.functions[f.index()].add_block();
    let bb_exit = m.functions[f.index()].add_block();
    m.functions[f.index()].block_mut(bb0).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))),
        span: sp(0, 2),
    });
    m.functions[f.index()].block_mut(bb0).set_term(Terminator::Goto(bb_hdr));
    m.functions[f.index()].block_mut(bb_hdr).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::Copy(Place::local(i)),
            rhs: Operand::Const(ConstValue::I64(count)),
        },
        span: sp(0, 3),
    });
    m.functions[f.index()].block_mut(bb_hdr).set_term(Terminator::Branch {
        cond: Operand::Copy(Place::local(cond)),
        then_block: bb_body,
        else_block: bb_exit,
        span: sp(0, 3),
    });
    m.functions[f.index()].block_mut(bb_body).push(Statement::Assign {
        place: Place::local(next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(i)),
            rhs: Operand::Const(ConstValue::I64(1)),
        },
        span: sp(0, 4),
    });
    m.functions[f.index()].block_mut(bb_body).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(next))),
        span: sp(0, 4),
    });
    m.functions[f.index()].block_mut(bb_body).set_term(Terminator::Goto(bb_hdr));
    m.functions[f.index()].block_mut(bb_exit).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(i)),
        span: sp(0, 5),
    });
    m
}

fn build_clock_and_init_module(name: &str, version: i64, init_calls_cancel: bool) -> Module {
    let mut m = Module::new(name);
    let g_ver = add_global(&mut m, "ver", version);
    let f_tick = add_pub_fn(&mut m, "tick", &[], Type::U64);
    m.functions[f_tick.index()].needs.insert("Clock");
    let t = m.functions[f_tick.index()].add_local("t", Type::U64, false, sp(0, 2));
    let bb = m.functions[f_tick.index()].add_block();
    m.functions[f_tick.index()].block_mut(bb).push(Statement::CapabilityCall {
        cap: "Clock".to_owned(),
        method: "tick".to_owned(),
        args: vec![],
        dst: Some(Place::local(t)),
        span: sp(0, 2),
    });
    m.functions[f_tick.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(t)),
        span: sp(0, 3),
    });

    let f_ver = add_pub_fn(&mut m, "get_ver", &[], Type::I64);
    let v = m.functions[f_ver.index()].add_local("v", Type::I64, false, sp(0, 4));
    let bb = m.functions[f_ver.index()].add_block();
    m.functions[f_ver.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(v),
        rvalue: Rvalue::ReadGlobal(g_ver),
        span: sp(0, 4),
    });
    m.functions[f_ver.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(v)),
        span: sp(0, 5),
    });

    let f_init = add_pub_fn(&mut m, "init", &[], Type::Unit);
    let ibb = m.functions[f_init.index()].add_block();
    if init_calls_cancel {
        m.functions[f_init.index()].needs.insert("Host");
        let tmp = m.functions[f_init.index()].add_local("tmp", Type::I64, false, sp(0, 6));
        m.functions[f_init.index()].block_mut(ibb).push(Statement::CapabilityCall {
            cap: "Host".to_owned(),
            method: "cancel_and_fail".to_owned(),
            args: vec![],
            dst: Some(Place::local(tmp)),
            span: sp(0, 6),
        });
        m.functions[f_init.index()].block_mut(ibb).set_term(Terminator::Trap {
            code: TrapCode::Panic,
            span: sp(0, 7),
        });
    } else {
        m.functions[f_init.index()].block_mut(ibb).push(Statement::Nop { span: sp(0, 6) });
        m.functions[f_init.index()].block_mut(ibb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(0, 7),
        });
    }
    m
}

fn build_reentrant_catch_module() -> Module {
    let mut m = Module::new("x10_adv_reent");
    let f_entry = add_pub_fn(&mut m, "entry", &[], Type::I64);
    m.functions[f_entry.index()].needs.insert("Host");
    let out = m.functions[f_entry.index()].add_local("out", Type::I64, false, sp(0, 2));
    let bb = m.functions[f_entry.index()].add_block();
    m.functions[f_entry.index()].block_mut(bb).push(Statement::CapabilityCall {
        cap: "Host".to_owned(),
        method: "catch_trap".to_owned(),
        args: vec![],
        dst: Some(Place::local(out)),
        span: sp(0, 2),
    });
    m.functions[f_entry.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(out)),
        span: sp(0, 3),
    });

    let f_boom = add_pub_fn(&mut m, "boom", &[], Type::I64);
    let bb = m.functions[f_boom.index()].add_block();
    m.functions[f_boom.index()].block_mut(bb).set_term(Terminator::Trap {
        code: TrapCode::DivideByZero,
        span: sp(0, 4),
    });
    m
}

fn build_print_flood_module(chunk_len: usize, loops: i64) -> Module {
    let mut m = Module::new("x10_adv_print");
    let f = add_pub_fn(&mut m, "flood", &[], Type::I64);
    let i = m.functions[f.index()].add_local("i", Type::I64, true, sp(0, 2));
    let cond = m.functions[f.index()].add_local("cond", Type::Bool, false, sp(0, 3));
    let next = m.functions[f.index()].add_local("next", Type::I64, false, sp(0, 4));
    let s = m.functions[f.index()].add_local(
        "s",
        Type::Slice {
            elem: Box::new(Type::U32),
            mutable: false,
        },
        false,
        sp(0, 5),
    );
    let bb0 = m.functions[f.index()].add_block();
    let bb_hdr = m.functions[f.index()].add_block();
    let bb_body = m.functions[f.index()].add_block();
    let bb_exit = m.functions[f.index()].add_block();

    m.functions[f.index()].block_mut(bb0).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))),
        span: sp(0, 2),
    });
    m.functions[f.index()].block_mut(bb0).push(Statement::Assign {
        place: Place::local(s),
        rvalue: Rvalue::StaticBytes(vec![b'A'; chunk_len]),
        span: sp(0, 5),
    });
    m.functions[f.index()].block_mut(bb0).set_term(Terminator::Goto(bb_hdr));

    m.functions[f.index()].block_mut(bb_hdr).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::Copy(Place::local(i)),
            rhs: Operand::Const(ConstValue::I64(loops)),
        },
        span: sp(0, 3),
    });
    m.functions[f.index()].block_mut(bb_hdr).set_term(Terminator::Branch {
        cond: Operand::Copy(Place::local(cond)),
        then_block: bb_body,
        else_block: bb_exit,
        span: sp(0, 3),
    });

    m.functions[f.index()].block_mut(bb_body).push(Statement::Print {
        format: PrintFormat::Str,
        value: Some(Operand::Copy(Place::local(s))),
        newline: false,
        span: sp(0, 6),
    });
    m.functions[f.index()].block_mut(bb_body).push(Statement::Assign {
        place: Place::local(next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(i)),
            rhs: Operand::Const(ConstValue::I64(1)),
        },
        span: sp(0, 4),
    });
    m.functions[f.index()].block_mut(bb_body).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(next))),
        span: sp(0, 4),
    });
    m.functions[f.index()].block_mut(bb_body).set_term(Terminator::Goto(bb_hdr));
    m.functions[f.index()].block_mut(bb_exit).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(i)),
        span: sp(0, 7),
    });
    m
}

struct HopHandler {
    neighbor: InstanceId,
}

impl HostHandler for HopHandler {
    fn handle(
        &mut self,
        cap: &str,
        method: &str,
        _args: &[Value],
        ctx: &mut HostCallCtx<'_, '_, '_>,
    ) -> Result<Value, EmbedError> {
        if cap == "Host" && method == "hop" {
            let v = ctx.call_instance(self.neighbor, "spin", vec![], self)?;
            return Ok(v);
        }
        Err(EmbedError::CapabilityDenied {
            instance: ctx.instance_id(),
            cap: cap.to_owned(),
            method: method.to_owned(),
        })
    }
}

struct ClockAndCancelHandler;

impl HostHandler for ClockAndCancelHandler {
    fn handle(
        &mut self,
        cap: &str,
        method: &str,
        _args: &[Value],
        ctx: &mut HostCallCtx<'_, '_, '_>,
    ) -> Result<Value, EmbedError> {
        match (cap, method) {
            ("Clock", "tick") => {
                let _ = ctx.next_rand_u64();
                Ok(Value::U64(ctx.advance_virtual_clock_ns(500)))
            }
            ("Host", "cancel_and_fail") => {
                ctx.cancel_current();
                Ok(Value::I64(0))
            }
            ("Host", "catch_trap") => {
                let inner = ctx.call_same("boom", vec![], self);
                assert!(matches!(inner, Err(EmbedError::GuestTrap { .. })));
                Ok(Value::I64(99))
            }
            _ => Err(EmbedError::CapabilityDenied {
                instance: ctx.instance_id(),
                cap: cap.to_owned(),
                method: method.to_owned(),
            }),
        }
    }
}

struct SecretErrHandler;

impl HostHandler for SecretErrHandler {
    fn handle(
        &mut self,
        _cap: &str,
        _method: &str,
        _args: &[Value],
        _ctx: &mut HostCallCtx<'_, '_, '_>,
    ) -> Result<Value, EmbedError> {
        Err(EmbedError::Runtime("TOP_SECRET_CREDENTIAL_98765".to_owned()))
    }
}

#[test]
fn cross_instance_reentrancy_shares_top_level_fuel_budget() {
    let mut host = EmbedHost::new(256);
    let mut spec_a = InstanceSpec::sandboxed("hostile_a");
    spec_a.limits.max_fuel = 100;
    spec_a.grants = vec![CapabilityGrant::methods("Host", ["hop"])];
    let inst_a = host
        .load_instance(build_cap_module("hostile_a", "Host", "hop", false), spec_a)
        .expect("load a");

    let mut spec_b = InstanceSpec::sandboxed("neighbor_b");
    spec_b.limits.max_fuel = 100_000;
    let inst_b = host
        .load_instance(build_spin_n_module("neighbor_b", 500), spec_b)
        .expect("load b");

    let mut handler = HopHandler { neighbor: inst_b };
    let res = host.call_with_handler(inst_a, "run", vec![Value::I64(1)], &mut handler);
    assert!(
        matches!(res, Err(EmbedError::FuelExhausted { .. })),
        "cross-instance hop must debit caller top-level fuel budget, got {res:?}"
    );
}

#[test]
fn caught_call_same_fault_is_recorded_and_counted() {
    let mut host = EmbedHost::new(128);
    let mut spec = InstanceSpec::sandboxed("reent");
    spec.grants = vec![CapabilityGrant::methods("Host", ["catch_trap"])];
    let id = host
        .load_instance(build_reentrant_catch_module(), spec)
        .expect("load reent");

    let mut h = ClockAndCancelHandler;
    let val = host
        .call_with_handler(id, "entry", vec![], &mut h)
        .expect("outer caught trap returns fallback");
    assert_eq!(val, Value::I64(99));

    let stats = host.instance_stats(id).expect("stats");
    assert!(
        stats.fault_count >= 1,
        "caught inner call_same trap must increment fault_count, got {}",
        stats.fault_count
    );
    assert!(
        host.recording()
            .records()
            .iter()
            .any(|r| r.instance == id && r.kind == CallRecordKind::Fault),
        "caught inner call_same trap must emit a Fault record"
    );
}

#[test]
fn hot_replace_preserves_clock_rng_fuel_and_isolates_failed_init_cancel_and_records() {
    let mut host = EmbedHost::new(128);
    let mut spec = InstanceSpec::sandboxed("policy");
    spec.determinism = DeterminismSeed {
        virtual_clock_ns: 10_000,
        rng_seed: 0xfeed_face_cafe_babe,
        input_digest: 7,
    };
    spec.grants = vec![
        CapabilityGrant::methods("Clock", ["tick"]),
        CapabilityGrant::methods("Host", ["cancel_and_fail"]),
    ];
    let id = host
        .load_instance(build_clock_and_init_module("policy", 1, false), spec)
        .expect("load v1");

    let mut h = ClockAndCancelHandler;
    let t1 = host.call_with_handler(id, "tick", vec![], &mut h).expect("tick 1");
    assert_eq!(t1, Value::U64(10_500));
    let before = host.instance_stats(id).expect("stats before");

    // Failed init that calls cancel_current must NOT cancel old guest or emit g2 records.
    let err = host
        .hot_replace(
            id,
            build_clock_and_init_module("policy", 2, true),
            StateMigration::FreshInit,
            None,
            Some(("init", vec![])),
            &mut h,
        )
        .expect_err("failing init must roll back");
    assert!(matches!(err, EmbedError::HotReplaceFailed { .. }));
    assert!(
        !host.cancel_token(id).expect("cancel token").is_cancelled(),
        "failed staging init must not leave previous guest permanently cancelled"
    );
    assert_eq!(
        host.call_with_handler(id, "get_ver", vec![], &mut h).expect("v1 still usable"),
        Value::I64(1)
    );
    assert!(
        !host
            .recording()
            .records()
            .iter()
            .any(|r| r.instance == id && r.generation == 2),
        "rolled-back staging init must not record uncommitted generation 2 events"
    );

    // Valid hot replace must preserve monotonic clock, RNG progression, and account init fuel.
    let g2 = host
        .hot_replace(
            id,
            build_clock_and_init_module("policy", 2, false),
            StateMigration::PreserveMatchingGlobals,
            None,
            Some(("init", vec![])),
            &mut h,
        )
        .expect("valid upgrade succeeds");
    assert_eq!(g2, 2);
    let after = host.instance_stats(id).expect("stats after");
    assert!(
        after.virtual_clock_ns >= before.virtual_clock_ns,
        "virtual clock rewound on hot replace: {} -> {}",
        before.virtual_clock_ns,
        after.virtual_clock_ns
    );
    assert_eq!(
        after.rng_state, before.rng_state,
        "rng_state rewound on hot replace"
    );
    assert!(
        after.total_fuel_used > before.total_fuel_used,
        "init_fn fuel must be charged to total_fuel_used"
    );
}

#[test]
fn load_instance_refuses_unsandboxed_native_kind() {
    let mut host = EmbedHost::new(32);
    let digest = NativePluginSlot::digest_bytes(b"some-native-artifact");
    let mut spec = InstanceSpec::sandboxed("native_as_vm");
    spec.kind = PluginKind::Native {
        trust: NativeTrustMode::ExplicitlyTrusted {
            trust_label: "local-signed".to_owned(),
            expected_sha256_hex: digest.clone(),
            allow_boundary_taint: true,
        },
        sha256_hex: digest,
    };
    let res = host.load_instance(build_spin_n_module("native_as_vm", 1), spec);
    assert!(
        matches!(res, Err(EmbedError::NativeTrustDenied { .. })),
        "load_instance must not run PluginKind::Native inside a VM slot untainted, got {res:?}"
    );
}

#[test]
fn register_native_plugin_hashes_actual_artifact_bytes() {
    let good_bytes = b"x10-verified-native-binary-v1";
    let bad_bytes = b"x10-tampered-native-binary-v1";
    let expected = NativePluginSlot::digest_bytes(good_bytes);
    let mut host = EmbedHost::new(16);
    let err = host.register_native_plugin(
        "tampered",
        native_step,
        bad_bytes,
        NativeTrustMode::ExplicitlyTrusted {
            trust_label: "local-signed".to_owned(),
            expected_sha256_hex: expected.clone(),
            allow_boundary_taint: true,
        },
    );
    assert!(
        matches!(err, Err(EmbedError::NativeTrustDenied { .. })),
        "tampered artifact bytes must be rejected even when expected digest matches good bytes"
    );
    let ok = host.register_native_plugin(
        "valid",
        native_step,
        good_bytes,
        NativeTrustMode::ExplicitlyTrusted {
            trust_label: "local-signed".to_owned(),
            expected_sha256_hex: expected,
            allow_boundary_taint: true,
        },
    );
    assert!(ok.is_ok(), "matching artifact bytes must register cleanly");
}

#[test]
fn contains_secrets_redacts_error_outcomes_in_recording() {
    let mut host = EmbedHost::new(64);
    let mut spec = InstanceSpec::sandboxed("secret_plugin");
    spec.grants = vec![CapabilityGrant::methods("Secret", ["fetch"])];
    let id = host
        .load_instance(build_cap_module("secret_plugin", "Secret", "fetch", true), spec)
        .expect("load secret plugin");

    let mut h = SecretErrHandler;
    let _ = host.call_with_handler(id, "run", vec![Value::I64(42)], &mut h);
    let canonical = host.recording().format_canonical();
    assert!(
        !canonical.contains("TOP_SECRET_CREDENTIAL_98765"),
        "secret error string leaked into canonical recording:\n{canonical}"
    );
}

#[test]
fn stdout_print_flood_respects_memory_budget() {
    let mut host = EmbedHost::new(64);
    let mut spec = InstanceSpec::sandboxed("printer");
    spec.limits.max_memory_bytes = 256;
    spec.limits.max_fuel = 10_000;
    let id = host
        .load_instance(build_print_flood_module(1024, 10), spec)
        .expect("load printer");
    let res = host.call(id, "flood", vec![]);
    assert!(
        matches!(res, Err(EmbedError::MemoryExhausted { .. })),
        "unbounded stdout print must trip MemoryExhausted, got {res:?}"
    );
    let _ = CancelToken::new();
}

#[inline(never)]
fn native_step(x: i64) -> i64 {
    x.wrapping_mul(3).wrapping_add(7)
}

#[test]
fn serial_dependency_chained_native_call_latency_under_5ns() {
    let bytes = b"serial-bench-v1";
    let digest = NativePluginSlot::digest_bytes(bytes);
    let mut host = EmbedHost::new(16);
    let slot = host
        .register_native_plugin(
            "serial_fast",
            native_step,
            bytes,
            NativeTrustMode::ExplicitlyTrusted {
                trust_label: "local-signed".to_owned(),
                expected_sha256_hex: digest,
                allow_boundary_taint: true,
            },
        )
        .expect("register native plugin");

    let iters: u64 = 10_000_000;
    let mut x = 1i64;
    let t0 = Instant::now();
    for _ in 0..iters {
        x = slot.call_fast(std::hint::black_box(x));
    }
    let serial_ns = t0.elapsed().as_nanos() as f64 / iters as f64;
    let sink = AtomicU64::new(x as u64);

    let mut ex = 1i64;
    let t1 = Instant::now();
    for _ in 0..iters {
        ex = std::hint::black_box(ex.wrapping_mul(3).wrapping_add(7));
    }
    let inline_ns = t1.elapsed().as_nanos() as f64 / iters as f64;
    let _ = sink.load(Ordering::Relaxed);
    eprintln!(
        "X10_ADV_RUST_SERIAL_NS={serial_ns:.3} INLINE_NS={inline_ns:.3} DELTA_NS={:.3} out={}",
        serial_ns - inline_ns,
        x
    );
    if !cfg!(debug_assertions) {
        assert!(
            serial_ns < 5.0,
            "serial dependency-chained native call exceeded 5 ns: {serial_ns:.3} ns"
        );
    }
}
