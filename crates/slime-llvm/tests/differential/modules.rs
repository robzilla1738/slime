use super::*;

pub(super) fn build_arith_module() -> Module {
    let mut m = Module::new("arith_diff");

    // Checked add
    let mut f = Function::new("checked_add_i32", Type::I32, sp(0, 1));
    f.is_pub = true;
    let a = f.add_param("a", Type::I32, false, sp(0, 1));
    let b = f.add_param("b", Type::I32, false, sp(0, 1));
    let r = f.add_local("r", Type::I32, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(0, 1),
    });
    let add_id = m.add_function(f);

    // Checked div
    let mut d = Function::new("checked_div_i32", Type::I32, sp(0, 1));
    d.is_pub = true;
    let a = d.add_param("a", Type::I32, false, sp(0, 1));
    let b = d.add_param("b", Type::I32, false, sp(0, 1));
    let r = d.add_local("r", Type::I32, false, sp(0, 1));
    let b0 = d.add_block();
    d.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedDiv,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp(0, 1),
    });
    d.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(0, 1),
    });
    let div_id = m.add_function(d);

    // Saturating mul + wrap sub combined
    let mut s = Function::new("sat_wrap_mix", Type::I32, sp(0, 1));
    s.is_pub = true;
    let a = s.add_param("a", Type::I32, false, sp(0, 1));
    let b = s.add_param("b", Type::I32, false, sp(0, 1));
    let t1 = s.add_local("t1", Type::I32, false, sp(0, 1));
    let t2 = s.add_local("t2", Type::I32, false, sp(0, 1));
    let b0 = s.add_block();
    s.block_mut(b0).push(Statement::Assign {
        place: Place::local(t1),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::SatMul,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp(0, 1),
    });
    s.block_mut(b0).push(Statement::Assign {
        place: Place::local(t2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapSub,
            lhs: Operand::copy_local(t1),
            rhs: Operand::Const(ConstValue::I32(10)),
        },
        span: sp(0, 1),
    });
    s.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(t2),
        span: sp(0, 1),
    });
    let sat_id = m.add_function(s);

    // Dead function that must be tree-shaken away.
    let mut dead = Function::new("unused_bloat_fn", Type::I32, sp(0, 1));
    let db = dead.add_block();
    dead.block_mut(db).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(99999)),
        span: sp(0, 1),
    });
    m.add_function(dead);

    m.entry_points = vec![add_id, div_id, sat_id];
    m
}

