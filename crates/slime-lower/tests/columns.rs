//! End-to-end verification for Ticket 01: handle-free `columns<T>`, disjoint column projections,
//! two-cursor bitmask `retain_mut`, `table<T>` <-> `columns<T>` conversions, `@no_alloc`,
//! IR purity/vectorization, ASan+UBSan owned-drop leak checks, and differential fuzzing
//! across VM == Cranelift JIT == LLVM native (O0/O3) == WASM32 (O3).

use std::fs;
use std::path::Path;
use std::process::Command;

use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_lower::{compile_to_mir, verify_mir};
use slime_vm::{Value, Vm, VmError};
use slime_cranelift::CraneliftError;

fn tmp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("slime_col_test_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir temp");
    d
}

fn run_wasm_i32(wasm_path: &Path, fn_name: &str, args: &[i64]) -> Result<i32, u32> {
    let arg_str: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let script = format!(
        r#"
const fs = require("fs");
const bytes = fs.readFileSync({path:?});
(async () => {{
  const {{ instance }} = await WebAssembly.instantiate(bytes, {{}});
  const ex = instance.exports;
  try {{
    const r = ex[{fn_name:?}]({args});
    console.log("OK:" + (r | 0));
  }} catch (e) {{
    if (ex.__slime_trap_code) {{
      const code = new DataView(ex.memory.buffer).getUint32(ex.__slime_trap_code.value, true);
      console.log("TRAP:" + code);
    }} else {{
      console.log("TRAP:0");
    }}
  }}
}})();
"#,
        path = wasm_path.to_str().expect("utf8 wasm path"),
        args = arg_str.join(", "),
    );
    let out = Command::new("node").arg("-e").arg(script).output().expect("node");
    assert!(
        out.status.success(),
        "node failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if let Some(v) = s.strip_prefix("OK:") {
        Ok(v.parse::<i32>().expect("i32"))
    } else if let Some(c) = s.strip_prefix("TRAP:") {
        Err(c.parse::<u32>().expect("u32"))
    } else {
        panic!("unexpected node output: {s}");
    }
}

fn run_native_i32(ir: &str, opts: &CodegenOptions, harness_c: &str, exe: &Path) -> Result<i32, i32> {
    compile_native(ir, exe, opts, Some(harness_c)).expect("compile_native");
    let out = Command::new(exe).output().expect("run native");
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse::<i32>()
            .expect("i32 stdout"))
    } else {
        Err(out.status.code().unwrap_or(-1))
    }
}

fn assert_all_backends_match(src: &str, fn_name: &str, args: &[Value], c_call: &str, tag: &str) {
    let mut m = compile_to_mir(tag, src).unwrap_or_else(|ds| panic!("lower {tag} failed:\n{ds:?}"));
    verify_mir(&mut m).unwrap_or_else(|ds| panic!("verify_mir {tag} failed:\n{ds:?}"));

    let mut vm = Vm::new(&m);
    let vm_res = vm.call_by_name(fn_name, args.to_vec());

    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit compile");
    let jit_res = jit.call_by_name(fn_name, args.to_vec());

    let dir = tmp_dir(tag);
    let harness = format!(
        "#include <stdio.h>\n#include <stdint.h>\nextern int32_t {fn_name}();\nint main(void) {{ printf(\"%d\\n\", {c_call}); return 0; }}\n"
    );
    let opts_o0 = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let opts_o3 = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let opts_wasm = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        wasm_exports: vec![fn_name.into()],
        ..Default::default()
    };
    let ir_nat = emit_module(&m, &opts_o3).expect("emit native IR");
    let nat_o0 = run_native_i32(&ir_nat.llvm_ir, &opts_o0, &harness, &dir.join("o0"));
    let nat_o3 = run_native_i32(&ir_nat.llvm_ir, &opts_o3, &harness, &dir.join("o3"));

    let ir_wasm = emit_module(&m, &opts_wasm).expect("emit wasm IR");
    let wasm_path = dir.join("mod.wasm");
    compile_wasm(&ir_wasm.llvm_ir, &wasm_path, &opts_wasm).expect("compile_wasm");
    let wasm_args: Vec<i64> = args
        .iter()
        .map(|v| match v {
            Value::I32(x) => i64::from(*x),
            Value::U32(x) => i64::from(*x),
            other => panic!("unsupported arg {other:?}"),
        })
        .collect();
    let wasm_res = run_wasm_i32(&wasm_path, fn_name, &wasm_args);
    let _ = fs::remove_dir_all(&dir);

    match (vm_res, jit_res, nat_o0, nat_o3, wasm_res) {
        (Ok(Value::I32(v)), Ok(Value::I32(j)), Ok(n0), Ok(n3), Ok(w)) => {
            assert!(
                v == j && v == n0 && v == n3 && v == w,
                "{tag}: backend mismatch VM={v} Cranelift={j} LLVM-O0={n0} LLVM-O3={n3} WASM32={w}"
            );
        }
        (Err(VmError::Trap { code: vc, .. }), Err(CraneliftError::Trap { code: jc, .. }), Err(n0), Err(n3), Err(w)) => {
            assert_eq!(vc, jc, "{tag}: VM vs Cranelift trap mismatch");
            let vc = vc as u32;
            assert_eq!(100 + vc as i32, n0, "{tag}: VM vs LLVM-O0 trap mismatch");
            assert_eq!(100 + vc as i32, n3, "{tag}: VM vs LLVM-O3 trap mismatch");
            assert_eq!(vc, w, "{tag}: VM vs WASM32 trap mismatch");
        }
        other => panic!("{tag}: backend outcome mismatch: {other:?}"),
    }
}

