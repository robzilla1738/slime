use super::*;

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
