#![allow(clippy::unwrap_used, missing_docs)]
use std::collections::BTreeMap;

use slime_mir::*;
use slime_replay::*;
use slime_vm::*;

fn sp(s: u32, e: u32) -> Span {
    Span::new(0, s, e)
}

/// Builds the exact 0-based landing flight simulation from `examples/04_landing_flight.slime`:
/// - World `Flight { height: i32, speed: i32 }` (initial: height=240, speed=4)
/// - Input `Controls { braking: bool }` (inputs[t] transitions state t -> t+1)
/// - `@params thrust_mult: i32` (default 1)
/// - `step_x1`: `speed = speed + 1 - brake * thrust_mult`
/// - `step_floor4_x3`: `speed = max(4, speed + 1 - brake * 3)`
fn build_landing_module() -> (Module, StructId, StructId, GlobalId) {
    let mut m = Module::new("landing_flight");
    let flight_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Flight".into(),
        fields: vec![
            FieldDef { name: "height".into(), ty: Type::I32, span: sp(1, 10), default_value: Some(ConstValue::I32(240)) },
            FieldDef { name: "speed".into(), ty: Type::I32, span: sp(11, 20), default_value: Some(ConstValue::I32(4)) },
        ],
        is_copy: true,
        is_world: true,
        span: sp(0, 20),
    });
    let controls_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Controls".into(),
        fields: vec![
            FieldDef { name: "braking".into(), ty: Type::Bool, span: sp(21, 30), default_value: Some(ConstValue::Bool(false)) },
        ],
        is_copy: true,
        is_world: false,
        span: sp(20, 30),
    });
    let thrust_param = m.add_global(GlobalDef {
        id: GlobalId(0),
        name: "thrust_mult".into(),
        ty: Type::I32,
        init: ConstValue::I32(1),
        is_param: true,
        is_mut: true,
        span: sp(31, 40),
    });
    let _non_param = m.add_global(GlobalDef {
        id: GlobalId(0),
        name: "secret_const".into(),
        ty: Type::I32,
        init: ConstValue::I32(42),
        is_param: false,
        is_mut: false,
        span: sp(41, 50),
    });

    // Helper builder for `advance(ship, input) -> Flight`
    let build_step = |m: &mut Module, name: &str, use_param: bool, mult: i32, floor4: bool, speed_span: Span| {
        let mut f = Function::new(name, Type::Struct(flight_id), sp(0, 100));
        f.is_step = true;
        f.is_no_alloc = true;
        let ship = f.add_param("ship", Type::Struct(flight_id), true, sp(0, 5));
        let input = f.add_param("input", Type::Struct(controls_id), false, sp(6, 10));
        let h = f.add_local("h", Type::I32, false, sp(0, 1));
        let is_landed = f.add_local("landed", Type::Bool, false, sp(0, 1));
        let brk = f.add_local("brk", Type::I32, false, sp(0, 1));
        let sp_cur = f.add_local("sp_cur", Type::I32, false, sp(0, 1));
        let sp_p1 = f.add_local("sp_p1", Type::I32, false, sp(0, 1));
        let tm = f.add_local("tm", Type::I32, false, sp(0, 1));
        let thrust = f.add_local("thrust", Type::I32, false, sp(0, 1));
        let sp_new = f.add_local("sp_new", Type::I32, false, sp(0, 1));
        let too_slow = f.add_local("ts", Type::Bool, false, sp(0, 1));
        let h_raw = f.add_local("h_raw", Type::I32, false, sp(0, 1));
        let h_neg = f.add_local("h_neg", Type::Bool, false, sp(0, 1));

        let b0 = f.add_block();
        let b_done = f.add_block();
        let b_step = f.add_block();
        let b_brake_on = f.add_block();
        let b_brake_off = f.add_block();
        let b_calc = f.add_block();
        let b_floor = f.add_block();
        let b_height = f.add_block();
        let b_clamp_zero = f.add_block();
        let b_store_h = f.add_block();

        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(h),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(ship).field(0))),
            span: sp(50, 55),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(is_landed),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: Operand::copy_local(h),
                rhs: Operand::Const(ConstValue::I32(0)),
            },
            span: sp(50, 55),
        });
        f.block_mut(b0).set_term(Terminator::Branch {
            cond: Operand::copy_local(is_landed),
            then_block: b_done,
            else_block: b_step,
            span: sp(50, 55),
        });

        f.block_mut(b_done).set_term(Terminator::Return {
            value: Operand::copy_local(ship),
            span: sp(56, 60),
        });

        f.block_mut(b_step).set_term(Terminator::Branch {
            cond: Operand::Copy(Place::local(input).field(0)),
            then_block: b_brake_on,
            else_block: b_brake_off,
            span: sp(61, 65),
        });
        f.block_mut(b_brake_on).push(Statement::Assign {
            place: Place::local(brk),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(1))),
            span: sp(61, 65),
        });
        f.block_mut(b_brake_on).set_term(Terminator::Goto(b_calc));
        f.block_mut(b_brake_off).push(Statement::Assign {
            place: Place::local(brk),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
            span: sp(61, 65),
        });
        f.block_mut(b_brake_off).set_term(Terminator::Goto(b_calc));

        f.block_mut(b_calc).push(Statement::Assign {
            place: Place::local(sp_cur),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(ship).field(1))),
            span: speed_span,
        });
        f.block_mut(b_calc).push(Statement::Assign {
            place: Place::local(sp_p1),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(sp_cur),
                rhs: Operand::Const(ConstValue::I32(1)),
            },
            span: speed_span,
        });
        if use_param {
            f.block_mut(b_calc).push(Statement::Assign {
                place: Place::local(tm),
                rvalue: Rvalue::ReadGlobal(thrust_param),
                span: speed_span,
            });
        } else {
            f.block_mut(b_calc).push(Statement::Assign {
                place: Place::local(tm),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(mult))),
                span: speed_span,
            });
        }
        f.block_mut(b_calc).push(Statement::Assign {
            place: Place::local(thrust),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedMul,
                lhs: Operand::copy_local(brk),
                rhs: Operand::copy_local(tm),
            },
            span: speed_span,
        });
        f.block_mut(b_calc).push(Statement::Assign {
            place: Place::local(sp_new),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedSub,
                lhs: Operand::copy_local(sp_p1),
                rhs: Operand::copy_local(thrust),
            },
            span: speed_span,
        });
        if floor4 {
            f.block_mut(b_calc).push(Statement::Assign {
                place: Place::local(too_slow),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::Lt,
                    lhs: Operand::copy_local(sp_new),
                    rhs: Operand::Const(ConstValue::I32(4)),
                },
                span: speed_span,
            });
            f.block_mut(b_calc).set_term(Terminator::Branch {
                cond: Operand::copy_local(too_slow),
                then_block: b_floor,
                else_block: b_height,
                span: speed_span,
            });
            f.block_mut(b_floor).push(Statement::Assign {
                place: Place::local(sp_new),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(4))),
                span: speed_span,
            });
            f.block_mut(b_floor).set_term(Terminator::Goto(b_height));
        } else {
            f.block_mut(b_calc).set_term(Terminator::Goto(b_height));
        }

        f.block_mut(b_height).push(Statement::Assign {
            place: Place::local(ship).field(1),
            rvalue: Rvalue::Use(Operand::copy_local(sp_new)),
            span: speed_span,
        });
        f.block_mut(b_height).push(Statement::Assign {
            place: Place::local(h_raw),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedSub,
                lhs: Operand::copy_local(h),
                rhs: Operand::copy_local(sp_new),
            },
            span: sp(80, 95),
        });
        f.block_mut(b_height).push(Statement::Assign {
            place: Place::local(h_neg),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::copy_local(h_raw),
                rhs: Operand::Const(ConstValue::I32(0)),
            },
            span: sp(80, 95),
        });
        f.block_mut(b_height).set_term(Terminator::Branch {
            cond: Operand::copy_local(h_neg),
            then_block: b_clamp_zero,
            else_block: b_store_h,
            span: sp(80, 95),
        });
        f.block_mut(b_clamp_zero).push(Statement::Assign {
            place: Place::local(ship).field(0),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
            span: sp(80, 95),
        });
        f.block_mut(b_clamp_zero).set_term(Terminator::Goto(b_done));
        f.block_mut(b_store_h).push(Statement::Assign {
            place: Place::local(ship).field(0),
            rvalue: Rvalue::Use(Operand::copy_local(h_raw)),
            span: sp(80, 95),
        });
        f.block_mut(b_store_h).set_term(Terminator::Goto(b_done));

        m.add_function(f);
    };

    build_step(&mut m, "step_param", true, 1, false, sp(100, 120));
    build_step(&mut m, "step_floor4_x3", false, 3, true, sp(200, 225));
    verify_all(&mut m).unwrap();
    (m, flight_id, controls_id, thrust_param)
}