#[test]
fn enforces_no_alloc_at_mir_for_columns_ops() {
    let allowed = r#"
@copy
struct P { x: f32, life: f32 }
@no_alloc
pub fn ok(mut c: columns<P>) -> i32 {
    c.retain_mut(|mut p| {
        p.x = p.x + 1.0
        p.life > 0.0
    })
    match c.try_push(P { x: 0.0, life: 1.0 }) {
        .Ok(_) => 1i32,
        .Err(_) => 0i32,
    }
}
"#;
    let mut m = compile_to_mir("col_no_alloc_ok", allowed).expect("lower ok");
    assert!(verify_mir(&mut m).is_ok(), "expected @no_alloc ok");

    for bad in [
        "let _ = columns.<P>.new()",
        "let _ = columns.<P>.with_capacity(4u32)",
        "c.push(P { x: 0.0, life: 1.0 })",
        "c.reserve(4u32)",
        "let _ = c.into_table()",
    ] {
        let src = format!(
            "@copy\nstruct P {{ x: f32, life: f32 }}\n@no_alloc\npub fn bad(mut c: columns<P>) {{ {bad} }}"
        );
        let mut m = compile_to_mir("col_no_alloc_bad", &src).expect("lower bad");
        let err = verify_mir(&mut m);
        assert!(err.is_err(), "expected @no_alloc rejection for `{bad}`");
    }
}

#[test]
fn five_backend_parity_copy_ops_projections_retain_and_conversions() {
    // Isolate projection flush & retain interaction in Cranelift.
    let proj_src = r#"
@copy
struct Particle { pos: vec2, vel: vec2, life: f32 }
fn integrate(mut pv: columns<Particle, pos>, vv: columns<Particle, vel>, dt: f32) {
    let n = pv.len()
    for i in 0usize..n { pv.pos[i] = pv.pos[i] + vv.vel[i] * dt }
}
fn damp(mut vv: columns<Particle, vel>, factor: f32) {
    let n = vv.len()
    for i in 0usize..n { vv.vel[i] = vv.vel[i] * factor }
}
pub fn run_proj() -> i32 {
    let mut c = columns.<Particle>.with_capacity(4u32)
    c.push(Particle { pos: vec2(1.0, 2.0), vel: vec2(2.0, 4.0), life: 3.0 })
    c.push(Particle { pos: vec2(5.0, 6.0), vel: vec2(-1.0, 2.0), life: 1.0 })
    integrate(mut c.project(pos), c.project(vel), 0.5)
    damp(mut c.project(vel), 0.5)
    let p0 = c[0u32]
    let p1 = c[1u32]
    (p0.pos.x * 16.0).trunc_i32()
        .wrapping_add((p0.vel.y * 16.0).trunc_i32().wrapping_mul(31))
        .wrapping_add((p1.pos.x * 16.0).trunc_i32().wrapping_mul(97))
        .wrapping_add((p1.vel.y * 16.0).trunc_i32().wrapping_mul(257))
}
"#;
    assert_all_backends_match(proj_src, "run_proj", &[], "run_proj()", "col_proj_iso");

    let src = r#"
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
    life: f32,
}

