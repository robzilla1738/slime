//! Wave 2E W03 end-to-end `forks(start, n) |mut world, i| { ... }` tests.

use slime_cranelift::{JitOptions, LiveSession};
use slime_diagnostics::FileId;
use slime_syntax::Edition;
use slime_vm::{NullCapabilities, Value, Vm};

fn compile_mir(src: &str) -> Result<slime_mir::Module, String> {
    let parsed = slime_syntax::parse_with_edition(FileId(0), src, Edition::V05);
    if parsed.diagnostics.has_errors() {
        return Err(format!("parse: {:?}", parsed.diagnostics));
    }
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    if hir.diagnostics.has_errors() {
        return Err(format!("hir: {:?}", hir.diagnostics));
    }
    let check = slime_check::check_module(&hir);
    if check.diagnostics.has_errors() {
        return Err(format!("check: {:?}", check.diagnostics));
    }
    slime_lower::lower_to_mir("w03_forks", &hir, &check).map_err(|d| format!("lower: {d:?}"))
}

#[test]
fn forks_expression_runs_isolated_deterministic_copies_on_vm_and_jit() {
    let src = r#"
@copy
pub struct World {
    pos: f32,
    vel: f32,
}

fn step_world(mut w: World, ticks: u64) -> f32 {
    let mut t: u64 = 0u64
    while t < ticks {
        w.pos = w.pos + w.vel
        t = t + 1u64
    }
    w.pos
}

pub fn run_sum(n: u64) -> f32 {
    let start = World { pos: 1.0f32, vel: 0.0f32 }
    let runs = forks(start, n) |mut world, i| {
        world.vel = 0.5f32 * i.to_f32()
        step_world(mut world, 4u64)
    }
    let mut acc: f32 = 0.0f32
    for r in runs {
        acc = acc + r
    }
    acc + start.pos + start.vel
}

pub fn run_unit_body(n: u64) -> f32 {
    let start = World { pos: 2.0f32, vel: 1.0f32 }
    let worlds = forks(start, n) |mut world, i| {
        world.vel = world.vel + i.to_f32()
        world.pos = world.pos + world.vel
    }
    let mut total: f32 = 0.0f32
    for w in worlds {
        total = total + w.pos
    }
    total
}

pub fn run_signed_count(n: i32) -> i32 {
    let runs = forks(10i32, n) |mut w, i| {
        w = w + i.to_i32()
        w
    }
    let mut s: i32 = 0
    for v in runs {
        s = s + v
    }
    s
}
"#;
    let mir = compile_mir(src).expect("forks source must compile");
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("create JIT");
    let mut vm = Vm::new(&mir);
    let fid = |name: &str| mir.func_by_name(name).expect(name).id;

    // For i in 0..4: pos = 1.0 + 4 * (0.5 * i) = 1.0 + 2*i -> [1, 3, 5, 7], sum = 16; + start (1 + 0) = 17.0
    let vm_sum = vm
        .call(fid("run_sum"), vec![Value::U64(4)], &mut NullCapabilities, None)
        .expect("vm run_sum");
    let jit_sum = jit
        .call(fid("run_sum"), vec![Value::U64(4)], &mut NullCapabilities)
        .expect("jit run_sum");
    assert_eq!(vm_sum, Value::F32(17.0));
    assert_eq!(jit_sum, Value::F32(17.0));

    // Unit body returns Vec<World>: for i in 0..3 -> vel=[1,2,3], pos=[3,4,5], sum=12.0
    let vm_u = vm
        .call(fid("run_unit_body"), vec![Value::U64(3)], &mut NullCapabilities, None)
        .expect("vm run_unit_body");
    let jit_u = jit
        .call(fid("run_unit_body"), vec![Value::U64(3)], &mut NullCapabilities)
        .expect("jit run_unit_body");
    assert_eq!(vm_u, Value::F32(12.0));
    assert_eq!(jit_u, Value::F32(12.0));

    // Negative signed count must trap fail-closed at runtime.
    assert!(vm
        .call(fid("run_signed_count"), vec![Value::I32(-1)], &mut NullCapabilities, None)
        .is_err());
    assert!(jit
        .call(fid("run_signed_count"), vec![Value::I32(-1)], &mut NullCapabilities)
        .is_err());
}

#[test]
fn forks_rejects_host_effects_and_non_copy_snapshots() {
    let eff = r#"
pub fn bad() -> u64 uses { Console } {
    let runs = forks(0u64, 3u64) |mut w, i| {
        println("{i}")
        w + i
    }
    runs.len()
}
"#;
    assert!(compile_mir(eff).is_err(), "forks body calling Console must be rejected");

    let non_copy = r#"
pub fn bad() -> u64 {
    let s: String = "hello"
    let runs = forks(s, 2u64) |mut w, i| {
        w
    }
    runs.len()
}
"#;
    assert!(
        compile_mir(non_copy).is_err(),
        "forks snapshot with non-Copy type must be rejected"
    );
}