fn flight_fields(v: &Value) -> (i32, i32) {
    let Value::Struct { fields, .. } = v else { panic!("expected Flight struct") };
    let (Value::I32(h), Value::I32(s)) = (&fields[0], &fields[1]) else { panic!("bad fields") };
    (*h, *s)
}

fn braking_tape(cid: StructId, start: u32, ticks: u32) -> Tape<Value> {
    Tape::generate(TapeHeader::default(), ticks, |t| Value::Struct {
        id: cid,
        fields: vec![Value::Bool(t >= start)],
    })
    .unwrap()
}

#[test]
fn landing_flight_zero_based_matrix_branch_diff_and_write_trace() {
    let (m, fid, cid, _) = build_landing_module();
    let launch = Value::Struct {
        id: fid,
        fields: vec![Value::I32(240), Value::I32(4)],
    };
    let landed = |v: &Value| flight_fields(v).0 == 0;

    // 1. Verify all 9 exact outcomes matching `examples/04_landing_flight.slime` (0-based starts: 11, 12, 13).
    let cases_x1 = [(11, 20, 15), (12, 20, 16), (13, 19, 17)];
    for (start, exp_tick, exp_speed) in cases_x1 {
        let mut params = BTreeMap::new();
        params.insert("thrust_mult".into(), Value::I32(1));
        let run = Run::simulate(
            &m,
            launch.clone(),
            braking_tape(cid, start, 40),
            params,
            RunConfig { step_fn: "step_param".into(), checkpoint_interval: 5, ..Default::default() },
        )
        .unwrap();
        let (t, s) = run.first(landed).unwrap().unwrap();
        assert_eq!((t, flight_fields(&s).1), (exp_tick, exp_speed));
    }

    // x2 via typed @params override
    let mut p2 = BTreeMap::new();
    p2.insert("thrust_mult".into(), Value::I32(2));
    let r11_x2 = Run::simulate(
        &m, launch.clone(), braking_tape(cid, 11, 40), p2.clone(),
        RunConfig { step_fn: "step_param".into(), checkpoint_interval: 5, ..Default::default() },
    ).unwrap();
    assert!(r11_x2.first(landed).unwrap().is_none(), "brake@11 x2 should stay airborne");
    assert_eq!(flight_fields(&r11_x2.final_state().unwrap()).1, -14);
    for (start, exp_tick, exp_speed) in [(12, 24, 4), (13, 21, 9)] {
        let r = Run::simulate(
            &m, launch.clone(), braking_tape(cid, start, 40), p2.clone(),
            RunConfig { step_fn: "step_param".into(), checkpoint_interval: 5, ..Default::default() },
        ).unwrap();
        let (t, s) = r.first(landed).unwrap().unwrap();
        assert_eq!((t, flight_fields(&s).1), (exp_tick, exp_speed));
    }

    // floor4 + x3 via replay_using
    for (start, exp_tick, exp_speed) in [(11, 38, 4), (12, 33, 4), (13, 29, 4)] {
        let r = Run::simulate(
            &m, launch.clone(), braking_tape(cid, start, 40), BTreeMap::new(),
            RunConfig { step_fn: "step_floor4_x3".into(), checkpoint_interval: 5, ..Default::default() },
        ).unwrap();
        let (t, s) = r.first(landed).unwrap().unwrap();
        assert_eq!((t, flight_fields(&s).1), (exp_tick, exp_speed));
    }

    // 2. Branch after tick 12 switching to floor4+x3: matches prefix 0..=12, diverges at tick 13 (16 vs 14)!
    let mut p1 = BTreeMap::new();
    p1.insert("thrust_mult".into(), Value::I32(1));
    let base = Run::simulate(
        &m, launch.clone(), braking_tape(cid, 12, 40), p1,
        RunConfig { step_fn: "step_param".into(), checkpoint_interval: 5, ..Default::default() },
    ).unwrap();
    let mut br = base.branch(12).unwrap();
    // Non-@params global MUST be rejected (no magic symbol patching!).
    assert!(matches!(
        br.replace_param("secret_const", Value::I32(99)),
        Err(ReplayError::InvalidParam { .. })
    ));
    br.set_step("step_floor4_x3");
    let alt = br.run(28).unwrap();

    // Parent stays immutable.
    assert_eq!(base.first(landed).unwrap().unwrap().0, 20);
    // Prefix ticks 0..=12 match identically.
    for t in 0..=12 {
        assert_eq!(base.at(t).unwrap(), alt.at(t).unwrap());
    }

    let witness = base
        .pinpoint_divergence(&alt, |v| flight_fields(v).1)
        .unwrap()
        .unwrap();
    assert_eq!(witness.diff.tick, 13);
    assert_eq!(witness.transition_tick, 12);
    assert_eq!(witness.diff.left, 16);
    assert_eq!(witness.diff.right, 14);
    assert!(witness.left_writes.iter().any(|w| w.span == sp(100, 120) && w.field_path == ".1"));
    assert!(witness.right_writes.iter().any(|w| w.span == sp(200, 225) && w.field_path == ".1"));
    let (alt_hit_t, alt_hit_s) = alt.first(landed).unwrap().unwrap();
    assert_eq!(alt_hit_t, 33);
    assert!(flight_fields(&alt_hit_s).1 <= 5);

    // 3. Branch after tick 20 fixes 0/3 flights (all already impacted!).
    for start in [11, 12, 13] {
        let mut pr = BTreeMap::new();
        pr.insert("thrust_mult".into(), Value::I32(1));
        let r = Run::simulate(
            &m, launch.clone(), braking_tape(cid, start, 40), pr,
            RunConfig { step_fn: "step_param".into(), checkpoint_interval: 5, ..Default::default() },
        ).unwrap();
        let mut br20 = r.branch(20).unwrap();
        br20.set_step("step_floor4_x3");
        let after20 = br20.run(20).unwrap();
        let (t, s) = after20.first(landed).unwrap().unwrap();
        assert!(t <= 20 && flight_fields(&s).1 > 5);
    }
}