fn integrate(mut pv: columns<Particle, pos>, vv: columns<Particle, vel>, dt: f32) {
    let n = pv.len()
    for i in 0usize..n {
        pv.pos[i] = pv.pos[i] + vv.vel[i] * dt
    }
}

fn damp(mut vv: columns<Particle, vel>, factor: f32) {
    let n = vv.len()
    for i in 0usize..n {
        vv.vel[i] = vv.vel[i] * factor
    }
}

fn checksum(mut cols: columns<Particle>) -> i32 {
    let mut h = cols.len().to_i32()
    for p in cols {
        h = h.wrapping_mul(31).wrapping_add((p.pos.x * 16.0).trunc_i32())
        h = h.wrapping_mul(31).wrapping_add((p.pos.y * 16.0).trunc_i32())
        h = h.wrapping_mul(31).wrapping_add((p.vel.x * 16.0).trunc_i32())
        h = h.wrapping_mul(31).wrapping_add((p.vel.y * 16.0).trunc_i32())
        h = h.wrapping_mul(31).wrapping_add((p.life * 16.0).trunc_i32())
    }
    h
}

pub fn run_all() -> i32 {
    let mut c = columns.<Particle>.with_capacity(4u32)
    let mut acc = 0i32
    if c.is_empty() { acc = acc.wrapping_add(1) }
    for i in 0u32..4u32 {
        let ok = match c.try_push(Particle {
            pos: vec2(i.to_f32(), (i * 2u32).to_f32()),
            vel: vec2(1.0, -0.5),
            life: (i + 1u32).to_f32(),
        }) {
            .Ok(_) => 1i32,
            .Err(_) => 0i32,
        }
        acc = acc.wrapping_mul(3).wrapping_add(ok)
    }
    // Capacity is 4, so 5th try_push must return Err.
    let overflow_ok = match c.try_push(Particle { pos: vec2(9.0, 9.0), vel: vec2(0.0, 0.0), life: 9.0 }) {
        .Ok(_) => 0i32,
        .Err(_) => 1i32,
    }
    acc = acc.wrapping_mul(3).wrapping_add(overflow_ok)
    c.reserve(6u32)
    c.push(Particle { pos: vec2(10.0, 20.0), vel: vec2(2.0, 4.0), life: 0.25 })
    c[1u32] = Particle { pos: vec2(3.0, 6.0), vel: vec2(0.5, 0.5), life: 5.0 }
    let popped = c.pop().unwrap()
    acc = acc.wrapping_mul(31).wrapping_add((popped.pos.x * 16.0).trunc_i32())
    let rem = c.remove(1u32).unwrap()
    acc = acc.wrapping_mul(31).wrapping_add((rem.pos.y * 16.0).trunc_i32())
    let sw = c.swap_remove(0u32).unwrap()
    acc = acc.wrapping_mul(31).wrapping_add((sw.life * 16.0).trunc_i32())
    for i in 0u32..80u32 {
        c.push(Particle {
            pos: vec2(i.to_f32(), (i * 3u32).to_f32()),
            vel: vec2(0.25, -0.25),
            life: if i % 3u32 == 0u32 { 0.0 } else { 2.0 },
        })
    }
    integrate(mut c.project(pos), c.project(vel), 0.5)
    damp(mut c.project(vel), 0.75)
    let dt = 0.5
    c.retain_mut(|mut p| {
        p.pos = p.pos + p.vel * dt
        p.life = p.life - dt
        p.life > 0.0
    })
    acc = acc.wrapping_mul(31).wrapping_add(checksum(mut c))
    // Round-trip columns -> table -> columns preserving dense order and live handles.
    let mut t = c.into_table()
    let mut seen_t = 0i32
    for h, _ in t {
        let p = t.get(h).unwrap()
        seen_t = seen_t.wrapping_mul(31).wrapping_add((p.pos.x * 16.0).trunc_i32())
        seen_t = seen_t.wrapping_mul(31).wrapping_add((p.pos.y * 16.0).trunc_i32())
    }
    acc = acc.wrapping_mul(31).wrapping_add(seen_t)
    let mut c2 = t.into_columns()
    acc = acc.wrapping_mul(31).wrapping_add(checksum(mut c2))
    c2.clear()
    acc.wrapping_mul(31).wrapping_add(c2.len().to_i32())
}
"#;
    assert_all_backends_match(src, "run_all", &[], "run_all()", "col_parity_all");
}

