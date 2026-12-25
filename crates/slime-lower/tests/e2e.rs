//! End-to-end integration tests compiling REAL `.slime` source through:
//! `slime-syntax -> slime-hir -> slime-check -> slime-lower -> {slime-mir, slime-gpu, slime-interop}`
//! and executing compiled MIR differentially across `slime-vm`, `slime-llvm` native (`-O3`),
//! and freestanding `wasm32-unknown-unknown` in Node.js!

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_interop::{
    emit_c_header, emit_mjs_wrapper, emit_ts_declarations, evaluate_budgets, parse_wasm_size,
    CEmitOptions, TsEmitOptions,
};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_gpu, compile_to_interop, compile_to_mir, compile_to_mir_for_target, BuildProfile};
use slime_check::PointerWidth;
use slime_mir::{verify_all, TrapCode};
use slime_vm::{Value, Vm, VmError};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_lower_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn run_node_wasm(wasm_path: &Path, func: &str, args: &[i64]) -> (i32, i32) {
    let arg_list = args
        .iter()
        .map(|a| a.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let script = format!(
        "const fs = require('fs');\n\
         const bytes = fs.readFileSync({:?});\n\
         WebAssembly.instantiate(bytes, {{}}).then(({{ instance }}) => {{\n\
           const ex = instance.exports;\n\
           let res = 0;\n\
           try {{ res = ex[{:?}]({arg_list}); }} catch (err) {{ if (!(err instanceof WebAssembly.RuntimeError)) throw err; res = null; }}\n\
           const trapPtr = ex.__slime_trap_code ? ex.__slime_trap_code.value : -1;\n\
           const trap = (trapPtr >= 0 && ex.memory) ? new DataView(ex.memory.buffer).getInt32(trapPtr, true) : 0;\n\
           if ((res === null) !== (trap !== 0)) throw Error('trap code mismatch'); if (res === null) res = 0;\n\
           console.log(`${{trap}}|${{res}}`);\n\
         }}).catch((e) => {{ console.error(e); process.exit(2); }});",
        wasm_path.display().to_string(),
        func
    );
    let out = Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .expect("node should run");
    assert!(
        out.status.success(),
        "node failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let line = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let (trap, val) = line.split_once('|').expect("trap|val output");
    (trap.parse().expect("trap int"), val.parse().expect("val int"))
}

fn run_native_bin(bin_path: &Path, args: &[i64]) -> (i32, i32) {
    let mut cmd = Command::new(bin_path);
    for a in args {
        cmd.arg(a.to_string());
    }
    let out = cmd.output().expect("native binary should run");
    let code = out.status.code().unwrap_or(-1);
    if code >= 100 {
        return (code - 100, 0);
    }
    assert_eq!(
        code,
        0,
        "native failed with {code}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (0, s.parse().expect("native integer output"))
}

#[test]
fn e2e_differential_math_result_loops_and_traps_vm_native_wasm() {
    let src = r#"
pub enum CalcErr {
    DivZero,
}

@copy
pub struct Pair {
    pub a: i32,
    pub b: i32,
}

pub fn checked_sum_range(n: i32) -> i32 {
    let mut acc = 0
    for i in 0..=n {
        acc = acc + i
    }
    acc
}

pub fn safe_div_add(a: i32, b: i32) -> Result<i32, CalcErr> {
    if b == 0 {
        return Err(.DivZero)
    }
    Ok(a / b)
}

pub fn eval_div(a: i32, b: i32) -> i32 {
    match safe_div_add(a, b) {
        Ok(v) => v + 1,
        Err(_) => -1,
    }
}

pub fn checked_add(a: i32, b: i32) -> i32 {
    a + b
}

pub fn wrapping_add_i32(a: i32, b: i32) -> i32 {
    a.wrapping_add(b)
}
"#;
    let mut mir = compile_to_mir("calc_e2e", src).expect("lower to mir");
    verify_all(&mut mir).unwrap_or_else(|diags| panic!("MIR verify failed: {diags:?}"));

    let dir = temp_dir("calc");
    let native_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let native_emitted = emit_module(&mir, &native_opts).expect("emit native IR");
    let harness_c = r#"
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
extern int32_t checked_sum_range(int32_t);
int main(int argc, char** argv) {
    int32_t n = argc > 1 ? (int32_t)strtol(argv[1], NULL, 10) : 0;
    printf("%d\n", checked_sum_range(n));
    return 0;
}
"#;
    let native_bin = dir.join("calc_native");
    let native_art = compile_native(
        &native_emitted.llvm_ir,
        &native_bin,
        &native_opts,
        Some(harness_c),
    )
    .expect("compile native");

    let wasm_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        wasm_exports: vec![
            "checked_sum_range".to_owned(),
            "eval_div".to_owned(),
            "checked_add".to_owned(),
            "wrapping_add_i32".to_owned(),
        ],
        ..CodegenOptions::default()
    };
    let wasm_emitted = emit_module(&mir, &wasm_opts).expect("emit wasm IR");
    let wasm_path = dir.join("calc_e2e.wasm");
    let wasm_art = compile_wasm(&wasm_emitted.llvm_ir, &wasm_path, &wasm_opts).expect("compile wasm");

    // Verify checked_sum_range(10) == 55 across VM == Native == WASM!
    let mut vm = Vm::new(&mir);
    let vm_sum = vm
        .call_by_name("checked_sum_range", vec![Value::I32(10)])
        .expect("vm sum");
    assert_eq!(vm_sum, Value::I32(55));
    assert_eq!(run_native_bin(&native_art.path, &[10]), (0, 55));
    assert_eq!(run_node_wasm(&wasm_art.path, "checked_sum_range", &[10]), (0, 55));

    // Verify Result + match across VM == WASM!
    assert_eq!(
        vm.call_by_name("eval_div", vec![Value::I32(20), Value::I32(4)]),
        Ok(Value::I32(6))
    );
    assert_eq!(run_node_wasm(&wasm_art.path, "eval_div", &[20, 4]), (0, 6));
    assert_eq!(
        vm.call_by_name("eval_div", vec![Value::I32(20), Value::I32(0)]),
        Ok(Value::I32(-1))
    );
    assert_eq!(run_node_wasm(&wasm_art.path, "eval_div", &[20, 0]), (0, -1));

    // Verify checked overflow trap vs explicit wrapping_add parity!
    let vm_trap = vm.call_by_name("checked_add", vec![Value::I32(i32::MAX), Value::I32(1)]);
    assert!(matches!(
        vm_trap,
        Err(VmError::Trap {
            code: TrapCode::IntegerOverflow,
            ..
        })
    ));
    let (wasm_trap, _) = run_node_wasm(&wasm_art.path, "checked_add", &[i32::MAX as i64, 1]);
    assert_eq!(wasm_trap, TrapCode::IntegerOverflow as i32);
    assert_eq!(
        vm.call_by_name("wrapping_add_i32", vec![Value::I32(i32::MAX), Value::I32(1)]),
        Ok(Value::I32(i32::MIN))
    );
    assert_eq!(
        run_node_wasm(&wasm_art.path, "wrapping_add_i32", &[i32::MAX as i64, 1]),
        (0, i32::MIN)
    );

    // Stripped freestanding `.wasm` size must be tiny (<15 KB)!
    let wasm_bytes = fs::read(&wasm_art.path).expect("read wasm");
    let report = parse_wasm_size(&wasm_bytes).expect("parse wasm size");
    assert!(
        report.raw_bytes < 15 * 1024,
        "expected <15 KB wasm, got {} B",
        report.raw_bytes
    );
    println!(
        "e2e calc_e2e.wasm: {} B raw / {} B gzip",
        report.raw_bytes, report.gzip_bytes
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn e2e_soa_particle_table_and_closures_vm_vs_wasm() {
    let src = r#"
@copy
pub struct Particle {
    pub x: f32,
    pub life: i32,
}

pub fn sim_particles(n: u32) -> usize {
    let mut ps = table.<Particle>.with_capacity(n)
    let mut i = 0u32
    while i < n {
        let _ = ps.insert(Particle { x: 1.0, life: 2 })
        i = i + 1u32
    }
    // Mutate all rows and keep only life > 0 via retain_mut closure.
    ps.retain_mut(|mut p| {
        p.life = p.life - 1
        p.life > 0
    })
    ps.len()
}
"#;
    let mut mir = compile_to_mir_for_target("particles_e2e", src, BuildProfile::Dev, PointerWidth::W32).expect("lower particles to mir");
    verify_all(&mut mir).unwrap_or_else(|diags| panic!("MIR verify failed: {diags:?}"));

    let mut vm = Vm::new(&mir);
    let vm_res = vm
        .call_by_name("sim_particles", vec![Value::U32(5)])
        .expect("vm particles");
    assert_eq!(vm_res, Value::U32(5));

    let dir = temp_dir("particles");
    let wasm_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        wasm_exports: vec!["sim_particles".to_owned()],
        ..CodegenOptions::default()
    };
    let emitted = emit_module(&mir, &wasm_opts).expect("emit particles IR");
    let wasm_path = dir.join("particles_e2e.wasm");
    let wasm_art = compile_wasm(&emitted.llvm_ir, &wasm_path, &wasm_opts).expect("compile particles wasm");
    assert_eq!(run_node_wasm(&wasm_art.path, "sim_particles", &[5]), (0, 5));
    let wasm_bytes = fs::read(&wasm_art.path).expect("read wasm");
    assert!(wasm_bytes.len() < 15 * 1024);
    println!("e2e particles_e2e.wasm: {} B raw", wasm_bytes.len());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn e2e_no_alloc_dsp_and_for_each_pair_mut_vm_vs_wasm() {
    let src = r#"
@copy
pub struct Body {
    pub x: f32,
    pub vx: f32,
}

@no_alloc
pub fn synth_step_pcm16(phase: i32, gain: i32) -> i32 {
    let saw = (phase % 256) - 128
    let scaled = saw * gain
    let clamped = if scaled > 32767 {
        32767
    } else if scaled < -32767 {
        -32767
    } else {
        scaled
    }
    clamped
}

pub fn count_bodies_after_pair_mut(n: u32) -> usize {
    let mut bs = table.<Body>.with_capacity(n)
    let mut i = 0u32
    while i < n {
        let _ = bs.insert(Body { x: 1.0, vx: 2.0 })
        i = i + 1u32
    }
    bs.for_each_pair_mut(|mut a, mut b| {
        let tmp = a.vx
        a.vx = b.vx
        b.vx = tmp
    })
    bs.len()
}
"#;
    let mut mir = compile_to_mir_for_target("dsp_pair_e2e", src, BuildProfile::Dev, PointerWidth::W32).expect("lower dsp+pair to mir");
    verify_all(&mut mir).unwrap_or_else(|diags| panic!("MIR verify failed: {diags:?}"));

    let mut vm = Vm::new(&mir);
    assert_eq!(
        vm.call_by_name("synth_step_pcm16", vec![Value::I32(300), Value::I32(100)]),
        Ok(Value::I32(-8400))
    );
    assert_eq!(
        vm.call_by_name("count_bodies_after_pair_mut", vec![Value::U32(4)]),
        Ok(Value::U32(4))
    );

    let dir = temp_dir("dsp_pair");
    let wasm_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        wasm_exports: vec![
            "synth_step_pcm16".to_owned(),
            "count_bodies_after_pair_mut".to_owned(),
        ],
        ..CodegenOptions::default()
    };
    let emitted = emit_module(&mir, &wasm_opts).expect("emit dsp+pair IR");
    let wasm_path = dir.join("dsp_pair.wasm");
    let wasm_art = compile_wasm(&emitted.llvm_ir, &wasm_path, &wasm_opts).expect("compile dsp+pair wasm");
    assert_eq!(
        run_node_wasm(&wasm_art.path, "synth_step_pcm16", &[300, 100]),
        (0, -8400)
    );
    assert_eq!(
        run_node_wasm(&wasm_art.path, "count_bodies_after_pair_mut", &[4]),
        (0, 4)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn e2e_table_mut_loop_writeback_on_break_and_return() {
    let src = r#"
@copy
pub struct Mob {
    pub hp: i32,
}

pub fn kill_first_and_compact() -> usize {
    let mut mobs = table.<Mob>.with_capacity(2u32)
    let _ = mobs.insert(Mob { hp: 10 })
    for _, mut m in mobs {
        m.hp = 0
        break
    }
    mobs.retain_mut(|mut m| m.hp > 0)
    mobs.len()
}

pub fn zero_then_return() -> usize {
    let mut mobs = table.<Mob>.with_capacity(2u32)
    let _ = mobs.insert(Mob { hp: 5 })
    for _, mut m in mobs {
        m.hp = 0
        return mobs.len()
    }
    99usize
}
"#;
    let mut mir = compile_to_mir("wb_break", src).expect("lower wb_break");
    verify_all(&mut mir).unwrap_or_else(|d| panic!("MIR verify failed: {d:?}"));
    let mut vm = Vm::new(&mir);
    assert_eq!(
        vm.call_by_name("kill_first_and_compact", Vec::new()),
        Ok(Value::U64(0)),
        "break inside `for _, mut m in table` must flush TableSetAt writeback"
    );
    assert_eq!(
        vm.call_by_name("zero_then_return", Vec::new()),
        Ok(Value::U64(1))
    );
}

#[test]
fn e2e_unified_cpu_and_gpu_from_example_02_particle_arena() {
    let path = repo_root().join("examples/02_particle_arena.slime");
    let src = fs::read_to_string(&path).expect("read example 02");

    // Compile the REAL flagship example directly to Naga GPU shaders!
    let gpu = compile_to_gpu("particle_arena", &src).expect("lower example 02 to GPU IR");
    let bundle = compile_gpu_module(&gpu, &BackendLimits::default(), &CompileOptions::default())
        .expect("Naga compile example 02 shaders");

    assert!(!bundle.shaders.wgsl.is_empty());
    assert!(!bundle.shaders.spirv_words.is_empty());
    assert_eq!(bundle.shaders.spirv_words[0], 0x0723_0203, "valid SPIR-V magic");
    assert!(!bundle.shaders.msl.is_empty());
    assert!(!bundle.shaders.hlsl.is_empty());

    // Confirm zero-copy SoA column pruning: `vel` was NEVER read by `particle_vert`!
    let vel_col = bundle
        .manifest
        .vertex_columns
        .iter()
        .find(|c| c.column_name == "vel")
        .expect("vel column recorded");
    assert!(!vel_col.active, "unused `vel` column should be pruned");
    assert!(bundle.manifest.vertex_columns.iter().any(|c| c.column_name == "pos" && c.active));
    assert!(bundle.manifest.vertex_columns.iter().any(|c| c.column_name == "color" && c.active));
    assert!(bundle.shaders.wgsl.contains("advect_particles"));
    assert!(bundle.shaders.wgsl.contains("particle_vert"));
    assert!(bundle.shaders.wgsl.contains("particle_frag"));
}

#[test]
fn e2e_interop_and_budget_from_example_05_web_physics_lib() {
    let path = repo_root().join("examples/05_web_physics_lib.slime");
    let src = fs::read_to_string(&path).expect("read example 05");

    let export = compile_to_interop("web_physics_lib", &src)
        .expect("lower example 05 to ExportModule");
    let dts = emit_ts_declarations(&export, &TsEmitOptions::default()).expect("emit d.ts");
    let mjs = emit_mjs_wrapper(&export, &TsEmitOptions::default()).expect("emit mjs");
    let header = emit_c_header(&export, &CEmitOptions::default()).expect("emit header");

    assert!(dts.contains("export interface Body2D"));
    assert!(dts.contains("slime_physics_integrate_batch") || dts.contains("integrate_batch"));
    assert!(mjs.contains("slime_physics_integrate_batch"));
    assert!(header.contains("slime_physics_integrate_batch"));
    assert!(header.contains("Body2D"));

    // Also compile a real exported physics function from Slime source to WASM and verify `@budget`!
    let lib_src = r#"
@!budget(binary_kb <= 15)

@no_alloc
@export("slime_kinetic_energy_x2")
pub fn kinetic_energy_x2(mass: f32, vx: f32, vy: f32) -> f32 {
    mass * (vx * vx + vy * vy)
}
"#;
    let export_small = compile_to_interop("energy_lib", lib_src).expect("interop small");
    let mut mir = compile_to_mir("energy_lib", lib_src).expect("mir small");
    verify_all(&mut mir).expect("verify small");
    let dir = temp_dir("energy");
    let wasm_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        wasm_exports: vec!["kinetic_energy_x2".to_owned()],
        ..CodegenOptions::default()
    };
    let emitted = emit_module(&mir, &wasm_opts).expect("emit energy IR");
    let wasm_path = dir.join("energy_lib.wasm");
    let wasm_art = compile_wasm(&emitted.llvm_ir, &wasm_path, &wasm_opts).expect("wasm small");
    let bytes = fs::read(&wasm_art.path).expect("read wasm");
    let size_rep = parse_wasm_size(&bytes).expect("wasm size");
    let report = slime_interop::SizeReport::from_wasm("energy_lib.wasm", &size_rep);
    let outcome = evaluate_budgets(&report, &export_small.budget);
    assert!(outcome.passed, "expected budget pass: {outcome:?}");
    assert!(report.raw_bytes < 1024, "tiny physics kernel should be <1 KB, got {} B", report.raw_bytes);
    println!(
        "e2e energy_lib.wasm: {} B raw / {:?} B gzip",
        report.raw_bytes, report.gzip_bytes
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn radix_and_forwarded_mutation() {
    use slime_cranelift::{JitOptions, LiveSession};
    let src = r#"
@copy
struct State { n: i32, }
fn bump(mut st: State) {
    st.n = st.n + 0xF_f + 0b10 + 0o10
}
fn forward(mut st: State) {
    bump(mut st)
}
pub fn probe() -> i32 {
    let mut state = State { n: 1 }
    forward(mut state)
    if 0xffu32 != 255u32 || 0x80u32 != 128u32 { return -1 }
    state.n
}
"#;
    let mut mir = compile_to_mir("forward", src).expect("lower");
    verify_all(&mut mir).expect("verify");
    let mut vm = Vm::new(&mir);
    assert_eq!(vm.call_by_name("probe", vec![]), Ok(Value::I32(266)));
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
    assert_eq!(jit.call_by_name("probe", vec![]).expect("run"), Value::I32(266));
    let dir = temp_dir("forward");
    let harness = "#include <stdio.h>\nextern int probe(void);\nint main(void){printf(\"%d\\n\",probe());}";
    for opt_level in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions { target: Target::Native, opt_level, ..Default::default() };
        let ir = emit_module(&mir, &opts).expect("native");
        let bin = compile_native(&ir.llvm_ir, &dir.join("probe"), &opts, Some(harness)).expect("link");
        assert_eq!(run_native_bin(&bin.path, &[]), (0, 266));
    }
    let opts = CodegenOptions { target: Target::Wasm32, wasm_exports: vec!["probe".into()], ..Default::default() };
    let ir = emit_module(&mir, &opts).expect("wasm");
    let wasm = compile_wasm(&ir.llvm_ir, &dir.join("probe.wasm"), &opts).expect("link");
    assert_eq!(run_node_wasm(&wasm.path, "probe", &[]), (0, 266));
}

#[test]
fn observer_borrows_nested_table_and_owner_drops_once() {
    let src = r#"
@copy
struct Row { x: i32, }
struct Bag { rows: table<Row>, }
struct Outer { bag: Bag, }
fn count(b: Bag) -> usize { b.rows.len() }
fn observe(o: Outer) -> usize { count(o.bag) }
pub fn nested() -> usize {
    let mut rows = table.<Row>.with_capacity(4u32)
    let _ = rows.insert(Row { x: 42 })
    let o = Outer { bag: Bag { rows } }
    observe(o) + observe(o)
}
"#;
    let mut mir = compile_to_mir("nested", src).expect("lower");
    verify_all(&mut mir).expect("verify");
    let mut vm = Vm::new(&mir);
    assert_eq!(vm.call_by_name("nested", vec![]), Ok(Value::U64(2)));
    assert_eq!(vm.drop_count, 1);
    let opts = CodegenOptions { target: Target::Native, ..Default::default() };
    let ir = emit_module(&mir, &opts).expect("native");
    let dir = temp_dir("nested");
    let harness = "#include <stdio.h>\nextern unsigned long long nested(void);\nint main(void){printf(\"%llu\\n\",nested());}";
    let bin = compile_native(&ir.llvm_ir, &dir.join("nested"), &opts, Some(harness)).expect("link");
    assert_eq!(run_native_bin(&bin.path, &[]), (0, 2));
}

#[test]
fn checked_byte_and_unsigned_widening() {
    use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
    let src = r#"
pub fn narrow(x: i32) -> i32 {
    let n = 0xffff_ffffu32
    if n.to_i64() != 4294967295i64 { return -1 }
    let trunc = 42.75f64
    if trunc.trunc_i64() != 42i64 { return -2 }
    x.to_i64().to_u8().to_i32()
}
"#;
    let mut mir = compile_to_mir("narrow", src).expect("lower");
    verify_all(&mut mir).expect("verify");
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("JIT");
    let dir = temp_dir("narrow");
    let harness = r#"
#include <stdio.h>
#include <stdlib.h>
extern int narrow(int);
int main(int argc, char **argv) {
    if (argc != 2) return 1;
    printf("%d\n", narrow(atoi(argv[1])));
    return 0;
}
"#;
    let native = [OptLevel::O0, OptLevel::O3].map(|opt_level| {
        let opts = CodegenOptions { target: Target::Native, opt_level, ..Default::default() };
        let ir = emit_module(&mir, &opts).expect("native");
        compile_native(&ir.llvm_ir, &dir.join(format!("narrow_{opt_level:?}")), &opts, Some(harness)).expect("link")
    });
    let opts = CodegenOptions { target: Target::Wasm32, wasm_exports: vec!["narrow".into()], ..Default::default() };
    let ir = emit_module(&mir, &opts).expect("wasm");
    let wasm = compile_wasm(&ir.llvm_ir, &dir.join("narrow.wasm"), &opts).expect("link");
    for x in [-1, 0, 255, 256, i32::MAX] {
        let vm = Vm::new(&mir).call_by_name("narrow", vec![Value::I32(x)]);
        let live = jit.call_by_name("narrow", vec![Value::I32(x)]);
        let expected = if u8::try_from(x).is_ok() {
            assert_eq!(vm, Ok(Value::I32(x)));
            assert_eq!(live.expect("valid byte"), Value::I32(x));
            (0, x)
        } else {
            assert!(matches!(vm, Err(VmError::Trap { code: TrapCode::IntegerOverflow, .. })));
            assert!(matches!(live, Err(CraneliftError::Trap { code: TrapCode::IntegerOverflow, .. })));
            (TrapCode::IntegerOverflow as i32, 0)
        };
        for bin in &native {
            assert_eq!(run_native_bin(&bin.path, &[i64::from(x)]), expected);
        }
        assert_eq!(run_node_wasm(&wasm.path, "narrow", &[i64::from(x)]), expected);
    }
}

#[test]
fn checked_integer_boundaries() {
    use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
    let src = r#"
pub fn plus(x: i32, y: i32) -> i32 { x + y }
pub fn minus(x: i32, y: i32) -> i32 { x - y }
pub fn times(x: i32, y: i32) -> i32 { x * y }
pub fn quotient(x: i32, y: i32) -> i32 { x / y }
pub fn residue(x: i32, y: i32) -> i32 { x % y }
pub fn left(x: i32, y: u32) -> i32 { x << y }
pub fn right(x: i32, y: u32) -> i32 { x >> y }
"#;
    let harness = r#"
#include <stdio.h>
#include <stdlib.h>
extern int plus(int,int), minus(int,int), times(int,int), quotient(int,int), residue(int,int);
extern int left(int,unsigned), right(int,unsigned);
int main(int argc, char **argv) {
    if (argc != 4) return 1;
    int x = atoi(argv[2]), y = atoi(argv[3]), result;
    switch (atoi(argv[1])) {
        case 0: result = plus(x,y); break;
        case 1: result = minus(x,y); break;
        case 2: result = times(x,y); break;
        case 3: result = quotient(x,y); break;
        case 4: result = residue(x,y); break;
        case 5: result = left(x,y); break;
        case 6: result = right(x,y); break;
        default: return 2;
    }
    printf("%d\n", result);
    return 0;
}
"#;
    let names = ["plus", "minus", "times", "quotient", "residue", "left", "right"];
    let mut mir = compile_to_mir("edges", src).expect("lower");
    verify_all(&mut mir).expect("verify");
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
    let dir = temp_dir("edges");
    let native = [OptLevel::O0, OptLevel::O3].map(|opt_level| {
        let opts = CodegenOptions { target: Target::Native, opt_level, ..Default::default() };
        let ir = emit_module(&mir, &opts).expect("native");
        compile_native(&ir.llvm_ir, &dir.join(format!("edges_{opt_level:?}")), &opts, Some(harness)).expect("link")
    });
    let opts = CodegenOptions { target: Target::Wasm32, wasm_exports: names.map(String::from).to_vec(), ..Default::default() };
    let ir = emit_module(&mir, &opts).expect("wasm");
    let wasm = compile_wasm(&ir.llvm_ir, &dir.join("edges.wasm"), &opts).expect("link");
    let mut cases = String::new();
    for x in [i32::MIN, -46341, -1, 0, 1, 46341, i32::MAX] {
        for y in [i32::MIN, -1, 0, 1, 2, 31, 32, 46341, i32::MAX] {
            let answers = [
                x.checked_add(y), x.checked_sub(y), x.checked_mul(y), x.checked_div(y),
                x.checked_rem(y), x.checked_shl(y as u32), x.checked_shr(y as u32),
            ];
            for (op, answer) in answers.into_iter().enumerate() {
                let name = names[op];
                let expected = answer.ok_or(if y == 0 && matches!(name, "quotient" | "residue") {
                    TrapCode::DivideByZero
                } else {
                    TrapCode::IntegerOverflow
                });
                let rhs = if op >= 5 { Value::U32(y as u32) } else { Value::I32(y) };
                let args = vec![Value::I32(x), rhs];
                let vm = match Vm::new(&mir).call_by_name(name, args.clone()) {
                    Ok(Value::I32(v)) => Ok(v),
                    Err(VmError::Trap { code, .. }) => Err(code),
                    other => panic!("{other:?}"),
                };
                assert_eq!(vm, expected, "VM {name}({x},{y})");
                let live = match jit.call_by_name(name, args) {
                    Ok(Value::I32(v)) => Ok(v),
                    Err(CraneliftError::Trap { code, .. }) => Err(code),
                    other => panic!("{other:?}"),
                };
                assert_eq!(live, expected, "JIT {name}({x},{y})");
                let (code, value) = expected.map_or_else(|c| (c as i32, 0), |v| (0, v));
                for bin in &native {
                    let got = run_native_bin(&bin.path, &[op as i64, x.into(), y.into()]);
                    assert_eq!(got, (code, value), "{:?} {name}({x},{y})", bin.path);
                }
                cases.push_str(&format!("{name} {x} {y} {code} {value}\n"));
            }
        }
    }
    let script = r#"
const fs = require('fs');
const m = new WebAssembly.Module(fs.readFileSync(process.argv[1]));
for (const line of fs.readFileSync(process.argv[2],'utf8').trim().split('\n')) {
    const [name,x,y,code,value] = line.split(' ');
    const ex = new WebAssembly.Instance(m).exports;
    let result;
    try { result = ex[name](+x,+y); }
    catch (e) {
        const trap = new DataView(ex.memory.buffer).getInt32(ex.__slime_trap_code.value,true);
        if (!(e instanceof WebAssembly.RuntimeError) || !trap || trap !== +code)
            throw Error(line+' unexpected trap '+trap+' '+e);
        continue;
    }
    if (+code || result !== +value) throw Error(line+' returned '+result);
}
"#;
    let path = dir.join("cases");
    fs::write(&path, cases).expect("cases");
    assert!(Command::new("node").arg("-e").arg(script).arg(wasm.path).arg(path)
        .status().expect("node").success());
    fs::remove_dir_all(dir).expect("cleanup");
}

#[test]
fn inferred_shift_count_lowers_to_u32() {
    let src = r#"
pub fn shift(x: i64) -> i64 {
    let mut z = x << 2
    z >>= 1
    z
}
"#;
    let mut mir = compile_to_mir("shift", src).expect("lower");
    verify_all(&mut mir).expect("verify");
    assert_eq!(Vm::new(&mir).call_by_name("shift", vec![Value::I64(-5)]), Ok(Value::I64(-10)));
}

#[test]
fn alternatives_conditional_bindings_and_vector_splats() {
    use slime_cranelift::{JitOptions, LiveSession};

    let src = r#"
@no_alloc
fn width(g: u32) -> f32 {
    match g { 9u32 | 37u32 => 0.5, _ => 1.0 }
}

fn choose(i: u32) -> Option<u32> {
    if i == 0u32 { return None }
    Some(i)
}

@export("classify")
pub fn classify(i: u32) -> i32 {
    let a = vec2(width(i))
    let b = vec3(a.x)
    let c = vec4(b.y)
    if a.y != b.z || b.x != c.w { return -100 }
    if let Some(x) = choose(i) {
        if c.z == 0.5 { return 1 }
        match x { 3u32 | 5u32 | 7u32 if x != 5u32 => 2, _ => 3 }
    } else { 4 }
}
"#;
    let cases = [(0, 4), (3, 2), (5, 3), (7, 2), (9, 1), (37, 1), (38, 3)];
    let formatted = slime_syntax::format_source(src).expect("format if let");
    assert!(formatted.contains("if let Some(x) = choose(i)"));
    let mut mir = compile_to_mir("classify", &formatted).expect("compile");
    verify_all(&mut mir).expect("verify");
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
    let mut vm = Vm::new(&mir);
    let dir = temp_dir("alternatives");
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let native = emit_module(&mir, &opts).expect("native IR");
    let driver = r#"
#include <stdio.h>
#include <stdlib.h>
extern int classify(unsigned);
int main(int argc, char **argv) { printf("%d\n", classify(atoi(argv[1]))); }
"#;
    let binary = compile_native(&native.llvm_ir, &dir.join("classify"), &opts, Some(driver)).expect("native");
    let web = compile_to_mir_for_target("classify", src, BuildProfile::Release, PointerWidth::W32).expect("web");
    let opts = CodegenOptions {
        target: Target::Wasm32, opt_level: OptLevel::Oz,
        wasm_exports: vec!["classify".into()], ..Default::default()
    };
    let emitted = emit_module(&web, &opts).expect("web IR");
    let wasm = compile_wasm(&emitted.llvm_ir, &dir.join("classify.wasm"), &opts).expect("wasm");
    for (input, expected) in cases {
        let args = vec![Value::U32(input)];
        assert_eq!(vm.call_by_name("classify", args.clone()), Ok(Value::I32(expected)));
        assert_eq!(jit.call_by_name("classify", args).expect("jit call"), Value::I32(expected));
        assert_eq!(run_native_bin(&binary.path, &[input.into()]), (0, expected));
        assert_eq!(run_node_wasm(&wasm.path, "classify", &[input.into()]), (0, expected));
    }
}

#[test]
fn conditional_binding_keeps_whole_value_and_nested_payload() {
    let src = r#"
fn choose(n: u32) -> Option<u32> {
    if n == 0u32 { return None }
    Some(n)
}

@export("nested")
pub fn nested(n: u32) -> u32 {
    if let outer @ Some(x) = choose(n) {
        match outer { Some(y) if y == x => x + 1u32, _ => 99u32 }
    } else { 0u32 }
}
"#;
    check_u32_vm_and_wasm("nested", src, &[(0, 0), (3, 4)]);
}

fn check_u32_vm_and_wasm(name: &str, src: &str, cases: &[(u32, u32)]) {
    let mut mir = compile_to_mir(name, src).expect("lower");
    verify_all(&mut mir).expect("verify");
    let mut vm = Vm::new(&mir);
    let mut web = compile_to_mir_for_target(name, src, BuildProfile::Release, PointerWidth::W32).expect("web");
    verify_all(&mut web).expect("verify web");
    let opts = CodegenOptions {
        target: Target::Wasm32, opt_level: OptLevel::Oz,
        wasm_exports: vec![name.into()], ..Default::default()
    };
    let emitted = emit_module(&web, &opts).expect("web IR");
    let wasm = compile_wasm(&emitted.llvm_ir, &temp_dir(&format!("pattern_{name}")).join(format!("{name}.wasm")), &opts).expect("wasm");
    for &(input, expected) in cases {
        assert_eq!(vm.call_by_name(name, vec![Value::U32(input)]), Ok(Value::U32(expected)));
        assert_eq!(run_node_wasm(&wasm.path, name, &[input.into()]), (0, expected as i32));
    }
}

#[test]
fn generic_enum_payloads_keep_their_concrete_types() {
    let src = r#"
enum E<T> { A { x: T, y: bool }, B, C(T) }

fn number(o: E<u32>) -> u32 {
    match o { .A { x } => x, .C(x) => x, .B => 0u32 }
}
fn flag(o: E<bool>) -> u32 {
    match o { .A { x: true } => 10u32, .C(false) => 20u32, _ => 0u32 }
}
fn wrap<T>(v: T) -> E<T> { .C(v) }

@export("payload")
pub fn payload(n: u32) -> u32 {
    let a: E<u32> = E.A { y: false, x: n }
    let b: E<bool> = E.A { x: n > 0u32, y: true }
    let c: E<bool> = E.C(n > 0u32)
    let d: E<u32> = .B
    number(a) + flag(b) + flag(c) + number(d) + number(wrap(n))
}
"#;
    check_u32_vm_and_wasm("payload", src, &[(0, 20), (3, 16)]);
}

#[test]
fn mutable_range_loans_update_only_the_selected_elements() {
    let src = r#"
fn fill(mut a: [u32]) { a.fill(7u32) }
fn sum(a: [u32]) -> u32 { a[0] + a[1] }
fn pair(mut a: [u32], mut b: [u32]) { a[0] = 5u32; b[0] = 6u32 }
fn copy(b: [u32], mut a: [u32]) { a.copy_from(b) }
fn edit(mut m: [u32]) -> u32 {
    fill(mut m[1usize..3usize])
    fill(mut m[4usize..4usize])
    sum(m[1usize..3usize])
}

@export("exercise")
pub fn exercise() -> u32 {
    let mut m = [1u32, 2u32, 3u32, 4u32]
    let x = edit(mut m)
    x * 10000u32 + m[0] * 1000u32 + m[1] * 100u32 + m[2] * 10u32 + m[3]
}
@export("disjoint")
pub fn disjoint() -> u32 {
    let mut m = [1u32, 2u32, 3u32, 4u32]
    pair(mut m[0usize..=1usize], mut m[2usize..])
    copy(m[2usize..4usize], mut m[..2usize])
    m[0] * 1000u32 + m[1] * 100u32 + m[2] * 10u32 + m[3]
}
@export("owned")
pub fn owned() -> u32 {
    let mut m: Vec<u32> = Vec.new()
    m.push(1u32)
    m.push(2u32)
    m.push(3u32)
    m.push(4u32)
    fill(mut m[m.len()..m.len()])
    pair(mut m[0usize..2usize], mut m[2usize..4usize])
    copy(m[2usize..4usize], mut m[..2usize])
    m[0] * 1000u32 + m[1] * 100u32 + m[2] * 10u32 + m[3]
}
@export("bounds")
pub fn bounds(lo: usize, hi: usize) -> u32 {
    let mut m = [1u32, 2u32, 3u32, 4u32]
    fill(mut m[lo..hi])
    m[0] + m[1] + m[2] + m[3]
}
"#;
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut mir = compile_to_mir_for_target("ranges", src, BuildProfile::Release, width).expect("lower");
        verify_all(&mut mir).expect("verify");
        let mut vm = Vm::new(&mir);
        for (name, expected) in [("exercise", 141774), ("disjoint", 6464), ("owned", 6464)] {
            assert_eq!(vm.call_by_name(name, vec![]), Ok(Value::U32(expected)), "{name}");
        }
        let index = |n| if width == PointerWidth::W32 { Value::U32(n) } else { Value::U64(n.into()) };
        if width == PointerWidth::W32 {
            let opts = CodegenOptions {
                target: Target::Wasm32,
                opt_level: OptLevel::Oz,
                wasm_exports: ["exercise", "disjoint", "owned", "bounds"].map(String::from).into(),
                ..Default::default()
            };
            let ir = emit_module(&mir, &opts).expect("emit LLVM");
            let wasm = compile_wasm(&ir.llvm_ir, &temp_dir("mut_range").join("ranges.wasm"), &opts).expect("Wasm");
            assert_eq!(run_node_wasm(&wasm.path, "exercise", &[]), (0, 141774));
            assert_eq!(run_node_wasm(&wasm.path, "disjoint", &[]), (0, 6464));
            assert_eq!(run_node_wasm(&wasm.path, "owned", &[]), (0, 6464));
            assert_eq!(run_node_wasm(&wasm.path, "bounds", &[2, 2]), (0, 10));
            for args in [[2, 1], [1, 5]] {
                assert_eq!(run_node_wasm(&wasm.path, "bounds", &args), (TrapCode::OutOfBounds as i32, 0));
            }
        }
        for (lo, hi) in [(2, 1), (1, 5)] {
            assert!(matches!(vm.call_by_name("bounds", vec![index(lo), index(hi)]),
                Err(VmError::Trap { code: TrapCode::OutOfBounds, .. })));
        }
    }
}

#[test]
fn call_arguments_evaluate_once_in_source_order_before_formal_reordering() {
    let src = r#"
fn zero_index(mut x: usize) -> u32 { x = 0usize; 5u32 }
fn zero_value(mut x: u32) -> u32 { x = 0u32; 5u32 }
fn fill(mut a: [u32], n: u32) { a[0usize] = n }
fn choose(first: u32, second: u32) -> u32 { first * 10u32 + second }
fn defaulted(first: u32 = 2u32, second: u32 = 3u32) -> u32 { first * 10u32 + second }
fn first(a: [u32], n: u32) -> u32 { a[0usize] + n }
fn grow(mut v: Vec<u32>) -> u32 {
    for k in 0usize..1000usize { v.push(k.to_u32()) }
    0u32
}
@export("range_order")
pub fn range_order() -> u32 {
    let mut m = [1u32, 2u32, 3u32]
    let mut start = 1usize
    fill(n: zero_index(mut start), a: mut m[start..2usize])
    m[0usize] * 100u32 + m[1usize] * 10u32 + m[2usize]
}
@export("named_order")
pub fn named_order() -> u32 {
    let mut x = 1u32
    choose(second: zero_value(mut x), first: x)
}
@export("positional_order")
pub fn positional_order() -> u32 {
    let mut x = 1u32
    choose(x, zero_value(mut x))
}
@export("vec_named_order")
pub fn vec_named_order() -> u32 {
    let mut v: Vec<u32> = Vec.new()
    v.push(7u32)
    first(n: grow(mut v), a: v)
}
@export("default_order")
pub fn default_order() -> u32 { defaulted(second: 9u32) }
"#;
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut mir = compile_to_mir_for_target("call_order", src, BuildProfile::Release, width).expect("lower");
        verify_all(&mut mir).expect("verify");
        let mut vm = Vm::new(&mir);
        for (name, expected) in [("range_order", 523), ("named_order", 5), ("positional_order", 15), ("vec_named_order", 7), ("default_order", 29)] {
            assert_eq!(vm.call_by_name(name, vec![]), Ok(Value::U32(expected)), "{name}");
        }
        if width == PointerWidth::W32 {
            let opts = CodegenOptions {
                target: Target::Wasm32,
                opt_level: OptLevel::Oz,
                wasm_exports: ["range_order", "named_order", "positional_order", "vec_named_order", "default_order"].map(String::from).into(),
                ..Default::default()
            };
            let emitted = emit_module(&mir, &opts).expect("emit web IR");
            let wasm = compile_wasm(&emitted.llvm_ir, &temp_dir("call_order").join("call_order.wasm"), &opts)
                .expect("compile web");
            for (name, expected) in [("range_order", 523), ("named_order", 5), ("positional_order", 15), ("vec_named_order", 7), ("default_order", 29)] {
                assert_eq!(run_node_wasm(&wasm.path, name, &[]), (0, expected), "{name}");
            }
        }
    }
}

#[test]
fn open_call_order_defects_and_controls() {
    let src = r#"
struct P { x: u32 }
impl P {
    fn digits(first: u32, second: u32 = 2u32) -> u32 { first * 10u32 + second }
    fn pick<T: Copy>(first: T, second: T) -> T { second }
    fn scaled(self, k: u32 = self.x, offset: u32 = k) -> u32 { self.x * 100u32 + k * 10u32 + offset }
    fn shift(mut self, delta: u32 = self.x) -> u32 { self.x += delta; self.x }
}
fn d(a: u32, b: u32 = a) -> u32 { b }
fn chain(a: u32, b: u32 = a + 1u32, c: u32 = b * 2u32) -> u32 { a * 100u32 + b * 10u32 + c }
fn bump(mut n: u32) -> u32 { n += 1u32; n }
fn once(a: u32, b: u32 = a) -> u32 { a * 10u32 + b }
fn generic_def<T: Copy>(a: T, b: T = a) -> T { b }
fn from_mut(mut a: u32, b: u32 = a) -> u32 { a = 7u32; b }
fn from_slice(a: [u32], b: u32 = a[0usize]) -> u32 { a.len().to_u32() * 10u32 + b }
fn from_vec(a: Vec<u32>, b: u32 = a.len().to_u32()) -> u32 { a.len().to_u32() * 10u32 + b }
fn from_cb(f: fn(u32) -> u32, b: u32 = f(3u32)) -> u32 { b }
fn zero(mut x: u32) -> u32 { x = 0u32; 5u32 }
fn apply(f: fn(u32, u32) -> u32) -> u32 {
    let mut x = 3u32
    f(x, zero(mut x))
}
fn apply_two(f1: fn(u32) -> u32, f2: fn(u32) -> u32) -> u32 {
    f1(1u32) * 10u32 + f2(2u32)
}
fn take_mut_slice(mut s: [u32], f: fn(u32) -> u32) -> u32 {
    s[0usize] = 9u32
    f(1u32)
}
fn apply_inner(g: fn(u32) -> u32) -> u32 { g(4u32) }
fn capture_order(f: fn(u32) -> u32, n: u32) -> u32 { f(0u32) * 10u32 + n }
fn take_partial(a: Vec<u32>, b: Result<u32, u32>, c: Vec<u32>) -> u32 {
    match b {
        Ok(x) => a.len().to_u32() + c.len().to_u32() + x,
        Err(e) => e,
    }
}

@export("static_named")
pub fn static_named() -> u32 { P.digits(second: 2u32, first: 1u32) }
@export("static_default")
pub fn static_default() -> u32 { P.digits(1u32) }
@export("static_order")
pub fn static_order() -> u32 {
    let mut x = 1u32
    P.digits(second: zero(mut x), first: x)
}
@export("static_pos_order")
pub fn static_pos_order() -> u32 {
    let mut x = 1u32
    P.digits(x, zero(mut x))
}
@export("static_generic")
pub fn static_generic() -> u32 { P.pick(second: 12u32, first: 34u32) }
@export("instance_defaults")
pub fn instance_defaults() -> u32 {
    let p = P { x: 4u32 }
    let mut q = P { x: 3u32 }
    p.scaled() + q.shift()
}
@export("default_prev")
pub fn default_prev() -> u32 {
    let a = 99u32
    let mut n = 0u32
    let mut m = 2u32
    let mut v: Vec<u32> = Vec.new()
    v.push(6u32)
    let arr = [5u32, 6u32]
    let d1 = d(5u32)
    let d2 = chain(2u32)
    let d3 = once(bump(mut n))
    let d4 = generic_def(7u32)
    let d5 = from_mut(mut m)
    let d6 = from_slice(arr)
    let d7 = from_vec(v)
    let d8 = from_cb(|k| k + 4u32)
    d1 + d2 + d3 + n + d4 + d5 + m + d6 + d7 + d8
}
@export("callback_freeze")
pub fn callback_freeze() -> u32 { apply(|a, b| a * 10u32 + b) }
@export("callback_reordered")
pub fn callback_reordered() -> u32 {
    let c1 = 2u32
    let c2 = 5u32
    apply_two(f2: |x| x + c2, f1: |x| x + c1)
}
@export("callback_capture_order")
pub fn callback_capture_order() -> u32 {
    let mut x = 3u32
    capture_order(f: |a| a + x, n: zero(mut x))
}
@export("callback_nested")
pub fn callback_nested() -> u32 {
    let base = 2u32
    apply(|a, b| apply_inner(|y| a + b + y + base))
}
@export("independent_view_capture")
pub fn independent_view_capture() -> u32 {
    let mut m = [1u32, 2u32]
    let other = [4u32, 5u32]
    let w = other[..]
    take_mut_slice(f: |x| x + w[0usize], s: mut m[..])
}
@export("partial_trap_order")
pub fn partial_trap_order() -> u32 {
    let mut a: Vec<u32> = Vec.new()
    a.push(1u32)
    let mut c: Vec<u32> = Vec.new()
    c.push(2u32)
    take_partial(a, Err(7u32), c)
}
fn explicit_default_rec(n: u32, m: u32 = explicit_default_rec(n, 0u32)) -> u32 { m }
@export("explicit_default_rec_ok")
pub fn explicit_default_rec_ok() -> u32 { explicit_default_rec(3u32) }
@export("loop_split_mut")
pub fn loop_split_mut() -> u32 {
    let mut arr = [1u32, 2u32, 3u32, 4u32]
    let mut total = 0u32
    for i in 1usize..4usize {
        match arr.split_at_mut(i) {
            Some((mut l, mut r)) => { total += l[0usize] + r[0usize] },
            None => {}
        }
    }
    total
}
"#;
    let cases = [
        ("static_named", 12),
        ("static_default", 12),
        ("static_order", 5),
        ("static_pos_order", 15),
        ("static_generic", 12),
        ("instance_defaults", 450),
        // d1=5, d2=236, d3=11, n=1, d4=7, d5=2, m=7, d6=25, d7=11, d8=7 => 312
        ("default_prev", 312),
        ("callback_freeze", 35),
        ("callback_reordered", 37),
        ("callback_capture_order", 35),
        ("callback_nested", 14),
        ("independent_view_capture", 5),
        ("partial_trap_order", 7),
        ("explicit_default_rec_ok", 0),
        // i=1: 1+2=3, i=2: 1+3=4, i=3: 1+4=5 => 12
        ("loop_split_mut", 12),
    ];
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut mir = compile_to_mir_for_target("open_calls", src, BuildProfile::Release, width)
            .expect("lower");
        verify_all(&mut mir).expect("verify");
        let mut vm = Vm::new(&mir);
        let mut jit = slime_cranelift::LiveSession::new(mir.clone(), slime_cranelift::JitOptions::default())
            .expect("jit");
        for &(name, expected) in &cases {
            assert_eq!(vm.call_by_name(name, vec![]), Ok(Value::U32(expected)), "vm {width:?} {name}");
            assert_eq!(jit.call_by_name(name, vec![]).expect(name), Value::U32(expected), "jit {width:?} {name}");
        }
        let target = if width == PointerWidth::W32 { Target::Wasm32 } else { Target::Native };
        let exports: Vec<String> = cases.iter().map(|(n, _)| (*n).to_owned()).collect();
        let opts = CodegenOptions {
            target,
            opt_level: OptLevel::O3,
            wasm_exports: exports,
            ..Default::default()
        };
        let emitted = emit_module(&mir, &opts).expect("emit LLVM");
        if width == PointerWidth::W32 {
            let wasm = compile_wasm(&emitted.llvm_ir, &temp_dir("open_calls").join("open_calls.wasm"), &opts)
                .expect("compile web");
            for &(name, expected) in &cases {
                assert_eq!(run_node_wasm(&wasm.path, name, &[]), (0, expected as i32), "wasm {name}");
            }
        } else {
            let mut harness = String::new();
            for &(name, _) in &cases {
                harness.push_str(&format!("extern unsigned {name}(void);\n"));
            }
            harness.push_str("int main(void) {\n");
            for &(name, expected) in &cases {
                harness.push_str(&format!("  if ({name}() != {expected}u) return 1;\n"));
            }
            harness.push_str("  return 0;\n}\n");
            let bin = compile_native(&emitted.llvm_ir, &temp_dir("open_calls_nat").join("open_calls"), &opts, Some(&harness))
                .expect("compile native");
            let status = std::process::Command::new(bin.path).status().expect("run native");
            assert!(status.success(), "native open_calls failed: {status:?}");
        }
    }
}