pub(super) fn build_fib_module() -> Module {
    let mut m = Module::new("fib_mod");
    let mut f = Function::new("fib", Type::I32, sp(0, 1));
    f.is_pub = true;
    f.is_no_alloc = true;
    let n = f.add_param("n", Type::I32, false, sp(0, 1));
    let cond = f.add_local("c", Type::Bool, false, sp(0, 1));
    let n1 = f.add_local("n1", Type::I32, false, sp(0, 1));
    let n2 = f.add_local("n2", Type::I32, false, sp(0, 1));
    let r1 = f.add_local("r1", Type::I32, false, sp(0, 1));
    let r2 = f.add_local("r2", Type::I32, false, sp(0, 1));
    let sum = f.add_local("sum", Type::I32, false, sp(0, 1));

    let b0 = f.add_block();
    let b_base = f.add_block();
    let b_rec = f.add_block();
    let b_c2 = f.add_block();
    let b_sum = f.add_block();

    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Le,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_base,
        else_block: b_c2,
        span: sp(0, 1),
    });
    f.block_mut(b_base).set_term(Terminator::Return {
        value: Operand::copy_local(n),
        span: sp(0, 1),
    });
    f.block_mut(b_c2).push(Statement::Assign {
        place: Place::local(n1),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedSub,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_c2).set_term(Terminator::Call {
        callee: Operand::FuncRef(FuncId(0)),
        args: vec![Operand::copy_local(n1)],
        dst: Some(Place::local(r1)),
        next: b_rec,
        span: sp(0, 1),
    });
    f.block_mut(b_rec).push(Statement::Assign {
        place: Place::local(n2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedSub,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(2)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_rec).set_term(Terminator::Call {
        callee: Operand::FuncRef(FuncId(0)),
        args: vec![Operand::copy_local(n2)],
        dst: Some(Place::local(r2)),
        next: b_sum,
        span: sp(0, 1),
    });
    f.block_mut(b_sum).push(Statement::Assign {
        place: Place::local(sum),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(r1),
            rhs: Operand::copy_local(r2),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_sum).set_term(Terminator::Return {
        value: Operand::copy_local(sum),
        span: sp(0, 1),
    });
    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    m
}

pub(super) fn build_struct_enum_loop_module() -> Module {
    let mut m = Module::new("struct_enum_loop");
    let mode_id = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "Mode".into(),
        variants: vec![
            VariantDef { name: "Add".into(), payload: vec![Type::I32], span: sp(0, 1) },
            VariantDef { name: "Mul".into(), payload: vec![Type::I32], span: sp(0, 1) },
        ],
        is_copy: true,
        span: sp(0, 1),
    });
    let acc_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Acc".into(),
        fields: vec![
            FieldDef { name: "val".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
            FieldDef { name: "steps".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });

    // Helper apply(acc, mode) -> acc
    let mut apply = Function::new("apply_mode", Type::Struct(acc_id), sp(0, 1));
    let pa = apply.add_param("acc", Type::Struct(acc_id), true, sp(0, 1));
    let pm = apply.add_param("mode", Type::Enum(mode_id), false, sp(0, 1));
    let tag = apply.add_local("tag", Type::U32, false, sp(0, 1));
    let tmp = apply.add_local("tmp", Type::I32, false, sp(0, 1));
    let b0 = apply.add_block();
    let b_add = apply.add_block();
    let b_mul = apply.add_block();
    let b_done = apply.add_block();

    apply.block_mut(b0).push(Statement::Assign {
        place: Place::local(tag),
        rvalue: Rvalue::EnumTag(Place::local(pm)),
        span: sp(0, 1),
    });
    apply.block_mut(b0).set_term(Terminator::SwitchInt {
        discr: Operand::copy_local(tag),
        targets: vec![(0, b_add), (1, b_mul)],
        otherwise: b_done,
        span: sp(0, 1),
    });
    apply.block_mut(b_add).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(pa).field(0)),
            rhs: Operand::Copy(Place::local(pm).downcast(0).field(0)),
        },
        span: sp(0, 1),
    });
    apply.block_mut(b_add).push(Statement::Assign {
        place: Place::local(pa).field(0),
        rvalue: Rvalue::Use(Operand::copy_local(tmp)),
        span: sp(0, 1),
    });
    apply.block_mut(b_add).set_term(Terminator::Goto(b_done));
    apply.block_mut(b_mul).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::Copy(Place::local(pa).field(0)),
            rhs: Operand::Copy(Place::local(pm).downcast(1).field(0)),
        },
        span: sp(0, 1),
    });
    apply.block_mut(b_mul).push(Statement::Assign {
        place: Place::local(pa).field(0),
        rvalue: Rvalue::Use(Operand::copy_local(tmp)),
        span: sp(0, 1),
    });
    apply.block_mut(b_mul).set_term(Terminator::Goto(b_done));
    apply.block_mut(b_done).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(pa).field(1)),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(0, 1),
    });
    apply.block_mut(b_done).push(Statement::Assign {
        place: Place::local(pa).field(1),
        rvalue: Rvalue::Use(Operand::copy_local(tmp)),
        span: sp(0, 1),
    });
    apply.block_mut(b_done).set_term(Terminator::Return {
        value: Operand::copy_local(pa),
        span: sp(0, 1),
    });
    let apply_id = m.add_function(apply);

    // run_seq(n) -> i32: loop i from 0..n applying Add(i+1) on even, Mul(2) on odd; return val + steps*1000
    let mut f = Function::new("run_seq", Type::I32, sp(0, 1));
    f.is_pub = true;
    f.is_no_alloc = true;
    let n = f.add_param("n", Type::I32, false, sp(0, 1));
    let acc = f.add_local("acc", Type::Struct(acc_id), true, sp(0, 1));
    let i = f.add_local("i", Type::I32, true, sp(0, 1));
    let cond = f.add_local("c", Type::Bool, false, sp(0, 1));
    let rem = f.add_local("rem", Type::I32, false, sp(0, 1));
    let is_even = f.add_local("ev", Type::Bool, false, sp(0, 1));
    let ip1 = f.add_local("ip1", Type::I32, false, sp(0, 1));
    let mode = f.add_local("mode", Type::Enum(mode_id), false, sp(0, 1));
    let next_i = f.add_local("ni", Type::I32, false, sp(0, 1));
    let scaled = f.add_local("sc", Type::I32, false, sp(0, 1));
    let out = f.add_local("out", Type::I32, false, sp(0, 1));

    let b0 = f.add_block();
    let b_hdr = f.add_block();
    let b_body = f.add_block();
    let b_even = f.add_block();
    let b_odd = f.add_block();
    let b_call = f.add_block();
    let b_inc = f.add_block();
    let b_exit = f.add_block();

    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(acc_id),
            operands: vec![Operand::Const(ConstValue::I32(1)), Operand::Const(ConstValue::I32(0))],
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_hdr).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(n) },
        span: sp(0, 1),
    });
    f.block_mut(b_hdr).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_body,
        else_block: b_exit,
        span: sp(0, 1),
    });

    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(rem),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedRem,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::I32(2)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(is_even),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs: Operand::copy_local(rem),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_body).set_term(Terminator::Branch {
        cond: Operand::copy_local(is_even),
        then_block: b_even,
        else_block: b_odd,
        span: sp(0, 1),
    });

    f.block_mut(b_even).push(Statement::Assign {
        place: Place::local(ip1),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_even).push(Statement::Assign {
        place: Place::local(mode),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Enum { enum_id: mode_id, variant: 0 },
            operands: vec![Operand::copy_local(ip1)],
        },
        span: sp(0, 1),
    });
    f.block_mut(b_even).set_term(Terminator::Goto(b_call));

    f.block_mut(b_odd).push(Statement::Assign {
        place: Place::local(mode),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Enum { enum_id: mode_id, variant: 1 },
            operands: vec![Operand::Const(ConstValue::I32(2))],
        },
        span: sp(0, 1),
    });
    f.block_mut(b_odd).set_term(Terminator::Goto(b_call));

    f.block_mut(b_call).set_term(Terminator::Call {
        callee: Operand::FuncRef(apply_id),
        args: vec![Operand::copy_local(acc), Operand::copy_local(mode)],
        dst: Some(Place::local(acc)),
        next: b_inc,
        span: sp(0, 1),
    });

    f.block_mut(b_inc).push(Statement::Assign {
        place: Place::local(next_i),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_inc).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::copy_local(next_i)),
        span: sp(0, 1),
    });
    f.block_mut(b_inc).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(scaled),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::Copy(Place::local(acc).field(1)),
            rhs: Operand::Const(ConstValue::I32(1000)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(acc).field(0)),
            rhs: Operand::copy_local(scaled),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_exit).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(0, 1),
    });
    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    m
}