#[test]
fn five_backend_parity_retain_edge_lengths_and_patterns() {
    let src = r#"
@copy
struct Row {
    x: i32,
    y: i32,
    keep: i32,
}

fn run_case(n: u32, mode: u32) -> i32 {
    let mut c = columns.<Row>.with_capacity(n)
    for i in 0u32..n {
        let keep = if mode == 0u32 {
            1i32 // all alive
        } else if mode == 1u32 {
            0i32 // all dead
        } else if mode == 2u32 {
            if (i & 1u32) == 0u32 { 1i32 } else { 0i32 } // alternating
        } else if mode == 3u32 {
            if i < n / 2u32 { 1i32 } else { 0i32 } // alive prefix then dead
        } else if mode == 4u32 {
            if i == 63u32 || i == 64u32 || i == 0u32 { 0i32 } else { 1i32 } // chunk boundary holes
        } else if mode == 6u32 {
            if (i & 1u32) != 0u32 { 1i32 } else { 0i32 }
        } else if mode == 7u32 {
            if i < 64u32 || (i >= 128u32 && (i & 1u32) == 0u32) { 1i32 } else { 0i32 }
        } else {
            if ((i.wrapping_mul(2654435761u32) >> 24u32) & 3u32) == 0u32 { 0i32 } else { 1i32 }
        }
        c.push(Row { x: i.to_i32(), y: (i * 2u32).to_i32(), keep: keep })
    }
    let add = 7i32
    c.retain_mut(|mut r| {
        r.x = r.x.wrapping_add(add)
        r.keep != 0i32
    })
    let mut h = c.len().to_i32()
    for r in c {
        h = h.wrapping_mul(31).wrapping_add(r.x)
        h = h.wrapping_mul(31).wrapping_add(r.y)
    }
    h
}

pub fn run_matrix() -> i32 {
    let mut h = 0i32
    let lens = [0u32, 1u32, 2u32, 63u32, 64u32, 65u32, 127u32, 128u32, 300u32]
    for i in 0usize..9usize {
        for mode in 0u32..8u32 {
            h = h.wrapping_mul(131).wrapping_add(run_case(lens[i], mode))
        }
    }
    h
}
"#;
    assert_all_backends_match(src, "run_matrix", &[], "run_matrix()", "col_retain_matrix");
}

#[test]
fn five_backend_parity_oob_traps_and_option_bounds() {
    for (tag, body) in [
        ("col_trap_get", "let _ = c.get(2u32)"),
        ("col_trap_set", "c.set(2u32, 9i32)"),
    ] {
        let src = format!(
            "pub fn run() -> i32 {{ let mut c = columns.<i32>.with_capacity(2u32); c.push(1i32); {body}; c.len().to_i32() }}"
        );
        assert_all_backends_match(&src, "run", &[], "run()", tag);
    }
    let opt_src = r#"
pub fn run() -> i32 {
    let mut c = columns.<i32>.with_capacity(2u32)
    c.push(1i32)
    let mut h = 0i32
    match c.remove(5u32) { .None => { h = h + 1 }, .Some(_) => {} }
    match c.swap_remove(5u32) { .None => { h = h + 2 }, .Some(_) => {} }
    let _ = c.pop()
    match c.pop() { .None => { h = h + 4 }, .Some(_) => {} }
    h
}
"#;
    assert_all_backends_match(opt_src, "run", &[], "run()", "col_opt_oob");
}

#[test]
fn llvm_ir_purity_no_table_overhead_and_vectorizable_retain_mut() {
    let src = r#"
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
    life: f32,
}