#[test]
fn tape_binary_and_json_codecs_and_defensive_rejection() {
    let mut header = TapeHeader {
        version: TAPE_FORMAT_VERSION,
        schema_hash: 0xdead_beef_cafe_babe,
        profile: DeterminismProfile::Portable,
        tick_rate_hz: 60,
        seed: 12345,
        initial_state_hash: 0x0102_0304_0506_0708,
        code_identity: "build-v0.1\n\"quoted\"".into(),
        asset_identity: "assets-1".into(),
    };
    header.seed = 42;
    let mut tape = Tape::new(
        header,
        vec![Value::Bool(false), Value::Bool(true), Value::I32(-7)],
    )
    .unwrap();
    tape.assertions.push(TapeAssertion {
        name: "safe_touchdown".into(),
        tick: 3,
        field_path: "ship.speed".into(),
        op: AssertOp::Le,
        expected_i64: 5,
    });

    // Binary round-trip
    let bin = encode_tape_bin(&tape).unwrap();
    let bin_dec = decode_tape_bin(&bin).unwrap();
    assert_eq!(bin_dec, tape);

    // JSON round-trip (with newline & quotes escaped!)
    let json = encode_tape_json(&tape).unwrap();
    let json_dec = decode_tape_json(&json).unwrap();
    assert_eq!(json_dec, tape);

    // Defensive binary rejections
    assert!(decode_tape_bin(&[]).is_err());
    assert!(decode_tape_bin(&bin[..bin.len() - 1]).is_err()); // truncated
    let mut trailing = bin.clone();
    trailing.push(0);
    assert!(decode_tape_bin(&trailing).is_err()); // trailing
    let mut flipped = bin.clone();
    flipped[10] ^= 0x01;
    assert!(decode_tape_bin(&flipped).is_err()); // checksum mismatch
    let mut bad_magic = bin.clone();
    bad_magic[0] = b'X';
    assert!(decode_tape_bin(&bad_magic).is_err());

    // Defensive JSON rejections
    assert!(decode_tape_json("{}").is_err());
    assert!(decode_tape_json("not json").is_err());
    assert!(decode_tape_json(&json.replace("\"portable\"", "\"bogus\"")).is_err());
    assert!(decode_tape_json(&json.replace("\"version\": 1", "\"version\": 99")).is_err());

    // Shift validation
    let shifted = tape.shift(
        |v| matches!(v, Value::Bool(true)),
        |v| matches!(v, Value::Bool(false)),
        Value::Bool(false),
        -1,
    ).unwrap();
    assert_eq!(shifted.inputs[0], Value::Bool(true));
    assert_eq!(shifted.inputs[1], Value::Bool(false));
    // Shift out of range rejected
    assert!(matches!(
        tape.shift(|v| matches!(v, Value::Bool(true)), |v| matches!(v, Value::Bool(false)), Value::Bool(false), -2),
        Err(ReplayError::InvalidShift { .. })
    ));
    // Shift collision rejected
    assert!(matches!(
        tape.shift(|v| matches!(v, Value::Bool(true)), |v| matches!(v, Value::Bool(false)), Value::Bool(false), 1),
        Err(ReplayError::InvalidShift { .. })
    ));
}

