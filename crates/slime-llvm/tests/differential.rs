#![allow(clippy::unwrap_used, missing_docs)]
use std::fs;
use std::path::Path;
use std::process::Command;

use slime_llvm::*;
use slime_mir::*;
use slime_vm::*;

fn sp(s: u32, e: u32) -> Span {
    Span::new(0, s, e)
}

fn temp_out(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_diff_{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    dir.join(name)
}

/// Runs an exported wasm32 function via Node.js, returning `Ok(raw_i32_or_u32_string)`
/// or `Err(trap_code)` if a WebAssembly RuntimeError trap fired.
fn run_wasm_export(wasm_path: &Path, fn_name: &str, args: &[&str], read_trap_code: bool) -> Result<String, u32> {
    let script = format!(
        r#"
const fs = require("fs");
const bytes = fs.readFileSync({path:?});
(async () => {{
  const {{ instance }} = await WebAssembly.instantiate(bytes, {{}});
  const ex = instance.exports;
  try {{
    const r = ex[{fn_name:?}]({args});
    if (typeof r === "bigint") console.log("OK:" + r.toString());
    else if (r === undefined) console.log("OK:unit");
    else console.log("OK:" + r.toString());
  }} catch (e) {{
    if ({read_trap} && ex.__slime_trap_code) {{
      const mem = new DataView(ex.memory.buffer);
      const code = mem.getUint32(ex.__slime_trap_code.value, true);
      console.log("TRAP:" + code);
    }} else {{
      console.log("TRAP:0");
    }}
  }}
}})();
"#,
        path = wasm_path.to_str().unwrap(),
        fn_name = fn_name,
        args = args.join(", "),
        read_trap = if read_trap_code { "true" } else { "false" },
    );
    let out = Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .expect("node must be available");
    assert!(
        out.status.success(),
        "node execution failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if let Some(v) = s.strip_prefix("OK:") {
        Ok(v.to_string())
    } else if let Some(c) = s.strip_prefix("TRAP:") {
        Err(c.parse::<u32>().unwrap_or(0))
    } else {
        panic!("unexpected node output: {s}");
    }
}

fn run_native_harness(module: &Module, harness_c: &str, name: &str) -> Result<String, i32> {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        ..Default::default()
    };
    let emitted = emit_module(module, &opts).expect("native LLVM IR emission failed");
    let exe = temp_out(name);
    compile_native(&emitted.llvm_ir, &exe, &opts, Some(harness_c))
        .expect("native clang build failed");
    let out = Command::new(&exe).output().expect("native execution failed");
    let _ = fs::remove_file(&exe);
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(out.status.code().unwrap_or(-1))
    }
}