pub fn filter(n: u32) -> i32 {
    let mut c = columns.<Particle>.with_capacity(n)
    for i in 0u32..n {
        c.push(Particle {
            pos: vec2(i.to_f32(), 1.0),
            vel: vec2(0.5, -0.25),
            life: if (i & 1u32) == 0u32 { 2.0 } else { 0.05 },
        })
    }
    let dt = 0.25
    c.retain_mut(|mut p| {
        p.pos = p.pos + p.vel * dt
        p.life = p.life - dt
        p.life > 0.0
    })
    c.len().to_i32()
}
"#;
    let m = compile_to_mir("pure_cols", src).expect("lower pure_cols");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit IR");
    let ir = &emitted.llvm_ir;

    assert!(!emitted.uses_tables, "pure columns module must not enable tables");
    assert!(ir.contains("%slime.Columns"), "expected %slime.Columns");
    assert!(!ir.contains("%slime.Table"), "pure columns IR must not mention %slime.Table");
    assert!(!ir.contains("%slots"), "pure columns IR must not contain slot map");
    assert!(!ir.contains("%d2s"), "pure columns IR must not contain reverse index");
    assert!(!ir.contains("%fl "), "pure columns IR must not contain free list");
    assert!(ir.contains("ptr noalias %c0"), "expected noalias column parameters");
    assert!(ir.contains("!tbaa"), "expected disjoint TBAA metadata");
    // Check the requested target independently of the host running this test.
    for (triple, target, opt_level, packed) in [
        ("arm64-apple-darwin", Target::Native, OptLevel::O3, true),
        ("aarch64-unknown-linux-gnu", Target::Native, OptLevel::O3, true),
        ("aarch64_be-unknown-linux-gnu", Target::Native, OptLevel::O3, false),
        ("arm64-apple-darwin", Target::Native, OptLevel::Oz, false),
        ("arm64-apple-darwin", Target::Wasm32, OptLevel::O3, false),
        ("x86_64-unknown-linux-gnu", Target::Native, OptLevel::O3, false),
    ] {
        let cross = CodegenOptions {
            native_triple: triple.into(), target, opt_level, ..Default::default()
        };
        let code = emit_module(&m, &cross).expect("cross-target column IR").llvm_ir;
        for marker in [
            "call <16 x i8> @llvm.aarch64.neon.addp.v16i8",
            "llvm.loop.vectorize.width",
            "alternating_copy:",
            "select i1 %alt_even",
        ] {
            assert_eq!(code.contains(marker), packed, "{triple} {target:?} {opt_level:?}: {marker}");
        }
    }

    let dir = tmp_dir("opt_vec");
    let ll = dir.join("in.ll");
    let opt_ll = dir.join("opt.ll");
    fs::write(&ll, ir).expect("write ir");
    // The Windows LLVM distribution omits `opt.exe`; clang's -O3 pipeline
    // produces the same optimized IR and is available on every platform.
    let out = Command::new("clang")
        .args(["-O3", "-S", "-emit-llvm", "-x", "ir", "-Wno-override-module"])
        .arg(&ll)
        .arg("-o")
        .arg(&opt_ll)
        .output()
        .expect("run clang -O3");
    assert!(out.status.success(), "clang -O3 failed: {}", String::from_utf8_lossy(&out.stderr));
    let opt_ir = fs::read_to_string(&opt_ll).expect("read optimized ir");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        opt_ir.contains("vector.body") || opt_ir.contains("<4 x float>") || opt_ir.contains("<2 x float>"),
        "expected LLVM -O3 to vectorize columns.retain_mut eval loop"
    );
}