#[test]
fn checkpoint_budget_evicts_unpinned_and_protects_pinned() {
    let s = |x: i32| snapshot_world(&Value::I32(x)).unwrap();
    let unit_sz = s(0).bytes.len();
    let mut store = CheckpointStore::new(unit_sz * 3);

    store.insert(0, s(0), true).unwrap(); // pinned
    store.insert(10, s(10), false).unwrap();
    store.insert(20, s(20), false).unwrap();
    assert_eq!(store.len(), 3);

    // Adding tick 30 evicts tick 10 (oldest unpinned), keeping pinned tick 0!
    store.insert(30, s(30), false).unwrap();
    assert_eq!(store.evicted_count(), 1);
    assert!(store.get_exact(0).is_some());
    assert!(store.get_exact(10).is_none());
    assert!(store.get_exact(20).is_some());
    assert!(store.get_exact(30).is_some());

    // Failed oversized replacement of a pinned tick must leave existing pinned + unpinned intact!
    let huge = snapshot_world(&Value::Array(vec![Value::I32(0); 32])).unwrap();
    let evicted_before = store.evicted_count();
    assert!(matches!(
        store.insert(0, huge, true),
        Err(ReplayError::BudgetExceeded { .. })
    ));
    assert_eq!(store.evicted_count(), evicted_before);
    assert!(store.get_exact(0).is_some());
    assert!(store.get_exact(20).is_some());
    assert!(store.get_exact(30).is_some());

    // Pin remaining slots and confirm BudgetExceeded never evicts pinned entries.
    store.pin(20);
    store.pin(30);
    assert!(matches!(
        store.insert(40, s(40), false),
        Err(ReplayError::BudgetExceeded { .. })
    ));
    assert_eq!(store.len(), 3);
    assert!(store.get_exact(0).is_some());
    assert!(store.get_exact(20).is_some());
    assert!(store.get_exact(30).is_some());
}