fn build_arith_module() -> Module {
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

fn build_fib_module() -> Module {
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

fn build_struct_enum_loop_module() -> Module {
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
fn build_particle_soa_module() -> Module {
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

fn build_stale_trap_module() -> Module {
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

fn build_pair_alias_trap_module() -> Module {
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

fn build_vec_mat_kernel_module() -> Module {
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

#[test]
fn differential_arithmetic_and_traps_vm_native_wasm() {
    let mut m = build_arith_module();
    verify_all(&mut m).unwrap();

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["checked_add_i32".into(), "checked_div_i32".into(), "sat_wrap_mix".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    assert!(!w_em.llvm_ir.contains("unused_bloat_fn"), "tree-shaker must drop dead fn");
    assert!(!w_em.uses_allocator && !w_em.uses_tables, "pure arith must not pull allocator/tables");
    let wasm_path = temp_out("arith_diff.wasm");
    let w_art = compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).unwrap();
    assert!(w_art.bytes < 2048, "arith wasm unexpectedly large: {} bytes", w_art.bytes);

    let mut vm = Vm::new(&m);

    // 1. Normal checked add & sat/wrap mix
    let vm_add = vm.call_by_name("checked_add_i32", vec![Value::I32(100), Value::I32(-37)]).unwrap();
    assert_eq!(vm_add, Value::I32(63));
    assert_eq!(run_wasm_export(&wasm_path, "checked_add_i32", &["100", "-37"], true), Ok("63".into()));
    let nat = run_native_harness(
        &m,
        r#"#include <stdio.h>
           extern int32_t checked_add_i32(int32_t, int32_t);
           int main(void) { printf("%d\n", checked_add_i32(100, -37)); return 0; }"#,
        "arith_ok",
    );
    assert_eq!(nat, Ok("63".into()));

    // 2. Overflow trap parity
    let vm_ovf = vm.call_by_name("checked_add_i32", vec![Value::I32(i32::MAX), Value::I32(1)]).unwrap_err();
    let VmError::Trap { code: vm_code, .. } = vm_ovf else { panic!("expected VM trap") };
    assert_eq!(vm_code, TrapCode::IntegerOverflow);
    assert_eq!(
        run_wasm_export(&wasm_path, "checked_add_i32", &["2147483647", "1"], true),
        Err(TrapCode::IntegerOverflow as u32)
    );
    let nat_ovf = run_native_harness(
        &m,
        r#"extern int32_t checked_add_i32(int32_t, int32_t);
           int main(void) { return checked_add_i32(2147483647, 1); }"#,
        "arith_ovf",
    );
    assert_eq!(nat_ovf, Err(100 + TrapCode::IntegerOverflow as i32));

    // 3. Div by zero & MIN / -1 parity
    assert_eq!(
        run_wasm_export(&wasm_path, "checked_div_i32", &["42", "0"], true),
        Err(TrapCode::DivideByZero as u32)
    );
    assert_eq!(
        run_wasm_export(&wasm_path, "checked_div_i32", &["-2147483648", "-1"], true),
        Err(TrapCode::IntegerOverflow as u32)
    );
    let nat_div0 = run_native_harness(
        &m,
        r#"extern int32_t checked_div_i32(int32_t, int32_t);
           int main(void) { return checked_div_i32(42, 0); }"#,
        "arith_div0",
    );
    assert_eq!(nat_div0, Err(100 + TrapCode::DivideByZero as i32));

    // 4. Saturating mul + wrap sub
    let vm_sat = vm.call_by_name("sat_wrap_mix", vec![Value::I32(1_000_000), Value::I32(10_000)]).unwrap();
    assert_eq!(vm_sat, Value::I32(i32::MAX - 10));
    assert_eq!(
        run_wasm_export(&wasm_path, "sat_wrap_mix", &["1000000", "10000"], true),
        Ok((i32::MAX - 10).to_string())
    );
    let _ = fs::remove_file(&wasm_path);
}

#[test]
fn differential_fibonacci_and_size_under_15kb() {
    let mut m = build_fib_module();
    verify_all(&mut m).unwrap();

    let mut vm = Vm::new(&m);
    let vm_res = vm.call_by_name("fib", vec![Value::I32(25)]).unwrap();
    assert_eq!(vm_res, Value::I32(75025));

    let nat = run_native_harness(
        &m,
        r#"#include <stdio.h>
           extern int32_t fib(int32_t);
           int main(void) { printf("%d\n", fib(25)); return 0; }"#,
        "fib_native",
    );
    assert_eq!(nat, Ok("75025".into()));

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::Unreachable,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["fib".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    let wasm_path = temp_out("fib.wasm");
    let w_art = compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).unwrap();
    assert!(w_art.bytes < 15 * 1024, "fib.wasm must be <15 KB, got {} B", w_art.bytes);
    assert_eq!(run_wasm_export(&wasm_path, "fib", &["25"], false), Ok("75025".into()));
    eprintln!("[size] fib.wasm (freestanding, stripped, -Oz): {} bytes", w_art.bytes);
    let _ = fs::remove_file(&wasm_path);
}

#[test]
fn differential_structs_enums_loops_and_vec_compute_kernel() {
    let mut m = build_struct_enum_loop_module();
    verify_all(&mut m).unwrap();

    let mut vm = Vm::new(&m);
    let Value::I32(expected) = vm.call_by_name("run_seq", vec![Value::I32(10)]).unwrap() else {
        panic!("expected i32");
    };
    let nat = run_native_harness(
        &m,
        r#"#include <stdio.h>
           extern int32_t run_seq(int32_t);
           int main(void) { printf("%d\n", run_seq(10)); return 0; }"#,
        "struct_enum_loop",
    );
    assert_eq!(nat, Ok(expected.to_string()));

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::Unreachable,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["run_seq".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    let wasm_path = temp_out("struct_enum_loop.wasm");
    let w_art = compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).unwrap();
    assert!(w_art.bytes < 15 * 1024);
    assert_eq!(run_wasm_export(&wasm_path, "run_seq", &["10"], false), Ok(expected.to_string()));
    let _ = fs::remove_file(&wasm_path);

    // Vec/Mat compute kernel
    let mut gm = build_vec_mat_kernel_module();
    verify_all(&mut gm).unwrap();
    let mut gvm = Vm::new(&gm);
    let Value::U32(g_expected) = gvm
        .call_by_name("vec_dot_step", vec![Value::F32(3.0), Value::F32(4.0), Value::F32(0.0)])
        .unwrap()
    else {
        panic!("expected u32");
    };
    assert_eq!(g_expected, 5800); // dot=5.0, cross=(0.8, -0.6, 0.0), sum=5.8 * 1000 = 5800

    let g_nat = run_native_harness(
        &gm,
        r#"#include <stdio.h>
           extern uint32_t vec_dot_step(float, float, float);
           int main(void) { printf("%u\n", vec_dot_step(3.0f, 4.0f, 0.0f)); return 0; }"#,
        "vec_kernel",
    );
    assert_eq!(g_nat, Ok(g_expected.to_string()));

    let gw_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::Unreachable,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["vec_dot_step".into()],
        ..Default::default()
    };
    let gw_em = emit_module(&gm, &gw_opts).unwrap();
    let g_wasm = temp_out("vec_kernel.wasm");
    let gw_art = compile_wasm(&gw_em.llvm_ir, &g_wasm, &gw_opts).unwrap();
    assert!(gw_art.bytes < 15 * 1024, "vec_kernel.wasm must be <15 KB, got {} B", gw_art.bytes);
    assert_eq!(
        run_wasm_export(&g_wasm, "vec_dot_step", &["3.0", "4.0", "0.0"], false),
        Ok(g_expected.to_string())
    );
    eprintln!("[size] vec_kernel.wasm (freestanding, stripped, -Oz): {} bytes", gw_art.bytes);
    let _ = fs::remove_file(&g_wasm);
}

#[test]
fn differential_soa_particle_physics_and_table_traps() {
    let mut m = build_particle_soa_module();
    verify_all(&mut m).unwrap();

    let mut vm = Vm::new(&m);
    let Value::I32(expected) = vm.call_by_name("sim_particles", vec![Value::I32(4)]).unwrap() else {
        panic!("expected i32");
    };
    // After 4 ticks (dt=0.25): p0 removed, h1/h2 swapped velocities so h1 now has vel=(8,6),
    // pos(h1) = (10,20) + 4*0.25*(8,6) = (18, 26) -> 2*100000 + 0*10000 + 180 + 260 = 200440!
    assert_eq!(expected, 200440);

    let nat = run_native_harness(
        &m,
        r#"#include <stdio.h>
           extern int32_t sim_particles(int32_t);
           int main(void) { printf("%d\n", sim_particles(4)); return 0; }"#,
        "particle_soa",
    );
    assert_eq!(nat, Ok(expected.to_string()));

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["sim_particles".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    let wasm_path = temp_out("particle_soa.wasm");
    let w_art = compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).unwrap();
    assert!(w_art.bytes < 15 * 1024, "particle_soa.wasm should be <15 KB, got {} B", w_art.bytes);
    assert_eq!(run_wasm_export(&wasm_path, "sim_particles", &["4"], true), Ok(expected.to_string()));
    eprintln!("[size] particle_soa.wasm (full SoA table + retain_mut + pair_mut, stripped, -Oz): {} bytes", w_art.bytes);
    let _ = fs::remove_file(&wasm_path);

    // Stale handle trap parity across VM == Native == WASM!
    let mut sm = build_stale_trap_module();
    verify_all(&mut sm).unwrap();
    let mut svm = Vm::new(&sm);
    assert!(matches!(
        svm.call_by_name("hit_stale", vec![]),
        Err(VmError::Trap { code: TrapCode::StaleHandle, .. })
    ));
    let snat = run_native_harness(
        &sm,
        r#"extern int32_t hit_stale(void);
           int main(void) { return hit_stale(); }"#,
        "stale_trap",
    );
    assert_eq!(snat, Err(100 + TrapCode::StaleHandle as i32));
    let sw_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["hit_stale".into()],
        ..Default::default()
    };
    let sw_em = emit_module(&sm, &sw_opts).unwrap();
    let sw_path = temp_out("stale_trap.wasm");
    compile_wasm(&sw_em.llvm_ir, &sw_path, &sw_opts).unwrap();
    assert_eq!(
        run_wasm_export(&sw_path, "hit_stale", &[], true),
        Err(TrapCode::StaleHandle as u32)
    );
    let _ = fs::remove_file(&sw_path);

    // Aliased pair_mut trap parity across VM == Native == WASM!
    let mut am = build_pair_alias_trap_module();
    verify_all(&mut am).unwrap();
    let mut avm = Vm::new(&am);
    assert!(matches!(
        avm.call_by_name("hit_alias", vec![]),
        Err(VmError::Trap { code: TrapCode::AliasedPairMut, .. })
    ));
    let anat = run_native_harness(
        &am,
        r#"extern int32_t hit_alias(void);
           int main(void) { return hit_alias(); }"#,
        "alias_trap",
    );
    assert_eq!(anat, Err(100 + TrapCode::AliasedPairMut as i32));
    let aw_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["hit_alias".into()],
        ..Default::default()
    };
    let aw_em = emit_module(&am, &aw_opts).unwrap();
    let aw_path = temp_out("alias_trap.wasm");
    compile_wasm(&aw_em.llvm_ir, &aw_path, &aw_opts).unwrap();
    assert_eq!(
        run_wasm_export(&aw_path, "hit_alias", &[], true),
        Err(TrapCode::AliasedPairMut as u32)
    );
    let _ = fs::remove_file(&aw_path);
}

#[test]
fn differential_mat4_frem_shifts_and_float_cast_traps() {
    let mut m = Module::new("ext_diff");

    // mat4 * vec4 -> returns float bit pattern of y component (exact IEEE-754 bit equality!)
    let mut mv = Function::new("mat_vec_bits", Type::U32, sp(0, 1));
    mv.is_pub = true;
    mv.is_no_alloc = true;
    let tx = mv.add_param("tx", Type::F32, false, sp(0, 1));
    let ty = mv.add_param("ty", Type::F32, false, sp(0, 1));
    let mat = mv.add_local("mat", Type::Mat4, false, sp(0, 1));
    let v = mv.add_local("v", Type::Vec4, false, sp(0, 1));
    let r = mv.add_local("r", Type::Vec4, false, sp(0, 1));
    let ry = mv.add_local("ry", Type::F32, false, sp(0, 1));
    let b0 = mv.add_block();
    // Translation matrix (column-major): col0=(1,0,0,0), col1=(0,1,0,0), col2=(0,0,1,0), col3=(tx,ty,0,1)
    let mut comps = vec![
        Operand::Const(ConstValue::F32(1.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(1.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(1.0)),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::copy_local(tx),
        Operand::copy_local(ty),
        Operand::Const(ConstValue::F32(0.0)),
        Operand::Const(ConstValue::F32(1.0)),
    ];
    let _ = &mut comps;
    mv.block_mut(b0).push(Statement::Assign {
        place: Place::local(mat),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Mat4, operands: comps },
        span: sp(0, 1),
    });
    mv.block_mut(b0).push(Statement::Assign {
        place: Place::local(v),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::Vec4([2.5, 3.25, 0.0, 1.0]))),
        span: sp(0, 1),
    });
    mv.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::MatVecMul,
            lhs: Operand::copy_local(mat),
            rhs: Operand::copy_local(v),
        },
        span: sp(0, 1),
    });
    mv.block_mut(b0).push(Statement::Assign {
        place: Place::local(ry),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(r).field(1))),
        span: sp(0, 1),
    });
    let scaled = mv.add_local("sc", Type::F32, false, sp(0, 1));
    let ri = mv.add_local("ri", Type::I32, false, sp(0, 1));
    let ru = mv.add_local("ru", Type::U32, false, sp(0, 1));
    mv.block_mut(b0).push(Statement::Assign {
        place: Place::local(scaled),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::copy_local(ry),
            rhs: Operand::Const(ConstValue::F32(4.0)),
        },
        span: sp(0, 1),
    });
    mv.block_mut(b0).push(Statement::Assign {
        place: Place::local(ri),
        rvalue: Rvalue::Cast { kind: CastKind::F32ToI32Checked, operand: Operand::copy_local(scaled) },
        span: sp(0, 1),
    });
    mv.block_mut(b0).push(Statement::Assign {
        place: Place::local(ru),
        rvalue: Rvalue::Cast { kind: CastKind::I32ToU32Wrap, operand: Operand::copy_local(ri) },
        span: sp(0, 1),
    });
    mv.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(ru), span: sp(0, 1) });
    let mv_id = m.add_function(mv);

    // Checked shift + checked f32->i32 cast + frem
    let mut sh = Function::new("checked_shl", Type::I32, sp(0, 1));
    sh.is_pub = true;
    let sv = sh.add_param("v", Type::I32, false, sp(0, 1));
    let amt = sh.add_param("amt", Type::U32, false, sp(0, 1));
    let out = sh.add_local("o", Type::I32, false, sp(0, 1));
    let b0 = sh.add_block();
    sh.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Shl,
            lhs: Operand::copy_local(sv),
            rhs: Operand::copy_local(amt),
        },
        span: sp(0, 1),
    });
    sh.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    let sh_id = m.add_function(sh);

    let mut fc = Function::new("f32_to_i32_chk", Type::I32, sp(0, 1));
    fc.is_pub = true;
    let fx = fc.add_param("x", Type::F32, false, sp(0, 1));
    let fo = fc.add_local("fo", Type::I32, false, sp(0, 1));
    let b0 = fc.add_block();
    fc.block_mut(b0).push(Statement::Assign {
        place: Place::local(fo),
        rvalue: Rvalue::Cast { kind: CastKind::F32ToI32Checked, operand: Operand::copy_local(fx) },
        span: sp(0, 1),
    });
    fc.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(fo), span: sp(0, 1) });
    let fc_id = m.add_function(fc);

    let mut fr = Function::new("frem_scaled", Type::I32, sp(0, 1));
    fr.is_pub = true;
    let a = fr.add_param("a", Type::F32, false, sp(0, 1));
    let b = fr.add_param("b", Type::F32, false, sp(0, 1));
    let rem = fr.add_local("rem", Type::F32, false, sp(0, 1));
    let sc = fr.add_local("sc", Type::F32, false, sp(0, 1));
    let res = fr.add_local("res", Type::I32, false, sp(0, 1));
    let b0 = fr.add_block();
    fr.block_mut(b0).push(Statement::Assign {
        place: Place::local(rem),
        rvalue: Rvalue::BinaryOp { op: BinOp::FRem, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) },
        span: sp(0, 1),
    });
    fr.block_mut(b0).push(Statement::Assign {
        place: Place::local(sc),
        rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(rem), rhs: Operand::Const(ConstValue::F32(10.0)) },
        span: sp(0, 1),
    });
    fr.block_mut(b0).push(Statement::Assign {
        place: Place::local(res),
        rvalue: Rvalue::Cast { kind: CastKind::F32ToI32Checked, operand: Operand::copy_local(sc) },
        span: sp(0, 1),
    });
    fr.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(res), span: sp(0, 1) });
    let fr_id = m.add_function(fr);

    m.entry_points = vec![mv_id, sh_id, fc_id, fr_id];
    verify_all(&mut m).unwrap();

    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("mat_vec_bits", vec![Value::F32(1.0), Value::F32(5.5)]).unwrap(), Value::U32(35)); // (3.25 + 5.5) * 4 = 35
    assert_eq!(vm.call_by_name("frem_scaled", vec![Value::F32(7.5), Value::F32(2.0)]).unwrap(), Value::I32(15));
    assert!(matches!(
        vm.call_by_name("checked_shl", vec![Value::I32(1), Value::U32(32)]),
        Err(VmError::Trap { code: TrapCode::IntegerOverflow, .. })
    ));
    assert!(matches!(
        vm.call_by_name("f32_to_i32_chk", vec![Value::F32(f32::NAN)]),
        Err(VmError::Trap { code: TrapCode::IntegerOverflow, .. })
    ));

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["mat_vec_bits".into(), "checked_shl".into(), "f32_to_i32_chk".into(), "frem_scaled".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    let wasm_path = temp_out("ext_diff.wasm");
    let w_art = compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).unwrap();
    assert!(w_art.bytes < 15 * 1024);
    assert_eq!(run_wasm_export(&wasm_path, "mat_vec_bits", &["1.0", "5.5"], true), Ok("35".into()));
    assert_eq!(run_wasm_export(&wasm_path, "frem_scaled", &["7.5", "2.0"], true), Ok("15".into()));
    assert_eq!(run_wasm_export(&wasm_path, "checked_shl", &["1", "32"], true), Err(TrapCode::IntegerOverflow as u32));
    assert_eq!(run_wasm_export(&wasm_path, "f32_to_i32_chk", &["NaN"], true), Err(TrapCode::IntegerOverflow as u32));
    let _ = fs::remove_file(&wasm_path);

    let nat = run_native_harness(
        &m,
        r#"#include <stdio.h>
           #include <stdint.h>
           extern uint32_t mat_vec_bits(float, float);
           extern int32_t frem_scaled(float, float);
           int main(void) { printf("%u:%d\n", mat_vec_bits(1.0f, 5.5f), frem_scaled(7.5f, 2.0f)); return 0; }"#,
        "ext_ok",
    );
    assert_eq!(nat, Ok("35:15".into()));
    let nat_nan = run_native_harness(
        &m,
        r#"#include <math.h>
           extern int32_t f32_to_i32_chk(float);
           int main(void) { return f32_to_i32_chk(NAN); }"#,
        "ext_nan",
    );
    assert_eq!(nat_nan, Err(100 + TrapCode::IntegerOverflow as i32));
}