#[test]
fn owned_columns_raii_drop_asan_ubsan_zero_leaks() {
    let src = r#"
struct OwnedRow {
    tag: i32,
    items: columns<i32>,
    aux: table<i32>,
}

fn make_row(tag: i32) -> OwnedRow {
    let mut items = columns.<i32>.with_capacity(4u32)
    items.push(tag)
    items.push(tag + 1i32)
    let mut aux = table.<i32>.with_capacity(2u32)
    let _ = aux.insert(tag * 10i32)
    OwnedRow { tag: tag, items: items, aux: aux }
}

pub fn exercise() -> i32 {
    let mut rows = columns.<OwnedRow>.with_capacity(8u32)
    for i in 0i32..12i32 {
        rows.push(make_row(i))
    }
    // Overwrite drops old OwnedRow (both nested columns & nested table).
    rows.set(2i32.to_u32(), make_row(200i32))
    rows[3u32] = make_row(300i32)
    // Pop, remove, swap_remove (both captured and discarded).
    let popped = rows.pop().unwrap()
    let mut acc = popped.tag.wrapping_add(popped.items.len().to_i32())
    let _ = rows.remove(1u32)
    let _ = rows.swap_remove(0u32)
    // retain_mut drops odd rows immediately (`try_push` is @no_alloc-safe).
    rows.retain_mut(|mut r| {
        let _ = r.items.try_push(99i32)
        (r.tag & 1i32) == 0i32
    })
    acc = acc.wrapping_add(rows.len().to_i32())
    // Round-trip into_table -> into_columns -> clear -> scope exit drop.
    let tbl = rows.into_table()
    let mut rows2 = tbl.into_columns()
    acc = acc.wrapping_add(rows2.len().to_i32())
    rows2.clear()
    rows2.push(make_row(777i32))
    acc
}
"#;
    let mut m = compile_to_mir("owned_cols_asan", src).unwrap_or_else(|ds| panic!("{ds:?}"));
    verify_mir(&mut m).unwrap_or_else(|ds| panic!("verify_mir owned_cols failed:\n{ds:?}"));
    let mut vm = Vm::new(&m);
    let vm_res = vm.call_by_name("exercise", vec![]).expect("vm owned_cols");
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit compile");
    let jit_res = jit.call_by_name("exercise", vec![]).expect("jit owned_cols");
    assert_eq!(vm_res, jit_res, "owned columns VM vs Cranelift mismatch");
    let Value::I32(expected) = vm_res else {
        panic!("expected i32, got {vm_res:?}");
    };

    // Emit native LLVM IR and replace malloc/free via a counting C shim + ASan+UBSan.
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit owned IR");
    let dir = tmp_dir("asan_owned");
    let ll_path = dir.join("owned.ll");
    let shim_path = dir.join("shim.c");
    let exe = dir.join("owned_asan");
    // Redirect @__slime_alloc / @__slime_free? Wait: intercept libc calloc/malloc/free via shim hooks
    // or rewrite calls in the IR copy for exact live-allocation accounting.
    let instrumented_ir = emitted
        .llvm_ir
        .replace("@malloc(", "@slime_test_malloc(")
        .replace("@free(", "@slime_test_free(")
        .replace("@calloc(", "@slime_test_calloc(")
        .replace("@realloc(", "@slime_test_realloc(");
    fs::write(&ll_path, instrumented_ir).expect("write ir");
    let shim_c = r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int64_t g_live_allocs = 0;
static int64_t g_total_allocs = 0;

void __slime_trap(int32_t code) { _Exit(100 + code); }

void *slime_test_malloc(size_t n) {
    void *p = malloc(n);
    if (p) { g_live_allocs++; g_total_allocs++; }
    return p;
}
void *slime_test_calloc(size_t c, size_t n) {
    void *p = calloc(c, n);
    if (p) { g_live_allocs++; g_total_allocs++; }
    return p;
}
void *slime_test_realloc(void *old, size_t n) {
    void *p = realloc(old, n);
    if (!old && p) { g_live_allocs++; g_total_allocs++; }
    return p;
}
void slime_test_free(void *p) {
    if (p) { g_live_allocs--; free(p); }
}

extern int32_t exercise(void);
int main(void) {
    int32_t r = exercise();
    printf("%d:%lld:%lld\n", r, (long long)g_total_allocs, (long long)g_live_allocs);
    return g_live_allocs == 0 ? 0 : 2;
}
"#;
    fs::write(&shim_path, shim_c).expect("write shim");
    let mut build = Command::new("clang");
    // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
    // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); run the same allocation-counting
    // harness uninstrumented on Windows so the non-ASan leak assertions execute.
    build.args(["-O1", "-g"]);
    #[cfg(not(target_os = "windows"))]
    build.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
    build
        .args(["-x", "ir"])
        .arg(&ll_path)
        .args(["-x", "c"])
        .arg(&shim_path)
        .arg("-o")
        .arg(&exe);
    #[cfg(not(target_os = "windows"))]
    build.arg("-lm");
    let build = build.output().expect("clang asan");
    assert!(
        build.status.success(),
        "clang ASan+UBSan build failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let mut run_cmd = Command::new(&exe);
    let asan_opts = if cfg!(target_os = "linux") {
        "detect_leaks=1:halt_on_error=1"
    } else {
        "halt_on_error=1"
    };
    run_cmd.env("ASAN_OPTIONS", asan_opts);
    run_cmd.env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1");
    let run = run_cmd.output().expect("run asan exe");
    let _ = fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&run.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&run.stderr).to_string();
    assert!(
        run.status.success(),
        "ASan+UBSan owned columns run failed ({:?}):\nstdout: {stdout}\nstderr: {stderr}",
        run.status
    );
    let parts: Vec<&str> = stdout.split(':').collect();
    assert_eq!(parts[0].parse::<i32>().expect("result i32"), expected);
    assert!(parts[1].parse::<i64>().expect("alloc count") > 0, "expected real allocations");
    assert_eq!(parts[2].parse::<i64>().expect("live count"), 0, "expected 0 live allocations (0 leaks)");
}