#[test]
fn minimize_preserves_exact_failure_reason() {
    let mut m = Module::new("min_mod");
    let mut f = Function::new("acc_step", Type::I32, sp(0, 10));
    let w = f.add_param("w", Type::I32, false, sp(0, 1));
    let i = f.add_param("i", Type::I32, false, sp(0, 1));
    let sum = f.add_local("s", Type::I32, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(sum),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(w),
            rhs: Operand::copy_local(i),
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(sum),
        span: sp(0, 1),
    });
    m.add_function(f);
    verify_all(&mut m).unwrap();

    // 16 ticks of noise + 1 spike of 500 -> predicate w >= 500!
    let mut inputs = vec![Value::I32(0); 16];
    inputs[11] = Value::I32(500);
    inputs[3] = Value::I32(1);
    let tape = Tape::new(TapeHeader::default(), inputs).unwrap();
    let run = Run::simulate(
        &m,
        Value::I32(0),
        tape,
        BTreeMap::new(),
        RunConfig { step_fn: "acc_step".into(), checkpoint_interval: 4, ..Default::default() },
    )
    .unwrap();

    let min_res = run
        .minimize(|v| matches!(v, Value::I32(x) if *x >= 500), Value::I32(0), 64)
        .unwrap();
    assert_eq!(min_res.reason, FailureReason::Predicate);
    assert!(min_res.found_smaller);
    assert_eq!(min_res.minimized_tape.len(), 1);
    assert_eq!(min_res.minimized_tape.inputs, vec![Value::I32(500)]);
}