#[test]
fn wasm32_allocator_rejects_oversized_allocation_and_overflow_guards_present() {
    // Struct of 16 bytes * count 0x1000_0001 = 0x1_0000_0010 bytes (> 4294967288).
    // Previously `trunc i64 %bytes to i32` silently turned this into a 16-byte alloc!
    let mut m = Module::new("oom_guard");
    let big_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Chunk16".into(),
        fields: vec![FieldDef {
            name: "data".into(),
            ty: Type::Vec4,
            span: sp(0, 1),
            default_value: None,
        }],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let mut f = Function::new("alloc_huge", Type::I32, sp(0, 1));
    f.is_pub = true;
    let cnt = f.add_param("cnt", Type::U32, false, sp(0, 1));
    let ptr = f.add_local(
        "p",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::Struct(big_id)),
        },
        false,
        sp(0, 1),
    );
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(ptr),
        rvalue: Rvalue::Alloc {
            ty: Type::Struct(big_id),
            count: Operand::copy_local(cnt),
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(0, 1),
    });
    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    verify_all(&mut m).unwrap();

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["alloc_huge".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    assert!(w_em.llvm_ir.contains("icmp ugt i64 %bytes, 4294967295"));
    assert!(w_em.llvm_ir.contains("icmp ugt i64 %end, 4294967296"));
    assert!(w_em.llvm_ir.contains("%rounded = add i64 %end, 65535"));
    assert!(w_em.llvm_ir.contains("%delta = sub i32 %required, %pages"));
    let wasm_path = temp_out("oom_guard.wasm");
    compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).unwrap();

    // count = 0x1000_0001 -> 0x1_0000_0010 bytes -> must trap OutOfMemory (7), NOT succeed!
    assert_eq!(
        run_wasm_export(&wasm_path, "alloc_huge", &["268435457"], true),
        Err(TrapCode::OutOfMemory as u32)
    );
    // count = 0x0FFF_FFFF -> 0xFFFF_FFF0 bytes -> the nonzero heap base pushes the end beyond 4 GiB -> OutOfMemory (7)!
    assert_eq!(
        run_wasm_export(&wasm_path, "alloc_huge", &["268435455"], true),
        Err(TrapCode::OutOfMemory as u32)
    );
    // count = 0x0FFF_FFFF + 1 = 0x1000_0000 -> 0x1_0000_0000 bytes -> must trap OutOfMemory (7)!
    assert_eq!(
        run_wasm_export(&wasm_path, "alloc_huge", &["268435456"], true),
        Err(TrapCode::OutOfMemory as u32)
    );
    // Small valid count = 1 -> succeeds!
    assert_eq!(
        run_wasm_export(&wasm_path, "alloc_huge", &["1"], true),
        Ok("0".into())
    );
    let _ = fs::remove_file(&wasm_path);
}

#[test]
fn differential_nested_enums_unit_and_payload_vm_native_wasm() {
    // Reproduces the nested enum bug: unit-only CalcErr inside Result<i32, CalcErr>,
    // AND payload-bearing Result<i32, CalcErr> inside Option<Result<i32, CalcErr>>!
    let mut m = Module::new("nested_enums");
    let err_id = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "CalcErr".into(),
        variants: vec![
            VariantDef { name: "DivZero".into(), payload: vec![], span: sp(0, 1) },
            VariantDef { name: "Neg".into(), payload: vec![], span: sp(0, 1) },
        ],
        is_copy: true,
        span: sp(0, 1),
    });
    let res_id = m.add_enum(EnumDef {
        id: EnumId(1),
        name: "Res".into(),
        variants: vec![
            VariantDef { name: "Ok".into(), payload: vec![Type::I32], span: sp(0, 1) },
            VariantDef { name: "Err".into(), payload: vec![Type::Enum(err_id)], span: sp(0, 1) },
        ],
        is_copy: true,
        span: sp(0, 1),
    });
    let opt_id = m.add_enum(EnumDef {
        id: EnumId(2),
        name: "OptRes".into(),
        variants: vec![
            VariantDef { name: "None".into(), payload: vec![], span: sp(0, 1) },
            VariantDef { name: "Some".into(), payload: vec![Type::Enum(res_id)], span: sp(0, 1) },
        ],
        is_copy: true,
        span: sp(0, 1),
    });

    let mut f = Function::new("eval_nested_div", Type::I32, sp(0, 1));
    f.is_pub = true;
    f.is_no_alloc = true;
    let a = f.add_param("a", Type::I32, false, sp(0, 1));
    let b = f.add_param("b", Type::I32, false, sp(0, 1));
    let is_z = f.add_local("z", Type::Bool, false, sp(0, 1));
    let e_val = f.add_local("ev", Type::Enum(err_id), false, sp(0, 1));
    let r_val = f.add_local("rv", Type::Enum(res_id), false, sp(0, 1));
    let o_val = f.add_local("ov", Type::Enum(opt_id), false, sp(0, 1));
    let q = f.add_local("q", Type::I32, false, sp(0, 1));
    let otag = f.add_local("ot", Type::U32, false, sp(0, 1));
    let inner = f.add_local("in", Type::Enum(res_id), false, sp(0, 1));
    let rtag = f.add_local("rt", Type::U32, false, sp(0, 1));
    let ok_v = f.add_local("okv", Type::I32, false, sp(0, 1));
    let err_v = f.add_local("errv", Type::Enum(err_id), false, sp(0, 1));
    let etag = f.add_local("et", Type::U32, false, sp(0, 1));

    let b0 = f.add_block();
    let b_zero = f.add_block();
    let b_div = f.add_block();
    let b_wrap = f.add_block();
    let b_some = f.add_block();
    let b_ok = f.add_block();
    let b_err = f.add_block();
    let b_bad = f.add_block();
    let b_neg = f.add_block();
    let b_dz = f.add_block();

    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(is_z),
        rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(b), rhs: Operand::Const(ConstValue::I32(0)) },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(is_z), then_block: b_zero, else_block: b_div, span: sp(0, 1) });

    f.block_mut(b_zero).push(Statement::Assign {
        place: Place::local(e_val),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: err_id, variant: 0 }, operands: vec![] },
        span: sp(0, 1),
    });
    f.block_mut(b_zero).push(Statement::Assign {
        place: Place::local(r_val),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: res_id, variant: 1 }, operands: vec![Operand::copy_local(e_val)] },
        span: sp(0, 1),
    });
    f.block_mut(b_zero).set_term(Terminator::Goto(b_wrap));

    f.block_mut(b_div).push(Statement::Assign {
        place: Place::local(q),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedDiv, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) },
        span: sp(0, 1),
    });
    f.block_mut(b_div).push(Statement::Assign {
        place: Place::local(r_val),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: res_id, variant: 0 }, operands: vec![Operand::copy_local(q)] },
        span: sp(0, 1),
    });
    f.block_mut(b_div).set_term(Terminator::Goto(b_wrap));

    f.block_mut(b_wrap).push(Statement::Assign {
        place: Place::local(o_val),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: opt_id, variant: 1 }, operands: vec![Operand::copy_local(r_val)] },
        span: sp(0, 1),
    });
    f.block_mut(b_wrap).push(Statement::Assign {
        place: Place::local(otag),
        rvalue: Rvalue::EnumTag(Place::local(o_val)),
        span: sp(0, 1),
    });
    f.block_mut(b_wrap).set_term(Terminator::SwitchInt {
        discr: Operand::copy_local(otag),
        targets: vec![(1, b_some)],
        otherwise: b_bad,
        span: sp(0, 1),
    });
    f.block_mut(b_bad).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(-99)), span: sp(0, 1) });

    f.block_mut(b_some).push(Statement::Assign {
        place: Place::local(inner),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(o_val).downcast(1).field(0))),
        span: sp(0, 1),
    });
    f.block_mut(b_some).push(Statement::Assign {
        place: Place::local(rtag),
        rvalue: Rvalue::EnumTag(Place::local(inner)),
        span: sp(0, 1),
    });
    f.block_mut(b_some).set_term(Terminator::SwitchInt {
        discr: Operand::copy_local(rtag),
        targets: vec![(0, b_ok), (1, b_err)],
        otherwise: b_bad,
        span: sp(0, 1),
    });

    f.block_mut(b_ok).push(Statement::Assign {
        place: Place::local(ok_v),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(inner).downcast(0).field(0))),
        span: sp(0, 1),
    });
    f.block_mut(b_ok).set_term(Terminator::Return { value: Operand::copy_local(ok_v), span: sp(0, 1) });

    f.block_mut(b_err).push(Statement::Assign {
        place: Place::local(err_v),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(inner).downcast(1).field(0))),
        span: sp(0, 1),
    });
    f.block_mut(b_err).push(Statement::Assign {
        place: Place::local(etag),
        rvalue: Rvalue::EnumTag(Place::local(err_v)),
        span: sp(0, 1),
    });
    f.block_mut(b_err).set_term(Terminator::SwitchInt {
        discr: Operand::copy_local(etag),
        targets: vec![(0, b_dz), (1, b_neg)],
        otherwise: b_bad,
        span: sp(0, 1),
    });
    f.block_mut(b_dz).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(-1)), span: sp(0, 1) });
    f.block_mut(b_neg).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(-2)), span: sp(0, 1) });

    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    verify_all(&mut m).unwrap();

    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("eval_nested_div", vec![Value::I32(20), Value::I32(0)]).unwrap(), Value::I32(-1));
    assert_eq!(vm.call_by_name("eval_nested_div", vec![Value::I32(20), Value::I32(4)]).unwrap(), Value::I32(5));

    let nat = run_native_harness(
        &m,
        r#"#include <stdio.h>
           extern int32_t eval_nested_div(int32_t, int32_t);
           int main(void) { printf("%d:%d\n", eval_nested_div(20, 0), eval_nested_div(20, 4)); return 0; }"#,
        "nested_enums",
    );
    assert_eq!(nat, Ok("-1:5".into()));

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::Unreachable,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["eval_nested_div".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    assert!(w_em.llvm_ir.contains("%enum.E0 = type { i32 }"), "unit-only enum must be compact {{ i32 }}");
    assert!(w_em.llvm_ir.contains("%enum.E2 = type { i32, [2 x i64] }"), "outer enum wrapping payload enum must reserve 16 bytes");
    let wasm_path = temp_out("nested_enums.wasm");
    compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).unwrap();
    assert_eq!(run_wasm_export(&wasm_path, "eval_nested_div", &["20", "0"], false), Ok("-1".into()));
    assert_eq!(run_wasm_export(&wasm_path, "eval_nested_div", &["20", "4"], false), Ok("5".into()));
    let _ = fs::remove_file(&wasm_path);
}