/// Particle physics SoA table simulation: insert, integrate vel/pos via `retain_mut`
/// (dropping expired particles stably), collide via `pair_mut` disjoint check,
/// verify stale handle & `contains`, return packed checksum (f32 bits XORed with len & gen).
pub(super) fn build_particle_soa_module() -> Module {
    let mut m = Module::new("particle_soa");
    let pid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Particle".into(),
        fields: vec![
            FieldDef { name: "pos".into(), ty: Type::Vec2, span: sp(0, 1), default_value: None },
            FieldDef { name: "vel".into(), ty: Type::Vec2, span: sp(0, 1), default_value: None },
            FieldDef { name: "life".into(), ty: Type::F32, span: sp(0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let etid = m.add_table_type("Particle", Type::Struct(pid));
    let tid = m.add_table("particles", etid);

    // retain callback: pos += vel * dt; life -= dt; return life > 0.0
    let mut cb = Function::new("integrate_particle", Type::Bool, sp(0, 1));
    cb.is_no_alloc = true;
    let rp = cb.add_param("p", Type::Ref { mutable: true, inner: Box::new(Type::Struct(pid)) }, true, sp(0, 1));
    let dt = cb.add_param("dt", Type::F32, false, sp(0, 1));
    let vel = cb.add_local("vel", Type::Vec2, false, sp(0, 1));
    let dp = cb.add_local("dp", Type::Vec2, false, sp(0, 1));
    let pos = cb.add_local("pos", Type::Vec2, false, sp(0, 1));
    let npos = cb.add_local("npos", Type::Vec2, false, sp(0, 1));
    let life = cb.add_local("life", Type::F32, false, sp(0, 1));
    let nlife = cb.add_local("nlife", Type::F32, false, sp(0, 1));
    let alive = cb.add_local("alive", Type::Bool, false, sp(0, 1));
    let b0 = cb.add_block();
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(vel),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(rp).deref().field(1))),
        span: sp(0, 1),
    });
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(dp),
        rvalue: Rvalue::BinaryOp { op: BinOp::VecScale, lhs: Operand::copy_local(vel), rhs: Operand::copy_local(dt) },
        span: sp(0, 1),
    });
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(pos),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(rp).deref().field(0))),
        span: sp(0, 1),
    });
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(npos),
        rvalue: Rvalue::BinaryOp { op: BinOp::VecAdd, lhs: Operand::copy_local(pos), rhs: Operand::copy_local(dp) },
        span: sp(0, 1),
    });
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(rp).deref().field(0),
        rvalue: Rvalue::Use(Operand::copy_local(npos)),
        span: sp(0, 1),
    });
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(life),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(rp).deref().field(2))),
        span: sp(0, 1),
    });
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(nlife),
        rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(life), rhs: Operand::copy_local(dt) },
        span: sp(0, 1),
    });
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(rp).deref().field(2),
        rvalue: Rvalue::Use(Operand::copy_local(nlife)),
        span: sp(0, 1),
    });
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(alive),
        rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(nlife), rhs: Operand::Const(ConstValue::F32(0.0)) },
        span: sp(0, 1),
    });
    cb.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(alive), span: sp(0, 1) });
    let cb_id = m.add_function(cb);

    // pair_mut callback: exchange velocities (simple elastic swap!).
    let mut pair_cb = Function::new("swap_vel", Type::Unit, sp(0, 1));
    pair_cb.is_no_alloc = true;
    let ra = pair_cb.add_param("a", Type::Ref { mutable: true, inner: Box::new(Type::Struct(pid)) }, true, sp(0, 1));
    let rb = pair_cb.add_param("b", Type::Ref { mutable: true, inner: Box::new(Type::Struct(pid)) }, true, sp(0, 1));
    let va = pair_cb.add_local("va", Type::Vec2, false, sp(0, 1));
    let vb = pair_cb.add_local("vb", Type::Vec2, false, sp(0, 1));
    let b0 = pair_cb.add_block();
    pair_cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(va),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(ra).deref().field(1))),
        span: sp(0, 1),
    });
    pair_cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(vb),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(rb).deref().field(1))),
        span: sp(0, 1),
    });
    pair_cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(ra).deref().field(1),
        rvalue: Rvalue::Use(Operand::copy_local(vb)),
        span: sp(0, 1),
    });
    pair_cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(rb).deref().field(1),
        rvalue: Rvalue::Use(Operand::copy_local(va)),
        span: sp(0, 1),
    });
    pair_cb.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(0, 1) });
    let pair_id = m.add_function(pair_cb);

    // sim(ticks) -> i32 (checksum combining len, stale check, final pos[0].x*100, pos[0].y*100)
    let mut sim = Function::new("sim_particles", Type::I32, sp(0, 1));
    sim.is_pub = true;
    let ticks = sim.add_param("ticks", Type::I32, false, sp(0, 1));
    let tbl = sim.add_local("tbl", Type::Table(etid), true, sp(0, 1));
    let p_tmp = sim.add_local("pt", Type::Struct(pid), false, sp(0, 1));
    let h0 = sim.add_local("h0", Type::Handle(tid), false, sp(0, 1));
    let h1 = sim.add_local("h1", Type::Handle(tid), false, sp(0, 1));
    let h2 = sim.add_local("h2", Type::Handle(tid), false, sp(0, 1));
    let t = sim.add_local("t", Type::I32, true, sp(0, 1));
    let cond = sim.add_local("cond", Type::Bool, false, sp(0, 1));
    let nt = sim.add_local("nt", Type::I32, false, sp(0, 1));
    let len = sim.add_local("len", Type::U32, false, sp(0, 1));
    let len_i = sim.add_local("leni", Type::I32, false, sp(0, 1));
    let alive0 = sim.add_local("a0", Type::Bool, false, sp(0, 1));
    let a0u = sim.add_local("a0u", Type::U32, false, sp(0, 1));
    let a0i = sim.add_local("a0i", Type::I32, false, sp(0, 1));
    let r0 = sim.add_local("r0", Type::Struct(pid), false, sp(0, 1));
    let px = sim.add_local("px", Type::F32, false, sp(0, 1));
    let py = sim.add_local("py", Type::F32, false, sp(0, 1));
    let pxs = sim.add_local("pxs", Type::F32, false, sp(0, 1));
    let pys = sim.add_local("pys", Type::F32, false, sp(0, 1));
    let pxi = sim.add_local("pxi", Type::I32, false, sp(0, 1));
    let pyi = sim.add_local("pyi", Type::I32, false, sp(0, 1));
    let acc1 = sim.add_local("acc1", Type::I32, false, sp(0, 1));
    let acc2 = sim.add_local("acc2", Type::I32, false, sp(0, 1));
    let acc3 = sim.add_local("acc3", Type::I32, false, sp(0, 1));
    let acc4 = sim.add_local("acc4", Type::I32, false, sp(0, 1));

    let b0 = sim.add_block();
    let b_hdr = sim.add_block();
    let b_body = sim.add_block();
    let b_exit = sim.add_block();

    sim.block_mut(b0).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(8)) },
        span: sp(0, 1),
    });
    // Insert 3 particles:
    // p0 expires at 0.5 (after 2 ticks at dt=0.25)
    // p1 & p2 survive long and swap velocities via pair_mut
    for (hl, pos, vel, life) in [
        (h0, [0.0, 0.0], [1.0, 2.0], 0.4),
        (h1, [10.0, 20.0], [4.0, -2.0], 10.0),
        (h2, [-4.0, 8.0], [8.0, 6.0], 10.0),
    ] {
        sim.block_mut(b0).push(Statement::Assign {
            place: Place::local(p_tmp),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(pid),
                operands: vec![
                    Operand::Const(ConstValue::Vec2(pos)),
                    Operand::Const(ConstValue::Vec2(vel)),
                    Operand::Const(ConstValue::F32(life)),
                ],
            },
            span: sp(0, 1),
        });
        sim.block_mut(b0).push(Statement::Assign {
            place: Place::local(hl),
            rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::copy_local(p_tmp) },
            span: sp(0, 1),
        });
    }
    sim.block_mut(b0).push(Statement::TablePairMut {
        table: Place::local(tbl),
        handle_a: Operand::copy_local(h1),
        handle_b: Operand::copy_local(h2),
        callback: pair_id,
        extra_args: vec![],
        span: sp(0, 1),
    });
    sim.block_mut(b0).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
        span: sp(0, 1),
    });
    sim.block_mut(b0).set_term(Terminator::Goto(b_hdr));

    sim.block_mut(b_hdr).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(t), rhs: Operand::copy_local(ticks) },
        span: sp(0, 1),
    });
    sim.block_mut(b_hdr).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_body,
        else_block: b_exit,
        span: sp(0, 1),
    });
    sim.block_mut(b_body).push(Statement::TableRetainMut {
        table: Place::local(tbl),
        callback: cb_id,
        extra_args: vec![Operand::Const(ConstValue::F32(0.25))],
        span: sp(0, 1),
    });
    sim.block_mut(b_body).push(Statement::Assign {
        place: Place::local(nt),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(t), rhs: Operand::Const(ConstValue::I32(1)) },
        span: sp(0, 1),
    });
    sim.block_mut(b_body).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::Use(Operand::copy_local(nt)),
        span: sp(0, 1),
    });
    sim.block_mut(b_body).set_term(Terminator::Goto(b_hdr));

    sim.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(len),
        rvalue: Rvalue::TableLen { table: Place::local(tbl) },
        span: sp(0, 1),
    });
    sim.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(alive0),
        rvalue: Rvalue::TableContains { table: Place::local(tbl), handle: Operand::copy_local(h0) },
        span: sp(0, 1),
    });
    sim.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(r0),
        rvalue: Rvalue::TableGetAt { table: Place::local(tbl), dense_index: Operand::Const(ConstValue::U32(0)) },
        span: sp(0, 1),
    });
    sim.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(px),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(r0).field(0).field(0))),
        span: sp(0, 1),
    });
    sim.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(py),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(r0).field(0).field(1))),
        span: sp(0, 1),
    });
    sim.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(pxs),
        rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(px), rhs: Operand::Const(ConstValue::F32(10.0)) },
        span: sp(0, 1),
    });
    sim.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(pys),
        rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(py), rhs: Operand::Const(ConstValue::F32(10.0)) },
        span: sp(0, 1),
    });
    sim.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(pxi),
        rvalue: Rvalue::Cast { kind: CastKind::F32ToI32Checked, operand: Operand::copy_local(pxs) },
        span: sp(0, 1),
    });
    sim.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(pyi),
        rvalue: Rvalue::Cast { kind: CastKind::F32ToI32Checked, operand: Operand::copy_local(pys) },
        span: sp(0, 1),
    });
    sim.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(len_i),
        rvalue: Rvalue::Cast { kind: CastKind::U32ToI32Checked, operand: Operand::copy_local(len) },
        span: sp(0, 1),
    });
    sim.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(a0u),
        rvalue: Rvalue::Cast { kind: CastKind::BoolToU32, operand: Operand::copy_local(alive0) },
        span: sp(0, 1),
    });
    sim.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(a0i),
        rvalue: Rvalue::Cast { kind: CastKind::U32ToI32Checked, operand: Operand::copy_local(a0u) },
        span: sp(0, 1),
    });
    sim.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(acc1),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(len_i), rhs: Operand::Const(ConstValue::I32(100000)) },
        span: sp(0, 1),
    });
    sim.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(acc2),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(a0i), rhs: Operand::Const(ConstValue::I32(10000)) },
        span: sp(0, 1),
    });
    sim.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(acc3),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(acc1), rhs: Operand::copy_local(acc2) },
        span: sp(0, 1),
    });
    sim.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(acc4),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(pxi), rhs: Operand::copy_local(pyi) },
        span: sp(0, 1),
    });
    sim.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(acc3),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(acc3), rhs: Operand::copy_local(acc4) },
        span: sp(0, 1),
    });
    sim.block_mut(b_exit).set_term(Terminator::Return { value: Operand::copy_local(acc3), span: sp(0, 1) });
    let sim_id = m.add_function(sim);
    m.entry_points = vec![sim_id];
    m
}