#[test]
fn zero_heuristic_schema_validation() {
    let field = |name: &str, ty: Type, def: Option<ConstValue>| FieldDef {
        name: name.into(),
        ty,
        span: sp(0, 1),
        default_value: def,
    };
    let old = StructDef {
        id: StructId(0),
        name: "W".into(),
        fields: vec![
            field("x", Type::I32, None),
            field("y", Type::F32, None),
            field("old_flag", Type::Bool, None),
        ],
        is_copy: true,
        is_world: true,
        span: sp(0, 1),
    };

    // Reorder + drop old_flag + add mass WITH explicit default -> VALID!
    let ok_new = StructDef {
        id: StructId(0),
        name: "W".into(),
        fields: vec![
            field("y", Type::F32, None),
            field("mass", Type::F32, Some(ConstValue::F32(1.0))),
            field("x", Type::I32, None),
        ],
        is_copy: true,
        is_world: true,
        span: sp(0, 1),
    };
    let plan = validate_schema_transition(&old, &ok_new, &[]).unwrap();
    let old_val = Value::Struct {
        id: StructId(0),
        fields: vec![Value::I32(7), Value::F32(2.5), Value::Bool(true)],
    };
    let new_val = apply_schema_plan(&old_val, &ok_new, &plan).unwrap();
    assert_eq!(
        new_val,
        Value::Struct {
            id: StructId(0),
            fields: vec![Value::F32(2.5), Value::F32(1.0), Value::I32(7)],
        }
    );

    // Added field WITHOUT default -> REJECTED!
    let no_def = StructDef {
        id: StructId(0),
        name: "W".into(),
        fields: vec![
            field("x", Type::I32, None),
            field("y", Type::F32, None),
            field("old_flag", Type::Bool, None),
            field("mass", Type::F32, None),
        ],
        is_copy: true,
        is_world: true,
        span: sp(0, 1),
    };
    assert!(matches!(
        validate_schema_transition(&old, &no_def, &[]),
        Err(ReplayError::SchemaIncompatible { .. })
    ));

    // Ambiguous rename (drop old_flag: Bool, add new_flag: Bool) -> REJECTED without explicit mapping!
    let ambig = StructDef {
        id: StructId(0),
        name: "W".into(),
        fields: vec![
            field("x", Type::I32, None),
            field("y", Type::F32, None),
            field("new_flag", Type::Bool, Some(ConstValue::Bool(false))),
        ],
        is_copy: true,
        is_world: true,
        span: sp(0, 1),
    };
    assert!(matches!(
        validate_schema_transition(&old, &ambig, &[]),
        Err(ReplayError::SchemaIncompatible { .. })
    ));
    // With explicit rename mapping -> ACCEPTED!
    assert!(validate_schema_transition(&old, &ambig, &[("old_flag".into(), "new_flag".into())]).is_ok());

    // Duplicate source mapping (mapping old_flag to both new_a and new_b) -> REJECTED!
    let dup_dst = StructDef {
        id: StructId(0),
        name: "W".into(),
        fields: vec![
            field("x", Type::I32, None),
            field("y", Type::F32, None),
            field("new_a", Type::Bool, Some(ConstValue::Bool(false))),
            field("new_b", Type::Bool, Some(ConstValue::Bool(false))),
        ],
        is_copy: true,
        is_world: true,
        span: sp(0, 1),
    };
    assert!(matches!(
        validate_schema_transition(
            &old,
            &dup_dst,
            &[
                ("old_flag".into(), "new_a".into()),
                ("old_flag".into(), "new_b".into()),
            ]
        ),
        Err(ReplayError::SchemaIncompatible { .. })
    ));
    // Explicit rename colliding with kept exact-name field `x` -> REJECTED!
    let dup_exact = StructDef {
        id: StructId(0),
        name: "W".into(),
        fields: vec![
            field("x", Type::I32, None),
            field("x_copy", Type::I32, None),
            field("y", Type::F32, None),
        ],
        is_copy: true,
        is_world: true,
        span: sp(0, 1),
    };
    assert!(matches!(
        validate_schema_transition(&old, &dup_exact, &[("x".into(), "x_copy".into())]),
        Err(ReplayError::SchemaIncompatible { .. })
    ));

    // Type change -> REJECTED!
    let retyped = StructDef {
        id: StructId(0),
        name: "W".into(),
        fields: vec![
            field("x", Type::F64, None),
            field("y", Type::F32, None),
            field("old_flag", Type::Bool, None),
        ],
        is_copy: true,
        is_world: true,
        span: sp(0, 1),
    };
    assert!(matches!(
        validate_schema_transition(&old, &retyped, &[]),
        Err(ReplayError::SchemaIncompatible { .. })
    ));
}