#[test]
fn export_aliases_native_and_wasm32() {
    let mut m = Module::new("alias_mod");
    let mut f = Function::new("kinetic_energy_x2", Type::I32, sp(0, 1));
    f.is_pub = false;
    f.is_no_alloc = true;
    let mass = f.add_param("mass", Type::I32, false, sp(0, 1));
    let vel = f.add_param("vel", Type::I32, false, sp(0, 1));
    let v2 = f.add_local("v2", Type::I32, false, sp(0, 1));
    let out = f.add_local("out", Type::I32, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(v2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::copy_local(vel),
            rhs: Operand::copy_local(vel),
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::copy_local(mass),
            rhs: Operand::copy_local(v2),
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(0, 1),
    });
    m.add_function(f);
    verify_all(&mut m).unwrap();

    let aliases = vec![("kinetic_energy_x2".into(), "slime_kinetic_energy_x2".into())];
    let n_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        export_aliases: aliases.clone(),
        ..Default::default()
    };
    let n_em = emit_module(&m, &n_opts).unwrap();
    assert!(n_em.exported_functions.iter().any(|s| s == "slime_kinetic_energy_x2"));
    let n_exe = temp_out("export_alias_native");
    compile_native(
        &n_em.llvm_ir,
        &n_exe,
        &n_opts,
        Some(
            r#"#include <stdio.h>
               #include <stdint.h>
               extern int32_t slime_kinetic_energy_x2(int32_t, int32_t);
               int main(void) { printf("%d\n", slime_kinetic_energy_x2(3, 4)); return 0; }"#,
        ),
    )
    .unwrap();
    let n_out = Command::new(&n_exe).output().unwrap();
    let _ = fs::remove_file(&n_exe);
    assert!(n_out.status.success());
    assert_eq!(String::from_utf8_lossy(&n_out.stdout).trim(), "48");

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::Unreachable,
        tree_shake: true,
        strip_wasm: true,
        export_aliases: aliases,
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    let w_path = temp_out("export_alias.wasm");
    let w_art = compile_wasm(&w_em.llvm_ir, &w_path, &w_opts).unwrap();
    assert!(w_art.bytes < 1024, "aliased wasm should stay tiny: {} B", w_art.bytes);
    assert_eq!(
        run_wasm_export(&w_path, "slime_kinetic_energy_x2", &["3", "4"], false),
        Ok("48".into())
    );
    let _ = fs::remove_file(&w_path);

    // Unknown alias target must error loudly.
    let bad_opts = CodegenOptions {
        target: Target::Wasm32,
        tree_shake: true,
        export_aliases: vec![("does_not_exist".into(), "sym".into())],
        ..Default::default()
    };
    assert!(emit_module(&m, &bad_opts).is_err());
}

#[test]
fn differential_table_try_insert_no_alloc_and_reuse() {
    let mut m = Module::new("try_insert_diff");
    let etid = m.add_table_type("i32", Type::I32);
    let tid = m.add_table("items", etid);
    let res_eid = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "InsertRes".into(),
        variants: vec![
            VariantDef { name: "Ok".into(), payload: vec![Type::Handle(tid)], span: sp(0, 1) },
            VariantDef { name: "Err".into(), payload: vec![], span: sp(0, 1) },
        ],
        is_copy: true,
        span: sp(0, 1),
    });

    // Helper marked @no_alloc proving TableTryInsert is exempt from check_no_alloc!
    let mut helper = Function::new("try_push", Type::Enum(res_eid), sp(0, 1));
    helper.is_no_alloc = true;
    let ht = helper.add_param(
        "t",
        Type::Ref { mutable: true, inner: Box::new(Type::Table(etid)) },
        true,
        sp(0, 1),
    );
    let hv = helper.add_param("v", Type::I32, false, sp(0, 1));
    let hres = helper.add_local("r", Type::Enum(res_eid), false, sp(0, 1));
    let hb0 = helper.add_block();
    helper.block_mut(hb0).push(Statement::Assign {
        place: Place::local(hres),
        rvalue: Rvalue::TableTryInsert {
            table: Place::local(ht).deref(),
            value: Operand::copy_local(hv),
            result_enum: res_eid,
        },
        span: sp(0, 1),
    });
    helper.block_mut(hb0).set_term(Terminator::Return {
        value: Operand::copy_local(hres),
        span: sp(0, 1),
    });
    let helper_id = m.add_function(helper);

    // Caller allocates table(cap=2), calls try_push 3 times (Ok, Ok, Err),
    // removes slot 0, calls try_push(40) (Ok reusing slot 0 gen 2).
    // Returns tag1*10000 + tag2*1000 + tag3*100 + tag4*10 + reused_gen (00102 = 102)!
    let mut f = Function::new("run_try_insert", Type::I32, sp(0, 1));
    f.is_pub = true;
    let tbl = f.add_local("tbl", Type::Table(etid), true, sp(0, 1));
    let t_ref = f.add_local("tr", Type::Ref { mutable: true, inner: Box::new(Type::Table(etid)) }, false, sp(0, 1));
    let r1 = f.add_local("r1", Type::Enum(res_eid), false, sp(0, 1));
    let r2 = f.add_local("r2", Type::Enum(res_eid), false, sp(0, 1));
    let r3 = f.add_local("r3", Type::Enum(res_eid), false, sp(0, 1));
    let r4 = f.add_local("r4", Type::Enum(res_eid), false, sp(0, 1));
    let h0 = f.add_local("h0", Type::Handle(tid), false, sp(0, 1));
    let h4 = f.add_local("h4", Type::Handle(tid), false, sp(0, 1));
    let t1 = f.add_local("t1", Type::U32, false, sp(0, 1));
    let t2 = f.add_local("t2", Type::U32, false, sp(0, 1));
    let t3 = f.add_local("t3", Type::U32, false, sp(0, 1));
    let t4 = f.add_local("t4", Type::U32, false, sp(0, 1));
    let g4 = f.add_local("g4", Type::U32, false, sp(0, 1));
    let acc = f.add_local("acc", Type::U32, true, sp(0, 1));
    let tmp = f.add_local("tmp", Type::U32, false, sp(0, 1));
    let out = f.add_local("out", Type::I32, false, sp(0, 1));

    let b0 = f.add_block();
    let b1 = f.add_block();
    let b2 = f.add_block();
    let b3 = f.add_block();
    let b4 = f.add_block();

    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(2)) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(t_ref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tbl) },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::move_local(t_ref), Operand::Const(ConstValue::I32(10))],
        dst: Some(Place::local(r1)),
        next: b1,
        span: sp(0, 1),
    });

    f.block_mut(b1).push(Statement::Assign {
        place: Place::local(t_ref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tbl) },
        span: sp(0, 1),
    });
    f.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::move_local(t_ref), Operand::Const(ConstValue::I32(20))],
        dst: Some(Place::local(r2)),
        next: b2,
        span: sp(0, 1),
    });

    f.block_mut(b2).push(Statement::Assign {
        place: Place::local(t_ref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tbl) },
        span: sp(0, 1),
    });
    f.block_mut(b2).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::move_local(t_ref), Operand::Const(ConstValue::I32(30))],
        dst: Some(Place::local(r3)),
        next: b3,
        span: sp(0, 1),
    });

    f.block_mut(b3).push(Statement::Assign {
        place: Place::local(h0),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(r1).downcast(0).field(0))),
        span: sp(0, 1),
    });
    f.block_mut(b3).push(Statement::TableRemove {
        table: Place::local(tbl),
        handle: Operand::copy_local(h0),
        dst: None,
        span: sp(0, 1),
    });
    f.block_mut(b3).push(Statement::Assign {
        place: Place::local(t_ref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tbl) },
        span: sp(0, 1),
    });
    f.block_mut(b3).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::move_local(t_ref), Operand::Const(ConstValue::I32(40))],
        dst: Some(Place::local(r4)),
        next: b4,
        span: sp(0, 1),
    });

    f.block_mut(b4).push(Statement::Assign { place: Place::local(t1), rvalue: Rvalue::EnumTag(Place::local(r1)), span: sp(0, 1) });
    f.block_mut(b4).push(Statement::Assign { place: Place::local(t2), rvalue: Rvalue::EnumTag(Place::local(r2)), span: sp(0, 1) });
    f.block_mut(b4).push(Statement::Assign { place: Place::local(t3), rvalue: Rvalue::EnumTag(Place::local(r3)), span: sp(0, 1) });
    f.block_mut(b4).push(Statement::Assign { place: Place::local(t4), rvalue: Rvalue::EnumTag(Place::local(r4)), span: sp(0, 1) });
    f.block_mut(b4).push(Statement::Assign {
        place: Place::local(h4),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(r4).downcast(0).field(0))),
        span: sp(0, 1),
    });
    f.block_mut(b4).push(Statement::Assign {
        place: Place::local(g4),
        rvalue: Rvalue::TableLen { table: Place::local(tbl) },
        span: sp(0, 1),
    });
    // Pack t1*10000 + t2*1000 + t3*100 + t4*10 + len (expected 0 + 0 + 100 + 0 + 2 = 102)
    f.block_mut(b4).push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span: sp(0, 1) });
    for (loc, mult) in [(t1, 10000u32), (t2, 1000), (t3, 100), (t4, 10), (g4, 1)] {
        f.block_mut(b4).push(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(loc), rhs: Operand::Const(ConstValue::U32(mult)) },
            span: sp(0, 1),
        });
        f.block_mut(b4).push(Statement::Assign {
            place: Place::local(acc),
            rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(tmp) },
            span: sp(0, 1),
        });
    }
    let _ = h4;
    f.block_mut(b4).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Cast { kind: CastKind::U32ToI32Checked, operand: Operand::copy_local(acc) },
        span: sp(0, 1),
    });
    f.block_mut(b4).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });

    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    verify_all(&mut m).unwrap();

    let mut vm = Vm::new(&m);
    let res = vm.call_by_name("run_try_insert", vec![]).unwrap();
    assert_eq!(res, Value::I32(102));
    assert_eq!(vm.alloc_count, 1, "only initial TableNew(2) may allocate; try_insert must never grow!");

    let nat = run_native_harness(
        &m,
        r#"#include <stdio.h>
           extern int32_t run_try_insert(void);
           int main(void) { printf("%d\n", run_try_insert()); return 0; }"#,
        "try_insert_native",
    );
    assert_eq!(nat, Ok("102".into()));

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["run_try_insert".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    let w_path = temp_out("try_insert.wasm");
    compile_wasm(&w_em.llvm_ir, &w_path, &w_opts).unwrap();
    assert_eq!(run_wasm_export(&w_path, "run_try_insert", &[], true), Ok("102".into()));
    let _ = fs::remove_file(&w_path);
}