pub(super) fn build_stale_trap_module() -> Module {
    let mut m = Module::new("stale_trap");
    let etid = m.add_table_type("i32", Type::I32);
    let tid = m.add_table("items", etid);
    let mut f = Function::new("hit_stale", Type::I32, sp(0, 1));
    f.is_pub = true;
    let tbl = f.add_local("t", Type::Table(etid), true, sp(0, 1));
    let h = f.add_local("h", Type::Handle(tid), false, sp(0, 1));
    let r = f.add_local("r", Type::I32, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(4)) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(h),
        rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::I32(7)) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::TableRemove {
        table: Place::local(tbl),
        handle: Operand::copy_local(h),
        dst: None,
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::TableGet { table: Place::local(tbl), handle: Operand::copy_local(h) },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp(0, 1) });
    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    m
}

pub(super) fn build_pair_alias_trap_module() -> Module {
    let mut m = Module::new("alias_trap");
    let etid = m.add_table_type("i32", Type::I32);
    let tid = m.add_table("items", etid);
    let mut cb = Function::new("noop_pair", Type::Unit, sp(0, 1));
    let _a = cb.add_param("a", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, true, sp(0, 1));
    let _b = cb.add_param("b", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, true, sp(0, 1));
    let cb0 = cb.add_block();
    cb.block_mut(cb0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(0, 1) });
    let cb_id = m.add_function(cb);

    let mut f = Function::new("hit_alias", Type::I32, sp(0, 1));
    f.is_pub = true;
    let tbl = f.add_local("t", Type::Table(etid), true, sp(0, 1));
    let h = f.add_local("h", Type::Handle(tid), false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(4)) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(h),
        rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::I32(1)) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::TablePairMut {
        table: Place::local(tbl),
        handle_a: Operand::copy_local(h),
        handle_b: Operand::copy_local(h),
        callback: cb_id,
        extra_args: vec![],
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp(0, 1) });
    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    m
}