#[test]
#[ignore = "benchmark runner; invoke explicitly with -- --ignored --nocapture"]
fn w2_columns_bench_emit_and_run() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let src_path = root.join("bench/v03/slime/w2_columns_filter.slime");
    let rust_path = root.join("bench/v03/rust/v03_benches.rs");
    let driver_path = root.join("bench/v03/w2_columns_bench.c");
    let src = fs::read_to_string(&src_path).expect("read w2_columns_filter.slime");
    let mut m = compile_to_mir("w2_columns_filter", &src).unwrap_or_else(|ds| panic!("{ds:?}"));
    verify_mir(&mut m).unwrap_or_else(|ds| panic!("verify_mir w2_columns failed:\n{ds:?}"));

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit w2_columns IR");
    let dir = tmp_dir("w2_bench");
    let ll_path = dir.join("w2_columns.ll");
    let rust_lib = dir.join("libv03_benches.a");
    let exe = dir.join("w2_columns_bench");
    fs::write(&ll_path, &emitted.llvm_ir).expect("write ll");

    let rustc = Command::new("rustc")
        .args(["--crate-type=staticlib", "-C", "opt-level=3", "-C", "overflow-checks=on", "-o"])
        .arg(&rust_lib)
        .arg(&rust_path)
        .output()
        .expect("invoke rustc");
    assert!(rustc.status.success(), "rustc failed:\n{}", String::from_utf8_lossy(&rustc.stderr));

    let mut clang = Command::new("clang");
    clang
        .args(["-O3", "-fno-fast-math", "-ffp-contract=off", "-x", "ir"])
        .arg(&ll_path)
        .args(["-x", "c"])
        .arg(&driver_path)
        .args(["-x", "none"])
        .arg(&rust_lib);
    if !cfg!(windows) {
        clang.arg("-lm");
    }
    let clang = clang.arg("-o").arg(&exe).output().expect("invoke clang");
    assert!(clang.status.success(), "clang failed:\n{}", String::from_utf8_lossy(&clang.stderr));

    let run = Command::new(&exe).args(["50000", "424242", "15"]).output().expect("run bench");
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    println!("{stdout}");
    if !stderr.is_empty() {
        eprintln!("{stderr}");
    }
    if std::env::var_os("KEEP_W2_IR").is_some() {
        eprintln!("kept W2 artifacts in {}", dir.display());
    } else {
        let _ = fs::remove_dir_all(&dir);
    }
    assert!(run.status.success(), "w2_columns_bench failed: {:?}", run.status);
}