#[test]
fn differential_fmin_fmax_no_libm_wasm32_and_native() {
    let mut m = Module::new("fminmax_diff");
    let mut f = Function::new("clamp_f32", Type::I32, sp(0, 1));
    f.is_pub = true;
    f.is_no_alloc = true;
    let x = f.add_param("x", Type::F32, false, sp(0, 1));
    let hi = f.add_param("hi", Type::F32, false, sp(0, 1));
    let lo_v = f.add_local("lo", Type::F32, false, sp(0, 1));
    let c = f.add_local("c", Type::F32, false, sp(0, 1));
    let sc = f.add_local("sc", Type::F32, false, sp(0, 1));
    let out = f.add_local("o", Type::I32, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(lo_v),
        rvalue: Rvalue::BinaryOp { op: BinOp::FMax, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F32(0.0)) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::BinaryOp { op: BinOp::FMin, lhs: Operand::copy_local(lo_v), rhs: Operand::copy_local(hi) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(sc),
        rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(c), rhs: Operand::Const(ConstValue::F32(10.0)) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Cast { kind: CastKind::F32ToI32Checked, operand: Operand::copy_local(sc) },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    verify_all(&mut m).unwrap();

    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("clamp_f32", vec![Value::F32(2.5), Value::F32(1.0)]).unwrap(), Value::I32(10));
    assert_eq!(vm.call_by_name("clamp_f32", vec![Value::F32(-3.0), Value::F32(1.0)]).unwrap(), Value::I32(0));
    assert_eq!(vm.call_by_name("clamp_f32", vec![Value::F32(f32::NAN), Value::F32(1.5)]).unwrap(), Value::I32(0));

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::Unreachable,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["clamp_f32".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    assert!(!w_em.llvm_ir.contains("llvm.minnum") && !w_em.llvm_ir.contains("llvm.maxnum"));
    let w_path = temp_out("fminmax.wasm");
    compile_wasm(&w_em.llvm_ir, &w_path, &w_opts).unwrap();
    assert_eq!(run_wasm_export(&w_path, "clamp_f32", &["2.5", "1.0"], false), Ok("10".into()));
    assert_eq!(run_wasm_export(&w_path, "clamp_f32", &["-3.0", "1.0"], false), Ok("0".into()));
    assert_eq!(run_wasm_export(&w_path, "clamp_f32", &["NaN", "1.5"], false), Ok("0".into()));
    let _ = fs::remove_file(&w_path);

    let nat = run_native_harness(
        &m,
        r#"#include <stdio.h>
           #include <math.h>
           extern int32_t clamp_f32(float, float);
           int main(void) { printf("%d:%d:%d\n", clamp_f32(2.5f, 1.0f), clamp_f32(-3.0f, 1.0f), clamp_f32(NAN, 1.5f)); return 0; }"#,
        "fminmax_native",
    );
    assert_eq!(nat, Ok("10:0:0".into()));
}

#[test]
fn slice_len_and_bounds_checked_index_emit_and_table_type_only_emit() {
    // 1. Slice len + bounds-checked indexing in LLVM IR (native + wasm32).
    let mut m = Module::new("slice_diff");
    let mut f = Function::new("slice_sum2", Type::I32, sp(0, 1));
    f.is_pub = true;
    f.is_no_alloc = true;
    let s = f.add_param(
        "s",
        Type::Slice {
            mutable: false,
            elem: Box::new(Type::I32),
        },
        false,
        sp(0, 1),
    );
    let len = f.add_local("len", Type::U32, false, sp(0, 1));
    let idx0 = f.add_local("i0", Type::U32, false, sp(0, 1));
    let v0 = f.add_local("v0", Type::I32, false, sp(0, 1));
    let li = f.add_local("li", Type::I32, false, sp(0, 1));
    let out = f.add_local("out", Type::I32, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign { place: Place::local(len), rvalue: Rvalue::Len(Place::local(s)), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(idx0), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(v0), rvalue: Rvalue::Use(Operand::Copy(Place::local(s).index(idx0))), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(li), rvalue: Rvalue::Cast { kind: CastKind::U32ToI32Checked, operand: Operand::copy_local(len) }, span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(v0), rhs: Operand::copy_local(li) }, span: sp(0, 1) });
    f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    verify_all(&mut m).unwrap();

    let n_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        ..Default::default()
    };
    let n_em = emit_module(&m, &n_opts).unwrap();
    let n_exe = temp_out("slice_native");
    compile_native(
        &n_em.llvm_ir,
        &n_exe,
        &n_opts,
        Some(
            r#"#include <stdio.h>
               #include <stdint.h>
               #include <stddef.h>
               typedef struct { const int32_t *ptr; size_t len; } SliceI32;
               _Static_assert(sizeof(SliceI32) == 16, "native SliceI32 must be 16 B");
               _Static_assert(_Alignof(SliceI32) == 8, "native SliceI32 must be 8 B aligned");
               _Static_assert(offsetof(SliceI32, len) == 8, "native SliceI32.len offset must be 8");
#if defined(_WIN32)
               extern int32_t slice_sum2(const int32_t *ptr, uint64_t len);
#define slice_sum2(s) slice_sum2((s).ptr, (s).len)
#else
               extern int32_t slice_sum2(SliceI32 s);
#endif
               int main(void) { int32_t arr[3] = { 10, 20, 30 }; SliceI32 s = { arr, 3 }; printf("%d\n", slice_sum2(s)); return 0; }"#,
        ),
    )
    .unwrap();
    let n_out = Command::new(&n_exe).output().unwrap();
    let _ = fs::remove_file(&n_exe);
    assert!(n_out.status.success());
    assert_eq!(String::from_utf8_lossy(&n_out.stdout).trim(), "13");

    // 2. World struct holding Table field referenced by a getter that runs zero Table* ops
    //    must still emit %slime.Table type definition (never "Cannot allocate unsized type").
    let mut wm = Module::new("world_tbl_type_only");
    let etid = wm.add_table_type("i32", Type::I32);
    let wid = wm.add_struct(StructDef {
        id: StructId(0),
        name: "World".into(),
        fields: vec![
            FieldDef { name: "items".into(), ty: Type::Table(etid), span: sp(0, 1), default_value: None },
            FieldDef { name: "score".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
        ],
        is_copy: false,
        is_world: true,
        span: sp(0, 1),
    });
    let mut wf = Function::new("get_score", Type::I32, sp(0, 1));
    wf.is_pub = true;
    // A by-value World is an owner and needs drop glue even without a table operation.
    let borrowed = Type::Ref { mutable: false, inner: Box::new(Type::Struct(wid)) };
    let wp = wf.add_param("w", borrowed, false, sp(0, 1));
    let wb = wf.add_block();
    wf.block_mut(wb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(wp).deref().field(1)),
        span: sp(0, 1),
    });
    let wfid = wm.add_function(wf);
    wm.entry_points = vec![wfid];
    verify_all(&mut wm).unwrap();
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::Unreachable,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["get_score".into()],
        ..Default::default()
    };
    let w_em = emit_module(&wm, &w_opts).unwrap();
    assert!(w_em.llvm_ir.contains("%slime.Table = type"));
    assert!(!w_em.uses_allocator, "type-only %slime.Table reference must not emit allocator");
    let w_path = temp_out("world_type_only.wasm");
    compile_wasm(&w_em.llvm_ir, &w_path, &w_opts).unwrap();
    let _ = fs::remove_file(&w_path);
}