pub(super) fn build_vec_mat_kernel_module() -> Module {
    let mut m = Module::new("vec_mat_kernel");
    let mut f = Function::new("vec_dot_step", Type::U32, sp(0, 1));
    f.is_pub = true;
    f.is_no_alloc = true;
    f.gpu_stage = Some(GpuStage::Compute);
    let x = f.add_param("x", Type::F32, false, sp(0, 1));
    let y = f.add_param("y", Type::F32, false, sp(0, 1));
    let z = f.add_param("z", Type::F32, false, sp(0, 1));
    let v = f.add_local("v", Type::Vec3, false, sp(0, 1));
    let unit = f.add_local("u", Type::Vec3, false, sp(0, 1));
    let cross = f.add_local("cr", Type::Vec3, false, sp(0, 1));
    let d = f.add_local("d", Type::F32, false, sp(0, 1));
    let c0 = f.add_local("c0", Type::F32, false, sp(0, 1));
    let r = f.add_local("r", Type::F32, false, sp(0, 1));
    let ri = f.add_local("ri", Type::I32, false, sp(0, 1));
    let ru = f.add_local("ru", Type::U32, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(v),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Vec3,
            operands: vec![Operand::copy_local(x), Operand::copy_local(y), Operand::copy_local(z)],
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(unit),
        rvalue: Rvalue::UnaryOp { op: UnOp::VecNormalize, operand: Operand::copy_local(v) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(cross),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::VecCross,
            lhs: Operand::copy_local(unit),
            rhs: Operand::Const(ConstValue::Vec3([0.0, 0.0, 1.0])),
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(d),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::VecDot,
            lhs: Operand::copy_local(v),
            rhs: Operand::copy_local(unit),
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(c0),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(cross).field(0))),
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(d), rhs: Operand::copy_local(c0) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(r), rhs: Operand::Const(ConstValue::F32(1000.0)) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(ri),
        rvalue: Rvalue::Cast { kind: CastKind::F32ToI32Checked, operand: Operand::copy_local(r) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(ru),
        rvalue: Rvalue::Cast { kind: CastKind::I32ToU32Wrap, operand: Operand::copy_local(ri) },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(ru), span: sp(0, 1) });
    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    m
}