#[test]
fn differential_fuzz_columns_ops_four_backends() {
    let src = r#"
@copy
struct Item {
    a: i32,
    b: f32,
    c: u32,
}

fn next_rng(s: u32) -> u32 {
    let mut x = s
    x = x ^ x.wrapping_shl(13u32)
    x = x ^ x.wrapping_shr(17u32)
    x = x ^ x.wrapping_shl(5u32)
    x
}

fn fold_items(mut cols: columns<Item>) -> i32 {
    let mut h = cols.len().to_i32()
    for it in cols {
        h = h.wrapping_mul(31).wrapping_add(it.a)
        h = h.wrapping_mul(31).wrapping_add((it.b * 4.0).trunc_i32())
        h = h.wrapping_mul(31).wrapping_add(it.c.to_i32())
    }
    h
}

pub fn fuzz_seed(seed: u32, steps: u32) -> i32 {
    let mut rng = if seed == 0u32 { 1u32 } else { seed }
    let mut c = columns.<Item>.with_capacity(8u32)
    let mut acc = 0i32
    for _ in 0u32..steps {
        rng = next_rng(rng)
        let op = rng % 10u32
        if op <= 2u32 {
            let it = Item {
                a: (rng & 1023u32).to_i32(),
                b: (rng & 31u32).to_f32() * 0.25,
                c: rng & 255u32,
            }
            if op == 2u32 {
                let _ = c.try_push(it)
            } else {
                c.push(it)
            }
        } else if op == 3u32 && !c.is_empty() {
            let idx = (rng >> 8u32) % c.len().to_u32()
            c.set(idx, Item { a: (rng & 511u32).to_i32(), b: 1.5, c: idx })
        } else if op == 4u32 && !c.is_empty() {
            let v = c.pop().unwrap()
            acc = acc.wrapping_mul(17).wrapping_add(v.a)
        } else if op == 5u32 && !c.is_empty() {
            let idx = (rng >> 8u32) % c.len().to_u32()
            let v = c.remove(idx).unwrap()
            acc = acc.wrapping_mul(17).wrapping_add(v.c.to_i32())
        } else if op == 6u32 && !c.is_empty() {
            let idx = (rng >> 8u32) % c.len().to_u32()
            let v = c.swap_remove(idx).unwrap()
            acc = acc.wrapping_mul(17).wrapping_add((v.b * 4.0).trunc_i32())
        } else if op == 7u32 {
            let k = rng & 3u32
            c.retain_mut(|mut it| {
                it.a = it.a.wrapping_add(k.to_i32())
                (it.c & 3u32) != k
            })
        } else if op == 8u32 {
            let t = c.into_table()
            c = t.into_columns()
        } else if op == 9u32 && c.len() > 24usize {
            c.clear()
        }
        acc = acc.wrapping_mul(3).wrapping_add(c.len().to_i32())
    }
    acc.wrapping_mul(31).wrapping_add(fold_items(mut c))
}
"#;
    let seeds = [1u32, 7u32, 42u32, 1337u32, 99991u32, 0xCAFE_BABEu32];
    for seed in seeds {
        assert_all_backends_match(
            src,
            "fuzz_seed",
            &[Value::U32(seed), Value::U32(120)],
            &format!("fuzz_seed({seed}u, 120u)"),
            &format!("col_fuzz_{seed}"),
        );
    }
}

#[test]
fn five_backend_vector_lanes_survive_growth_removal_and_reuse() {
    let src = r#"
@copy
struct Pose {
    id: i32,
    position: vec3,
    uv: vec2,
    tint: vec4,
}

fn pose(i: i32) -> Pose {
    let x = i.to_f32()
    Pose { id: i, position: vec3(x, x+1.0, x+2.0),
        uv: vec2(x+3.0, x+4.0), tint: vec4(x+5.0, x+6.0, x+7.0, x+8.0) }
}

@export
pub fn run_poses() -> i32 {
    let mut poses = columns.<Pose>.with_capacity(1u32)
    let _ = poses.try_push(pose(10))
    poses.push(pose(20))
    poses.reserve(10u32)
    poses.push(pose(30))
    poses.push(pose(40))
    let first = poses.remove(1u32).unwrap()
    let second = poses.swap_remove(0u32).unwrap()
    assert first.position.z == 22.0 && second.uv.y == 14.0
    let _ = poses.try_push(pose(50))
    for mut p in poses {
        p.position = p.position + vec3(1.0, 2.0, 3.0)
    }
    let mut result = 0i32
    for p in poses {
        let x = p.id.to_f32()
        assert p.position.x == x+1.0 && p.position.y == x+3.0 && p.position.z == x+5.0
        assert p.uv.x == x+3.0 && p.uv.y == x+4.0
        assert p.tint.x == x+5.0 && p.tint.y == x+6.0 && p.tint.z == x+7.0 && p.tint.w == x+8.0
        result = result * 100 + p.id
    }
    assert result == 403050
    result
}
"#;
    let mut m = compile_to_mir("poses", src).expect("compile poses");
    verify_mir(&mut m).expect("verify poses");
    let result = Vm::new(&m).call_by_name("run_poses", Vec::new()).expect("pose result");
    assert_eq!(result, Value::I32(403050));
    assert_all_backends_match(src, "run_poses", &[], "run_poses()", "col_lane_growth");
}