#[test]
fn wasm_slice_must_fit_current_linear_memory_before_len_read_or_write() {
    let mut m = Module::new("slice_memory");
    let span = sp(0, 1);
    for name in ["length", "read_first", "write_first"] {
        let write = name == "write_first";
        let mut f = Function::new(name, Type::U32, span);
        f.is_pub = true;
        f.is_no_alloc = true;
        let s = f.add_param(
            "s",
            Type::Slice {
                mutable: write,
                elem: Box::new(Type::U32),
            },
            write,
            span,
        );
        let block = f.add_block();
        let result = f.add_local("result", Type::U32, false, span);
        let rvalue = if name == "length" {
            Rvalue::Len(Place::local(s))
        } else {
            let index = f.add_local("index", Type::U32, false, span);
            f.block_mut(block).push(Statement::Assign {
                place: Place::local(index),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                span,
            });
            let first = Place::local(s).index(index);
            if write {
                f.block_mut(block).push(Statement::Assign {
                    place: first,
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(99))),
                    span,
                });
                Rvalue::Use(Operand::Const(ConstValue::U32(1)))
            } else {
                Rvalue::Use(Operand::Copy(first))
            }
        };
        f.block_mut(block).push(Statement::Assign {
            place: Place::local(result),
            rvalue,
            span,
        });
        f.block_mut(block).set_term(Terminator::Return {
            value: Operand::copy_local(result),
            span,
        });
        let id = m.add_function(f);
        m.entry_points.push(id);
    }
    verify_all(&mut m).unwrap();

    let script = r#"
        const assert = require('node:assert/strict');
        const m = new WebAssembly.Module(require('fs').readFileSync(process.argv[1]));
        for (const name of ['length', 'read_first', 'write_first']) {
            const ex = new WebAssembly.Instance(m).exports;
            const ptr = ex.memory.buffer.byteLength - 4;
            const word = () => new DataView(ex.memory.buffer);
            const code = ex.__slime_trap_code.value;
            const reject = (base, len) => {
                word().setUint32(code, 0, true);
                assert.throws(() => ex[name](base, len), WebAssembly.RuntimeError,
                    name + ' accepted invalid slice at ' + base + ' length ' + len);
                assert.equal(word().getUint32(code, true), 3, name + ' must trap OutOfBounds');
                assert.equal(word().getUint32(ptr, true), 42, name + ' changed memory before rejection');
            };
            word().setUint32(ptr, 42, true);
            // The first element fits, but the entire declared slice does not.
            reject(ptr, 2);
            reject(ptr + 4, 1);
            if (name === 'length') {
                assert.equal(ex.length(0, 0), 0);
                assert.equal(ex.length(ptr + 4, 0), 0);
            } else {
                reject(ptr, 0);
            }
            const accept = len => {
                word().setUint32(ptr, 42, true);
                assert.equal(ex[name](ptr, len),
                    name === 'length' ? len : name === 'read_first' ? 42 : 1);
                assert.equal(word().getUint32(ptr, true), name === 'write_first' ? 99 : 42);
            };
            accept(1);
            ex.memory.grow(1);
            accept(2);
            accept(1 + 65536 / 4);
        }
    "#;
    for opt_level in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions {
            target: Target::Wasm32,
            opt_level,
            trap_mode: TrapMode::TrapCode,
            wasm_exports: vec!["length".into(), "read_first".into(), "write_first".into()],
            ..Default::default()
        };
        let ir = emit_module(&m, &opts).unwrap();
        let path = temp_out("slice_memory.wasm");
        compile_wasm(&ir.llvm_ir, &path, &opts).unwrap();
        let output = Command::new("node").arg("-e").arg(script).arg(&path).output().unwrap();
        let _ = fs::remove_file(&path);
        assert!(output.status.success(), "{opt_level:?}: {}", String::from_utf8_lossy(&output.stderr));
    }
}

#[test]
fn ticket02_slice_abi_native64_vs_wasm32_and_nested_struct() {
    let mut m = Module::new("slice_abi_t02");
    let sl_ty = Type::Slice {
        mutable: false,
        elem: Box::new(Type::I32),
    };
    let pkt_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Packet".into(),
        fields: vec![
            FieldDef { name: "tag".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
            FieldDef { name: "data".into(), ty: sl_ty.clone(), span: sp(0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });

    // By-value nested struct-with-slice -> returns tag + len + data[1]
    let mut f = Function::new("pkt_sum", Type::I32, sp(0, 1));
    f.is_pub = true;
    f.is_no_alloc = true;
    let p = f.add_param("p", Type::Struct(pkt_sid), false, sp(0, 1));
    let tag = f.add_local("tag", Type::I32, false, sp(0, 1));
    let len = f.add_local("len", Type::U32, false, sp(0, 1));
    let len_i = f.add_local("leni", Type::I32, false, sp(0, 1));
    let idx1 = f.add_local("i1", Type::U32, false, sp(0, 1));
    let v1 = f.add_local("v1", Type::I32, false, sp(0, 1));
    let t0 = f.add_local("t0", Type::I32, false, sp(0, 1));
    let out = f.add_local("out", Type::I32, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign { place: Place::local(tag), rvalue: Rvalue::Use(Operand::Copy(Place::local(p).field(0))), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(len), rvalue: Rvalue::Len(Place::local(p).field(1)), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(len_i), rvalue: Rvalue::Cast { kind: CastKind::U32ToI32Checked, operand: Operand::copy_local(len) }, span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(idx1), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(v1), rvalue: Rvalue::Use(Operand::Copy(Place::local(p).field(1).index(idx1))), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(t0), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(tag), rhs: Operand::copy_local(len_i) }, span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(t0), rhs: Operand::copy_local(v1) }, span: sp(0, 1) });
    f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    let fid = m.add_function(f);

    // By-value slice pass-through (param AND return)
    let mut id_fn = Function::new("slice_id", sl_ty.clone(), sp(0, 1));
    id_fn.is_pub = true;
    id_fn.is_no_alloc = true;
    let sp0 = id_fn.add_param("s", sl_ty, false, sp(0, 1));
    let ib = id_fn.add_block();
    id_fn.block_mut(ib).set_term(Terminator::Return { value: Operand::copy_local(sp0), span: sp(0, 1) });
    let id_fid = m.add_function(id_fn);
    m.entry_points = vec![fid, id_fid];
    // Non-escaping borrow invariant remains enforced by `verify_all`!
    let escape_errs = verify_all(&mut m).unwrap_err();
    assert!(escape_errs.iter().filter(|d| d.code == "E_BORROW_ESCAPE").count() == 2);

    // Native 64-bit: { ptr, i64 } (16 B, align 8), Packet = 24 B with data at offset 8!
    let n_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        ..Default::default()
    };
    let n_em = emit_module(&m, &n_opts).unwrap();
    assert!(n_em.llvm_ir.contains("%slime.Slice = type { ptr, i64 }"));
    let n_exe = temp_out("t02_slice_native");
    compile_native(
        &n_em.llvm_ir,
        &n_exe,
        &n_opts,
        Some(
            r#"#include <stdio.h>
               #include <stdint.h>
               #include <stddef.h>
               typedef struct { const int32_t *ptr; size_t len; } SliceI32;
               typedef struct { int32_t tag; SliceI32 data; } Packet;
               _Static_assert(sizeof(SliceI32) == 16, "native SliceI32 size");
               _Static_assert(offsetof(SliceI32, len) == 8, "native SliceI32.len offset");
               _Static_assert(sizeof(Packet) == 24, "native Packet size");
               _Static_assert(offsetof(Packet, data) == 8, "native Packet.data offset");
#if defined(_WIN32)
               extern int32_t pkt_sum(int32_t tag, const int32_t *ptr, uint64_t len);
#define pkt_sum(p) pkt_sum((p).tag, (p).data.ptr, (p).data.len)
               extern void slice_id(void);
               static SliceI32 call_slice_id(SliceI32 s) {
                   uint64_t lo = 0, hi = 0;
                   const int32_t *p = s.ptr;
                   uint64_t l = s.len;
                   __asm__ volatile(
                       "subq $40, %%rsp\n\t"
                       "movq %[p], %%rcx\n\t"
                       "movq %[l], %%rdx\n\t"
                       "call slice_id\n\t"
                       "addq $40, %%rsp\n\t"
                       : "=&a"(lo), "=&d"(hi)
                       : [p]"r"(p), [l]"r"(l)
                       : "rcx", "r8", "r9", "r10", "r11", "memory", "cc"
                   );
                   SliceI32 out;
                   out.ptr = (const int32_t *)(uintptr_t)lo;
                   out.len = (size_t)hi;
                   return out;
               }
#define slice_id(s) call_slice_id((s))
#else
               extern int32_t pkt_sum(Packet p);
               extern SliceI32 slice_id(SliceI32 s);
#endif
               int main(void) {
                   int32_t arr[3] = { 10, 20, 30 };
                   SliceI32 arg = { arr, 3 };
                   SliceI32 s = slice_id(arg);
                   Packet p = { 7, s };
                   printf("%d:%zu\n", pkt_sum(p), s.len);
                   return 0;
               }"#,
        ),
    )
    .unwrap();
    let n_out = Command::new(&n_exe).output().unwrap();
    let _ = fs::remove_file(&n_exe);
    assert!(
        n_out.status.success(),
        "status={:?} stdout={} stderr={}\nIR:\n{}",
        n_out.status.code(),
        String::from_utf8_lossy(&n_out.stdout),
        String::from_utf8_lossy(&n_out.stderr),
        n_em.llvm_ir
    );
    assert_eq!(String::from_utf8_lossy(&n_out.stdout).trim(), "30:3");

    // Native len > u32::MAX traps cleanly with IntegerOverflow!
    let n_ovf = run_native_harness(
        &m,
        r#"#include <stdint.h>
           #include <stddef.h>
           typedef struct { const int32_t *ptr; size_t len; } SliceI32;
           typedef struct { int32_t tag; SliceI32 data; } Packet;
#if defined(_WIN32)
           extern int32_t pkt_sum(int32_t tag, const int32_t *ptr, uint64_t len);
#define pkt_sum(p) pkt_sum((p).tag, (p).data.ptr, (p).data.len)
#else
           extern int32_t pkt_sum(Packet p);
#endif
           int main(void) {
               int32_t arr[2] = { 1, 2 };
               Packet p = { 0, { arr, ((size_t)UINT32_MAX) + 1 } };
               return pkt_sum(p);
           }"#,
        "t02_slice_len_ovf",
    );
    assert_eq!(n_ovf, Err(100 + TrapCode::IntegerOverflow as i32));

    let wrapped = run_native_harness(
        &m,
        r#"#include <stdint.h>
           #include <stddef.h>
           typedef struct { const int32_t *ptr; size_t len; } SliceI32;
           typedef struct { int32_t tag; SliceI32 data; } Packet;
#if defined(_WIN32)
           extern int32_t pkt_sum(int32_t tag, const int32_t *ptr, uint64_t len);
#define pkt_sum(p) pkt_sum((p).tag, (p).data.ptr, (p).data.len)
#else
           extern int32_t pkt_sum(Packet p);
#endif
           int main(void) {
               Packet p = { 0, { (const int32_t *)(UINTPTR_MAX - 3), 2 } };
               return pkt_sum(p);
           }"#,
        "t04_slice_wrap",
    );
    assert_eq!(wrapped, Err(100 + TrapCode::OutOfBounds as i32));

    // Wasm32: { ptr, i32 } (8 B, align 4) matching slime-interop WASM32 & slime_host.mjs!
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["pkt_sum".into(), "slice_id".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    assert!(w_em.llvm_ir.contains("%slime.Slice = type { ptr, i32 }"));
    let w_path = temp_out("t02_slice.wasm");
    compile_wasm(&w_em.llvm_ir, &w_path, &w_opts).unwrap();
    let script = r#"
        const m = new WebAssembly.Module(require('fs').readFileSync(process.argv[1]));
        for (const [ptr,len,expected] of [[4096,3,0],[0,2,3],[4097,2,10],[0xfffffffc,2,3],[4096,0x40000000,3]]) {
            const ex = new WebAssembly.Instance(m).exports;
            const view = new DataView(ex.memory.buffer);
            view.setUint32(4100,20,true);
            let value;
            try { value = ex.pkt_sum(7,ptr,len); }
            catch (err) {
                const code = view.getUint32(ex.__slime_trap_code.value,true);
                if (!(err instanceof WebAssembly.RuntimeError) || !expected || code !== expected)
                    throw Error('ptr='+ptr+' len='+len+' trap='+code+' '+err);
                continue;
            }
            if (expected || value !== 30) throw Error('unexpected packet sum '+value);
        }
    "#;
    assert!(Command::new("node").arg("-e").arg(script).arg(&w_path).status().unwrap().success());
    let _ = fs::remove_file(&w_path);
}