#[test]
fn replay_capability_provider_drives_all_methods_with_mut_step() {
    // Reuses build_landing_module() whose step_param takes (mut Flight, Controls)
    // and tests every Replay capability method directly through CapabilityProvider!
    let (mut m, fid, cid, thrust_param) = build_landing_module();
    let _ = thrust_param;

    // Add a `@step` function taking `(&mut Flight, Controls, i32)` (mut first param, matching 04_landing_flight.slime!).
    let mut adv = Function::new("advance_mut", Type::Unit, sp(0, 1));
    adv.is_step = true;
    adv.is_no_alloc = true;
    let rp = adv.add_param("ship", Type::Ref { mutable: true, inner: Box::new(Type::Struct(fid)) }, true, sp(0, 1));
    let inp = adv.add_param("inp", Type::Struct(cid), false, sp(0, 1));
    let mult = adv.add_param("mult", Type::I32, false, sp(0, 1));
    let h = adv.add_local("h", Type::I32, false, sp(0, 1));
    let landed = adv.add_local("l", Type::Bool, false, sp(0, 1));
    let brk = adv.add_local("brk", Type::I32, false, sp(0, 1));
    let v = adv.add_local("v", Type::I32, false, sp(0, 1));
    let vp1 = adv.add_local("vp1", Type::I32, false, sp(0, 1));
    let th = adv.add_local("th", Type::I32, false, sp(0, 1));
    let nv = adv.add_local("nv", Type::I32, false, sp(0, 1));
    let low = adv.add_local("low", Type::Bool, false, sp(0, 1));
    let nh = adv.add_local("nh", Type::I32, false, sp(0, 1));
    let hneg = adv.add_local("hn", Type::Bool, false, sp(0, 1));

    let b0 = adv.add_block();
    let b_ret = adv.add_block();
    let b_go = adv.add_block();
    let b_on = adv.add_block();
    let b_off = adv.add_block();
    let b_calc = adv.add_block();
    let b_floor = adv.add_block();
    let b_h = adv.add_block();
    let b_z = adv.add_block();
    let b_st = adv.add_block();

    adv.block_mut(b0).push(Statement::Assign { place: Place::local(h), rvalue: Rvalue::Use(Operand::Copy(Place::local(rp).deref().field(0))), span: sp(0, 1) });
    adv.block_mut(b0).push(Statement::Assign { place: Place::local(landed), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(h), rhs: Operand::Const(ConstValue::I32(0)) }, span: sp(0, 1) });
    adv.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(landed), then_block: b_ret, else_block: b_go, span: sp(0, 1) });
    adv.block_mut(b_ret).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(0, 1) });
    adv.block_mut(b_go).set_term(Terminator::Branch { cond: Operand::Copy(Place::local(inp).field(0)), then_block: b_on, else_block: b_off, span: sp(0, 1) });
    adv.block_mut(b_on).push(Statement::Assign { place: Place::local(brk), rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(1))), span: sp(0, 1) });
    adv.block_mut(b_on).set_term(Terminator::Goto(b_calc));
    adv.block_mut(b_off).push(Statement::Assign { place: Place::local(brk), rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))), span: sp(0, 1) });
    adv.block_mut(b_off).set_term(Terminator::Goto(b_calc));
    adv.block_mut(b_calc).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::Use(Operand::Copy(Place::local(rp).deref().field(1))), span: sp(0, 1) });
    adv.block_mut(b_calc).push(Statement::Assign { place: Place::local(vp1), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(v), rhs: Operand::Const(ConstValue::I32(1)) }, span: sp(0, 1) });
    adv.block_mut(b_calc).push(Statement::Assign { place: Place::local(th), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(brk), rhs: Operand::copy_local(mult) }, span: sp(0, 1) });
    adv.block_mut(b_calc).push(Statement::Assign { place: Place::local(nv), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedSub, lhs: Operand::copy_local(vp1), rhs: Operand::copy_local(th) }, span: sp(0, 1) });
    adv.block_mut(b_calc).push(Statement::Assign { place: Place::local(low), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(nv), rhs: Operand::Const(ConstValue::I32(4)) }, span: sp(0, 1) });
    adv.block_mut(b_calc).set_term(Terminator::Branch { cond: Operand::copy_local(low), then_block: b_floor, else_block: b_h, span: sp(0, 1) });
    adv.block_mut(b_floor).push(Statement::Assign { place: Place::local(nv), rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(4))), span: sp(0, 1) });
    adv.block_mut(b_floor).set_term(Terminator::Goto(b_h));
    adv.block_mut(b_h).push(Statement::Assign { place: Place::local(rp).deref().field(1), rvalue: Rvalue::Use(Operand::copy_local(nv)), span: sp(0, 1) });
    adv.block_mut(b_h).push(Statement::Assign { place: Place::local(nh), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedSub, lhs: Operand::copy_local(h), rhs: Operand::copy_local(nv) }, span: sp(0, 1) });
    adv.block_mut(b_h).push(Statement::Assign { place: Place::local(hneg), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(nh), rhs: Operand::Const(ConstValue::I32(0)) }, span: sp(0, 1) });
    adv.block_mut(b_h).set_term(Terminator::Branch { cond: Operand::copy_local(hneg), then_block: b_z, else_block: b_st, span: sp(0, 1) });
    adv.block_mut(b_z).push(Statement::Assign { place: Place::local(rp).deref().field(0), rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))), span: sp(0, 1) });
    adv.block_mut(b_z).set_term(Terminator::Goto(b_ret));
    adv.block_mut(b_st).push(Statement::Assign { place: Place::local(rp).deref().field(0), rvalue: Rvalue::Use(Operand::copy_local(nh)), span: sp(0, 1) });
    adv.block_mut(b_st).set_term(Terminator::Goto(b_ret));
    let adv_id = m.add_function(adv);

    // Generator closure `|tick, start| Controls { braking: tick >= start }`
    let mut gen_cb = Function::new("gen_brake", Type::Struct(cid), sp(0, 1));
    let gt = gen_cb.add_param("tick", Type::U32, false, sp(0, 1));
    let gs = gen_cb.add_param("start", Type::U32, false, sp(0, 1));
    let gc = gen_cb.add_local("c", Type::Bool, false, sp(0, 1));
    let go = gen_cb.add_local("o", Type::Struct(cid), false, sp(0, 1));
    let gb = gen_cb.add_block();
    gen_cb.block_mut(gb).push(Statement::Assign { place: Place::local(gc), rvalue: Rvalue::BinaryOp { op: BinOp::Ge, lhs: Operand::copy_local(gt), rhs: Operand::copy_local(gs) }, span: sp(0, 1) });
    gen_cb.block_mut(gb).push(Statement::Assign { place: Place::local(go), rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(cid), operands: vec![Operand::copy_local(gc)] }, span: sp(0, 1) });
    gen_cb.block_mut(gb).set_term(Terminator::Return { value: Operand::copy_local(go), span: sp(0, 1) });
    let gen_id = m.add_function(gen_cb);

    // Predicate `|ship| ship.height == 0`
    let mut pred_cb = Function::new("is_landed", Type::Bool, sp(0, 1));
    let ps = pred_cb.add_param("ship", Type::Struct(fid), false, sp(0, 1));
    let pc = pred_cb.add_local("c", Type::Bool, false, sp(0, 1));
    let pb = pred_cb.add_block();
    pred_cb.block_mut(pb).push(Statement::Assign { place: Place::local(pc), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::Copy(Place::local(ps).field(0)), rhs: Operand::Const(ConstValue::I32(0)) }, span: sp(0, 1) });
    pred_cb.block_mut(pb).set_term(Terminator::Return { value: Operand::copy_local(pc), span: sp(0, 1) });
    let pred_id = m.add_function(pred_cb);

    // Observer `|ship| ship.speed`
    let mut obs_cb = Function::new("obs_speed", Type::I32, sp(0, 1));
    let os = obs_cb.add_param("ship", Type::Struct(fid), false, sp(0, 1));
    let ob = obs_cb.add_block();
    obs_cb.block_mut(ob).set_term(Terminator::Return { value: Operand::Copy(Place::local(os).field(1)), span: sp(0, 1) });
    let obs_id = m.add_function(obs_cb);

    verify_all(&mut m).unwrap();

    let mut replay = ReplayCapabilityProvider::new(&m).with_default_step(adv_id);
    let launch = Value::Struct { id: fid, fields: vec![Value::I32(240), Value::I32(4)] };

    // tape_generate(40, gen_brake, 12u32)
    let tape12 = replay.call("Replay", "tape_generate", &[Value::U32(40), Value::Func(gen_id), Value::U32(12)]).unwrap();
    // simulate(launch, tape12, 40, mult=1, advance_mut)
    let base = replay.call("Replay", "simulate", &[launch.clone(), tape12.clone(), Value::U32(40), Value::I32(1), Value::Func(adv_id)]).unwrap();
    let Value::Tuple(first1) = replay.call("Replay", "run_first", &[base.clone(), Value::Func(pred_id)]).unwrap() else { panic!("tuple") };
    assert_eq!((first1[0].clone(), first1[1].clone(), flight_fields(&first1[2]).1), (Value::Bool(true), Value::U32(20), 16));

    // branch(base, after=12), set_params(3), run(28) -> diverges at tick 13 (16 vs 14), lands at tick 33!
    let br = replay.call("Replay", "run_branch", &[base.clone(), Value::U32(12)]).unwrap();
    replay.call("Replay", "branch_set_params", &[br.clone(), Value::I32(3)]).unwrap();
    let alt = replay.call("Replay", "branch_run", &[br, Value::U32(28)]).unwrap();
    assert_eq!(replay.call("Replay", "run_at", &[base.clone(), Value::U32(12)]).unwrap(), replay.call("Replay", "run_at", &[alt.clone(), Value::U32(12)]).unwrap());

    let Value::Tuple(diff) = replay.call("Replay", "run_diff", &[base.clone(), alt.clone(), Value::Func(obs_id)]).unwrap() else { panic!("tuple") };
    assert_eq!(diff, vec![Value::Bool(true), Value::U32(13), Value::I32(16), Value::I32(14)]);

    let Value::Tuple(first_alt) = replay.call("Replay", "run_first", &[alt.clone(), Value::Func(pred_id)]).unwrap() else { panic!("tuple") };
    assert_eq!((first_alt[0].clone(), first_alt[1].clone()), (Value::Bool(true), Value::U32(33)));
    assert_eq!(flight_fields(&replay.call("Replay", "run_final_state", &[alt]).unwrap()).1, 4);

    // run_replay with mult=3 matches alt!
    let rep = replay.call("Replay", "run_replay", &[base, Value::I32(3)]).unwrap();
    let Value::Tuple(first_rep) = replay.call("Replay", "run_first", &[rep, Value::Func(pred_id)]).unwrap() else { panic!("tuple") };
    assert_eq!((first_rep[0].clone(), first_rep[1].clone()), (Value::Bool(true), Value::U32(33)));

    // tape_shift(-1) shifts braking from tick 12 -> 11 (lands at 20, speed 15 with mult=1)!
    let tape11 = replay.call("Replay", "tape_shift", &[tape12, Value::I32(-1)]).unwrap();
    let r11 = replay.call("Replay", "simulate", &[launch, tape11, Value::U32(40), Value::I32(1), Value::Func(adv_id)]).unwrap();
    let Value::Tuple(first11) = replay.call("Replay", "run_first", &[r11, Value::Func(pred_id)]).unwrap() else { panic!("tuple") };
    assert_eq!((first11[0].clone(), first11[1].clone(), flight_fields(&first11[2]).1), (Value::Bool(true), Value::U32(20), 15));
}