#[test]
fn ticket03_release_invariant_and_byte_identical_wasm() {
    use slime_mir::BuildProfile;

    let make_kernel = |m: &mut Module| -> FuncId {
        let mut f = Function::new("kernel", Type::I32, sp(0, 1));
        f.is_pub = true;
        f.is_no_alloc = true;
        let x = f.add_param("x", Type::I32, false, sp(0, 1));
        let y = f.add_param("y", Type::I32, false, sp(0, 1));
        let t = f.add_local("t", Type::I32, false, sp(0, 1));
        let b = f.add_block();
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(t),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(x),
                rhs: Operand::copy_local(y),
            },
            span: sp(0, 1),
        });
        f.block_mut(b).set_term(Terminator::Return {
            value: Operand::copy_local(t),
            span: sp(0, 1),
        });
        m.add_function(f)
    };

    // Module A: has kernel PLUS unreachable Replay test & trace helper.
    let mut mod_a = Module::new("same_mod");
    let ka = make_kernel(&mut mod_a);
    let mut trace_helper = Function::new("debug_trace_helper", Type::I32, sp(10, 20));
    let tb = trace_helper.add_block();
    trace_helper.block_mut(tb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(999)),
        span: sp(10, 20),
    });
    let th_id = mod_a.add_function(trace_helper);
    let mut dev_test = Function::new("__test_0_replay_check", Type::I32, sp(30, 50));
    dev_test.needs.insert("Replay");
    let tr = dev_test.add_local("tr", Type::U64, false, sp(35, 45));
    let hr = dev_test.add_local("hr", Type::I32, false, sp(35, 45));
    let db0 = dev_test.add_block();
    let db1 = dev_test.add_block();
    dev_test.block_mut(db0).push(Statement::CapabilityCall {
        cap: "Replay".into(),
        method: "run_branch".into(),
        args: vec![Operand::Const(ConstValue::U64(1)), Operand::Const(ConstValue::U32(0))],
        dst: Some(Place::local(tr)),
        span: sp(35, 45),
    });
    dev_test.block_mut(db0).set_term(Terminator::Call {
        callee: Operand::FuncRef(th_id),
        args: vec![],
        dst: Some(Place::local(hr)),
        next: db1,
        span: sp(46, 49),
    });
    dev_test.block_mut(db1).set_term(Terminator::Return {
        value: Operand::copy_local(hr),
        span: sp(46, 49),
    });
    let _dt = mod_a.add_function(dev_test);
    mod_a.entry_points = vec![ka];
    verify_all(&mut mod_a).unwrap();

    // Module B: pure kernel ONLY (zero Replay / test / trace code ever present).
    let mut mod_b = Module::new("same_mod");
    let kb = make_kernel(&mut mod_b);
    mod_b.entry_points = vec![kb];
    verify_all(&mut mod_b).unwrap();

    let rel_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::Unreachable,
        tree_shake: false, // Release MUST still strip all test/dev items!
        strip_wasm: true,
        wasm_exports: vec!["kernel".into()],
        profile: BuildProfile::Release,
        ..Default::default()
    };
    let em_a = emit_module(&mod_a, &rel_opts).unwrap();
    let em_b = emit_module(&mod_b, &rel_opts).unwrap();
    assert_eq!(em_a.llvm_ir, em_b.llvm_ir, "Release LLVM IR must be identical");
    let wa = temp_out("t03_rel_a.wasm");
    let wb = temp_out("t03_rel_b.wasm");
    compile_wasm(&em_a.llvm_ir, &wa, &rel_opts).unwrap();
    compile_wasm(&em_b.llvm_ir, &wb, &rel_opts).unwrap();
    let bytes_a = fs::read(&wa).unwrap();
    let bytes_b = fs::read(&wb).unwrap();
    let _ = fs::remove_file(&wa);
    let _ = fs::remove_file(&wb);
    assert_eq!(
        bytes_a, bytes_b,
        "§13 hard release invariant: .wasm must be byte-identical with or without unreachable Replay tests"
    );

    // Module C: release root transitively reaches Replay.run_branch -> MUST FAIL loudly with shortest path!
    let mut mod_c = Module::new("bad_release");
    let mut leaf = Function::new("replay_leaf", Type::Unit, sp(100, 120));
    leaf.needs.insert("Replay");
    let lr = leaf.add_local("r", Type::U64, false, sp(105, 115));
    let lb = leaf.add_block();
    leaf.block_mut(lb).push(Statement::CapabilityCall {
        cap: "Replay".into(),
        method: "run_branch".into(),
        args: vec![Operand::Const(ConstValue::U64(1)), Operand::Const(ConstValue::U32(2))],
        dst: Some(Place::local(lr)),
        span: sp(105, 115),
    });
    leaf.block_mut(lb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(116, 119) });
    let leaf_id = mod_c.add_function(leaf);

    let mut mid = Function::new("mid_helper", Type::Unit, sp(50, 60));
    mid.needs.insert("Replay");
    let mb0 = mid.add_block();
    let mb1 = mid.add_block();
    mid.block_mut(mb0).set_term(Terminator::Call { callee: Operand::FuncRef(leaf_id), args: vec![], dst: None, next: mb1, span: sp(52, 58) });
    mid.block_mut(mb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(59, 60) });
    let mid_id = mod_c.add_function(mid);

    let mut app_update = Function::new("update", Type::Unit, sp(1, 20));
    app_update.is_pub = true;
    app_update.needs.insert("Replay");
    let ub0 = app_update.add_block();
    let ub1 = app_update.add_block();
    app_update.block_mut(ub0).set_term(Terminator::Call { callee: Operand::FuncRef(mid_id), args: vec![], dst: None, next: ub1, span: sp(5, 15) });
    app_update.block_mut(ub1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(16, 19) });
    let up_id = mod_c.add_function(app_update);
    mod_c.entry_points = vec![up_id];
    verify_all(&mut mod_c).unwrap();

    let err = emit_module(
        &mod_c,
        &CodegenOptions {
            target: Target::Wasm32,
            wasm_exports: vec!["update".into()],
            profile: BuildProfile::Release,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        err.message.contains("E_RELEASE_DEV_CAP")
            && err.message.contains("update -> mid_helper -> replay_leaf -> Replay.run_branch"),
        "expected shortest Replay chain diagnostic, got: {}",
        err.message
    );
}

#[test]
fn app_adapter_single_owner_native_and_wasm32_distinct_inputs() {
    // Minimal real world-owning module matching apps/slime_asteroids/main.slime's exact ABI:
    // - World { x: f32, score: u32 }
    // - RenderInstance (32 B): { pos: vec2, radius: f32, kind: u32, color: vec4 }
    // - app_init(seed: u32) -> World
    // - app_step(mut world: &mut World, input_bits: u32, dt: f32)
    // - app_dispose(world: World)
    // - app_render_pack(world: World, mut out: &mut Slice<RenderInstance>) -> u32
    // - app_ship_x(world: World) -> f32
    // - app_score(world: World) -> u32
    let mut m = Module::new("app_adapter_e2e");
    let w_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "World".into(),
        fields: vec![
            FieldDef { name: "x".into(), ty: Type::F32, span: sp(0, 1), default_value: None },
            FieldDef { name: "score".into(), ty: Type::U32, span: sp(0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: true,
        span: sp(0, 1),
    });
    let r_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "RenderInstance".into(),
        fields: vec![
            FieldDef { name: "pos".into(), ty: Type::Vec2, span: sp(0, 1), default_value: None },
            FieldDef { name: "radius".into(), ty: Type::F32, span: sp(0, 1), default_value: None },
            FieldDef { name: "kind".into(), ty: Type::U32, span: sp(0, 1), default_value: None },
            FieldDef { name: "color".into(), ty: Type::Vec4, span: sp(0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let sl_ty = Type::Slice {
        mutable: true,
        elem: Box::new(Type::Struct(r_sid)),
    };

    let mut init_f = Function::new("app_init", Type::Struct(w_sid), sp(0, 1));
    let seed = init_f.add_param("seed", Type::U32, false, sp(0, 1));
    let w0 = init_f.add_local("w", Type::Struct(w_sid), false, sp(0, 1));
    let ib = init_f.add_block();
    init_f.block_mut(ib).push(Statement::Assign {
        place: Place::local(w0),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(w_sid),
            operands: vec![Operand::Const(ConstValue::F32(10.0)), Operand::copy_local(seed)],
        },
        span: sp(0, 1),
    });
    init_f.block_mut(ib).set_term(Terminator::Return { value: Operand::copy_local(w0), span: sp(0, 1) });
    m.add_function(init_f);

    let mut step_f = Function::new("app_step", Type::Unit, sp(0, 1));
    step_f.is_step = true;
    step_f.is_no_alloc = true;
    let wp = step_f.add_param("world", Type::Ref { mutable: true, inner: Box::new(Type::Struct(w_sid)) }, true, sp(0, 1));
    let inp = step_f.add_param("input_bits", Type::U32, false, sp(0, 1));
    let dt = step_f.add_param("dt", Type::F32, false, sp(0, 1));
    let has_thrust = step_f.add_local("ht", Type::U32, false, sp(0, 1));
    let is_on = step_f.add_local("on", Type::Bool, false, sp(0, 1));
    let dx = step_f.add_local("dx", Type::F32, false, sp(0, 1));
    let nx = step_f.add_local("nx", Type::F32, false, sp(0, 1));
    let ns = step_f.add_local("ns", Type::U32, false, sp(0, 1));
    let b0 = step_f.add_block();
    let b_on = step_f.add_block();
    let b_done = step_f.add_block();
    step_f.block_mut(b0).push(Statement::Assign {
        place: Place::local(has_thrust),
        rvalue: Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::copy_local(inp), rhs: Operand::Const(ConstValue::U32(1)) },
        span: sp(0, 1),
    });
    step_f.block_mut(b0).push(Statement::Assign {
        place: Place::local(is_on),
        rvalue: Rvalue::BinaryOp { op: BinOp::Ne, lhs: Operand::copy_local(has_thrust), rhs: Operand::Const(ConstValue::U32(0)) },
        span: sp(0, 1),
    });
    step_f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(is_on), then_block: b_on, else_block: b_done, span: sp(0, 1) });
    step_f.block_mut(b_on).push(Statement::Assign {
        place: Place::local(dx),
        rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(dt), rhs: Operand::Const(ConstValue::F32(60.0)) },
        span: sp(0, 1),
    });
    step_f.block_mut(b_on).push(Statement::Assign {
        place: Place::local(nx),
        rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::Copy(Place::local(wp).deref().field(0)), rhs: Operand::copy_local(dx) },
        span: sp(0, 1),
    });
    step_f.block_mut(b_on).push(Statement::Assign {
        place: Place::local(wp).deref().field(0),
        rvalue: Rvalue::Use(Operand::copy_local(nx)),
        span: sp(0, 1),
    });
    step_f.block_mut(b_on).push(Statement::Assign {
        place: Place::local(ns),
        rvalue: Rvalue::BinaryOp { op: BinOp::SatAdd, lhs: Operand::Copy(Place::local(wp).deref().field(1)), rhs: Operand::Const(ConstValue::U32(50)) },
        span: sp(0, 1),
    });
    step_f.block_mut(b_on).push(Statement::Assign {
        place: Place::local(wp).deref().field(1),
        rvalue: Rvalue::Use(Operand::copy_local(ns)),
        span: sp(0, 1),
    });
    step_f.block_mut(b_on).set_term(Terminator::Goto(b_done));
    step_f.block_mut(b_done).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(0, 1) });
    m.add_function(step_f);

    let mut disp_f = Function::new("app_dispose", Type::Unit, sp(0, 1));
    let _dw = disp_f.add_param("world", Type::Struct(w_sid), false, sp(0, 1));
    let db = disp_f.add_block();
    disp_f.block_mut(db).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(0, 1) });
    m.add_function(disp_f);

    let mut pack_f = Function::new("app_render_pack", Type::U32, sp(0, 1));
    let pw = pack_f.add_param("world", Type::Struct(w_sid), false, sp(0, 1));
    let pout = pack_f.add_param("out", Type::Ref { mutable: true, inner: Box::new(sl_ty) }, true, sp(0, 1));
    let idx0 = pack_f.add_local("i0", Type::U32, false, sp(0, 1));
    let pos_v = pack_f.add_local("pos", Type::Vec2, false, sp(0, 1));
    let col_v = pack_f.add_local("col", Type::Vec4, false, sp(0, 1));
    let inst = pack_f.add_local("inst", Type::Struct(r_sid), false, sp(0, 1));
    let pb = pack_f.add_block();
    pack_f.block_mut(pb).push(Statement::Assign { place: Place::local(idx0), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span: sp(0, 1) });
    pack_f.block_mut(pb).push(Statement::Assign {
        place: Place::local(pos_v),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Vec2,
            operands: vec![Operand::Copy(Place::local(pw).field(0)), Operand::Const(ConstValue::F32(25.0))],
        },
        span: sp(0, 1),
    });
    pack_f.block_mut(pb).push(Statement::Assign {
        place: Place::local(col_v),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Vec4,
            operands: vec![
                Operand::Const(ConstValue::F32(0.75)),
                Operand::Const(ConstValue::F32(1.0)),
                Operand::Const(ConstValue::F32(0.5)),
                Operand::Const(ConstValue::F32(1.0)),
            ],
        },
        span: sp(0, 1),
    });
    pack_f.block_mut(pb).push(Statement::Assign {
        place: Place::local(inst),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(r_sid),
            operands: vec![
                Operand::copy_local(pos_v),
                Operand::Const(ConstValue::F32(12.0)),
                Operand::Const(ConstValue::U32(1)),
                Operand::copy_local(col_v),
            ],
        },
        span: sp(0, 1),
    });
    pack_f.block_mut(pb).push(Statement::Assign {
        place: Place::local(pout).deref().index(idx0),
        rvalue: Rvalue::Use(Operand::copy_local(inst)),
        span: sp(0, 1),
    });
    pack_f.block_mut(pb).set_term(Terminator::Return { value: Operand::Const(ConstValue::U32(1)), span: sp(0, 1) });
    m.add_function(pack_f);

    let mut obs_x = Function::new("obs_ship_x", Type::F32, sp(0, 1));
    let oxw = obs_x.add_param("w", Type::Struct(w_sid), false, sp(0, 1));
    let oxb = obs_x.add_block();
    obs_x.block_mut(oxb).set_term(Terminator::Return { value: Operand::Copy(Place::local(oxw).field(0)), span: sp(0, 1) });
    m.add_function(obs_x);

    let mut obs_s = Function::new("obs_score", Type::U32, sp(0, 1));
    let osw = obs_s.add_param("w", Type::Struct(w_sid), false, sp(0, 1));
    let osb = obs_s.add_block();
    obs_s.block_mut(osb).set_term(Terminator::Return { value: Operand::Copy(Place::local(osw).field(1)), span: sp(0, 1) });
    m.add_function(obs_s);

    verify_all(&mut m).unwrap();

    let spec = AppAdapterSpec {
        init_fn: "app_init".into(),
        step_fn: "app_step".into(),
        dispose_fn: Some("app_dispose".into()),
        render_pack_fn: Some("app_render_pack".into()),
        render_elem_bytes: 32,
        render_capacity: 256,
        observers: vec![
            AppAdapterObserver { mir_fn: "obs_ship_x".into(), export_name: "slime_app_ship_x".into() },
            AppAdapterObserver { mir_fn: "obs_score".into(), export_name: "slime_app_score".into() },
        ],
    };

    // 1. Native x86-64 test proving distinct inputs -> distinct state & 32-byte RenderInstance row!
    let n_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        export_aliases: vec![("app_init".into(), "slime_app_init".into())], // must not collide!
        app_adapter: Some(spec.clone()),
        ..Default::default()
    };
    let n_em = emit_module(&m, &n_opts).unwrap();
    let n_exe = temp_out("app_adapter_native");
    compile_native(
        &n_em.llvm_ir,
        &n_exe,
        &n_opts,
        Some(
            r#"#include <stdio.h>
               #include <stdint.h>
               typedef struct { float px, py, radius; uint32_t kind; float r, g, b, a; } RenderInst;
               _Static_assert(sizeof(RenderInst) == 32, "RenderInstance must be 32 B");
               extern int32_t slime_app_init(uint32_t seed);
               extern int32_t slime_app_step(uint32_t input_bits, float dt);
               extern void slime_app_dispose(void);
               extern const RenderInst* slime_app_render_ptr(void);
               extern uint32_t slime_app_render_count(void);
               extern float slime_app_ship_x(void);
               extern uint32_t slime_app_score(void);
               int main(void) {
                   if (slime_app_step(1, 0.5f) != -1) return 2;
                   slime_app_init(5);
                   slime_app_step(0, 0.5f);
                   float x_idle = slime_app_ship_x();
                   uint32_t s_idle = slime_app_score();
                   slime_app_step(1, 0.5f);
                   const RenderInst *inst = slime_app_render_ptr();
                   printf("%.0f:%u:%.0f:%u:%u:%.0f\n",
                          x_idle, s_idle, slime_app_ship_x(), slime_app_score(),
                          slime_app_render_count(), inst[0].px);
                   slime_app_dispose();
                   return 0;
               }"#,
        ),
    )
    .unwrap();
    let n_out = Command::new(&n_exe).output().unwrap();
    let _ = fs::remove_file(&n_exe);
    assert!(n_out.status.success());
    assert_eq!(String::from_utf8_lossy(&n_out.stdout).trim(), "10:5:40:55:1:40");

    // 2. Freestanding wasm32 test executed in Node.js verifying identical flat exports & RenderInstance bytes!
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::Unreachable,
        tree_shake: true,
        strip_wasm: true,
        app_adapter: Some(spec),
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    let w_path = temp_out("app_adapter.wasm");
    let w_art = compile_wasm(&w_em.llvm_ir, &w_path, &w_opts).unwrap();
    assert!(w_art.bytes < 10_000, "adapter wasm must stay tiny: {} B", w_art.bytes);

    let js = format!(
        r#"import fs from 'node:fs';
           const bytes = fs.readFileSync({});
           const {{ instance }} = await WebAssembly.instantiate(bytes, {{}});
           const e = instance.exports;
           if (e.slime_app_step(1, 0.5) !== -1) process.exit(2);
           e.slime_app_init(5);
           e.slime_app_step(0, 0.5);
           const xi = e.slime_app_ship_x();
           const si = e.slime_app_score();
           e.slime_app_step(1, 0.5);
           const ptr = e.slime_app_render_ptr();
           const cnt = e.slime_app_render_count();
           const f32 = new Float32Array(e.memory.buffer, ptr, 8);
           console.log(`${{xi}}:${{si}}:${{e.slime_app_ship_x()}}:${{e.slime_app_score()}}:${{cnt}}:${{f32[0]}}`);
           e.slime_app_dispose();"#,
        serde_json_quote(&w_path.display().to_string())
    );
    let node_out = Command::new("node")
        .args(["--input-type=module", "-e", &js])
        .output()
        .unwrap();
    let _ = fs::remove_file(&w_path);
    assert!(
        node_out.status.success(),
        "node failed: {}",
        String::from_utf8_lossy(&node_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&node_out.stdout).trim(), "10:5:40:55:1:40");
}

fn serde_json_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}
