//! Ticket T09 differential parity (VM, Cranelift `--jit-verify`, native LLVM `-O0` ASan/UBSan & `-O3`,
//! freestanding `wasm32`), const-generic arithmetic, reflection negative diagnostics, and the 3
//! frontend hooks (`runtime_active`, `@fast_math`/`@on_cancel`, `sign`/`asin`/`acos`/`exp2`/`refract`).

use std::process::Command;

use slime_check::{check_module_for_target, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{
    compile_to_gpu, lower_to_mir_with_profile, verify_mir, BuildProfile,
};
use slime_syntax::{parse, parse_with_edition, Edition};
use slime_vm::{Value, Vm};

const WIRE_SRC: &str = include_str!("../../../std/wire.slime");
const SERDE_SRC: &str = include_str!("../../../std/serde.slime");

const T09_EXTRA_SRC: &str = r#"
@copy
struct Inner {
    k: i32,
}

@copy
enum Kind {
    Empty,
    One(i32),
    Pair { a: i32, b: i32 },
}

struct MetaRec {
    @copy
    id: i32,
    inner: Inner,
    kind: Kind,
    opt: Option<i32>,
    label: String,
}

@copy
struct PairRec {
    ok: bool,
    id: u32,
    delta: i32,
    seq: u64,
    offset: i64,
}

fn reflect_fields_and_mutate() -> i32 {
    let mut rec = MetaRec {
        id: 10i32,
        inner: Inner { k: 3i32 },
        kind: Kind.One(7i32),
        opt: Some(5i32),
        label: String.from("hi"),
    }
    let mut score = 0i32
    comptime for f in MetaRec.fields {
        score += f.index.to_i32() + f.name.len().to_i32()
        if f.has_attr("copy") { score += 100i32 }
        if f.is_copy { score += 1i32 }
        if f.is_struct { score += 10i32 }
        if f.is_enum { score += 20i32 }
        if f.is_option { score += 40i32 }
        if f.name == "id" {
            let cur: i32 = rec.(f)
            rec.(f) = cur + 5i32
        }
    }
    score + rec.id
}

fn reflect_variants() -> i32 {
    let mut acc = 0i32
    comptime for v in Kind.variants {
        acc += v.index.to_i32() * 10i32 + v.field_count.to_i32() + v.name.len().to_i32()
    }
    acc
}

fn bump_array<const N: usize>(xs: [i32; N]) -> [i32; N + 1] {
    let mut out = [0i32; N + 1]
    let mut i = 0usize
    while i < N {
        out[i] = xs[i]
        i += 1usize
    }
    out[N] = 99i32
    out
}

fn double_array<const N: usize>(xs: [i32; N]) -> [i32; N * 2] {
    let mut out = [0i32; N * 2]
    let mut i = 0usize
    while i < N {
        out[i] = xs[i]
        out[i + N] = xs[i] * 2i32
        i += 1usize
    }
    out
}

pub fn check_reflection_and_const_generics() -> i32 {
    let f = reflect_fields_and_mutate()
    let v = reflect_variants()
    let a = bump_array([1i32, 2i32, 3i32])
    let b = double_array([4i32, 5i32])
    f + v + a[0usize] + a[3usize] + b[2usize] + b[3usize]
}

pub fn check_wire_edges() -> u64 {
    let mut buf = [0u8; 64]
    let mut zero = PairRec { ok: false, id: 0u32, delta: 0i32, seq: 0u64, offset: 0i64 }
    let edge_offsets = [0i64, -1i64, 1i64, -9223372036854775808i64, 9223372036854775807i64]
    let edge_seqs = [0u64, 127u64, 128u64, 16384u64, 18446744073709551615u64]
    let mut acc = 0u64
    let mut i = 0usize
    while i < 5usize {
        let s = PairRec {
            ok: (i & 1usize) == 0usize,
            id: i.to_u32() * 1000u32,
            delta: if (i & 1usize) == 0usize { -2147483648i32 } else { 2147483647i32 },
            seq: edge_seqs[i],
            offset: edge_offsets[i],
        }
        let Ok(n) = wire_encode_struct(mut buf, s) else { return 0u64 }
        let Ok(d) = wire_decode_struct(buf[0usize..n], mut zero) else { return 0u64 }
        if !struct_eq(s, d) { return 0u64 }
        acc = acc.wrapping_add(n.to_u64()).wrapping_add(struct_hash(d) & 255u64)
        i += 1usize
    }
    acc
}

pub fn run_wire_roundtrips(iters: u32) -> u64 {
    let mut buf = [0u8; 64]
    let mut zero = PairRec { ok: false, id: 0u32, delta: 0i32, seq: 0u64, offset: 0i64 }
    let mut x = 0x9E3779B97F4A7C15u64
    let mut checksum = 0u64
    let mut i = 0u32
    while i < iters {
        x = x.wrapping_mul(6364136223846793005u64).wrapping_add(1442695040888963407u64)
        let id = ((x >> 32u32) & 0xFFFF_FFFFu64).to_u32()
        let delta_u = (x & 0xFFFFu64).to_i32() - 32768i32
        let offset = if (i & 1u32) == 0u32 {
            0i64.wrapping_sub((x & 0x7FFF_FFFF_FFFFu64).to_i64())
        } else {
            (x & 0x7FFF_FFFF_FFFFu64).to_i64()
        }
        let s = PairRec {
            ok: (i & 1u32) == 0u32,
            id: id,
            delta: delta_u,
            seq: x,
            offset: offset,
        }
        let Ok(n) = wire_encode_struct(mut buf, s) else { return 0u64 }
        let Ok(d) = wire_decode_struct(buf[0usize..n], mut zero) else { return 0u64 }
        if d.ok != s.ok || d.id != s.id || d.delta != s.delta || d.seq != s.seq || d.offset != s.offset {
            return 0u64
        }
        checksum = checksum.wrapping_add(n.to_u64()).wrapping_add(d.seq & 15u64)
        i += 1u32
    }
    checksum
}

struct JsonEdgeRow {
    ok: bool,
    id: i32,
    count: u32,
    big: u64,
    offset: i64,
    label: String,
}

pub fn check_json_roundtrips(iters: u32) -> u64 {
    let mut checksum = 0u64
    let mut i = 0u32
    while i < iters {
        let neg = if (i & 1u32) == 0u32 { -1i32 } else { 1i32 }
        let off = if i == 0u32 {
            -9223372036854775808i64
        } else if i == 1u32 {
            9223372036854775807i64
        } else {
            i.to_i64() * neg.to_i64()
        }
        let row = JsonEdgeRow {
            ok: (i & 1u32) == 0u32,
            id: i.to_i32() * neg,
            count: i * 3u32,
            big: i.to_u64() * 17u64,
            offset: off,
            label: String.from("item"),
        }
        let encoded = json_encode_struct(row)
        let mut empty = JsonEdgeRow {
            ok: false,
            id: 0i32,
            count: 0u32,
            big: 0u64,
            offset: 0i64,
            label: String.from(""),
        }
        let Ok(_) = json_decode_struct(encoded.as_str(), mut empty) else { return 0u64 }
        if !struct_eq(row, empty) {
            return 0u64
        }
        checksum = checksum.wrapping_add(encoded.len().to_u64())
        i += 1u32
    }
    checksum
}

pub fn check_t22b_math_intrinsics() -> i32 {
    let s1 = sign(-4.5f32)
    let s2 = sign(0.0f32)
    let s3 = sign(7.25f32)
    let a = asin(0.5f32)
    let c = acos(0.5f32)
    let e = exp2(3.0f32)
    let r = refract(vec3(0.0f32, -1.0f32, 0.0f32), vec3(0.0f32, 1.0f32, 0.0f32), 0.75f32)
    let ok_s = if s1 == -1.0f32 && s2 == 0.0f32 && s3 == 1.0f32 { 1i32 } else { 0i32 }
    let ok_ac = if (a + c - 1.5707964f32) > -0.01f32 && (a + c - 1.5707964f32) < 0.01f32 { 10i32 } else { 0i32 }
    let ok_e = if (e - 8.0f32) > -0.01f32 && (e - 8.0f32) < 0.01f32 { 100i32 } else { 0i32 }
    let ok_r = if (r.y + 1.0f32) > -0.01f32 && (r.y + 1.0f32) < 0.01f32 { 1000i32 } else { 0i32 }
    ok_s + ok_ac + ok_e + ok_r
}
"#;

fn combined_src() -> String {
    format!("{WIRE_SRC}\n{SERDE_SRC}\n{T09_EXTRA_SRC}\n")
}

fn compile_for_width(src: &str, width: PointerWidth) -> slime_mir::Module {
    let parsed = parse_with_edition(FileId(0), src, Edition::V04);
    assert!(!parsed.diagnostics.has_errors(), "parse: {:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "hir: {:?}", hir.diagnostics);
    let check = check_module_for_target(&hir, width);
    assert!(!check.diagnostics.has_errors(), "check: {:?}", check.diagnostics);
    let mut mir = lower_to_mir_with_profile("t09_parity", &hir, &check, BuildProfile::Release)
        .unwrap_or_else(|d| panic!("lower: {d:?}"));
    verify_mir(&mut mir).unwrap_or_else(|d| panic!("mir: {d:?}"));
    mir
}

fn error_codes(src: &str) -> Vec<String> {
    let parsed = parse(FileId(0), src);
    let hir = lower_module(ModuleId(0), &parsed.module);
    let check = check_module_for_target(&hir, PointerWidth::W64);
    let lower_errs = lower_to_mir_with_profile("neg", &hir, &check, BuildProfile::Dev)
        .err()
        .unwrap_or_default();
    parsed
        .diagnostics
        .as_slice()
        .iter()
        .chain(hir.diagnostics.as_slice().iter())
        .chain(check.diagnostics.as_slice().iter())
        .chain(lower_errs.iter())
        .filter_map(|d| d.code.as_ref().map(|c| c.as_str().to_owned()))
        .collect()
}

#[test]
fn t09_four_backend_parity_and_1m_wire_json_roundtrips() {
    let src = combined_src();
    let mir64 = compile_for_width(&src, PointerWidth::W64);
    let mir32 = compile_for_width(&src, PointerWidth::W32);

    // 1. VM: full reflection, const generics, edges, math intrinsics, and deterministic round-trip batch.
    let mut vm = Vm::new(&mir64);
    let Value::I32(refl_ok) = vm
        .call_by_name("check_reflection_and_const_generics", vec![])
        .expect("vm refl")
    else {
        panic!("expected i32");
    };
    assert_eq!(refl_ok, 381);

    let Value::U64(edge_ok) = vm.call_by_name("check_wire_edges", vec![]).expect("vm wire edges") else {
        panic!("expected u64");
    };
    assert_ne!(edge_ok, 0);

    let Value::U64(wire_256) = vm
        .call_by_name("run_wire_roundtrips", vec![Value::U32(256)])
        .expect("vm wire 256")
    else {
        panic!("expected u64");
    };
    assert_ne!(wire_256, 0);

    let Value::U64(json_64) = vm
        .call_by_name("check_json_roundtrips", vec![Value::U32(64)])
        .expect("vm json 64")
    else {
        panic!("expected u64");
    };
    assert_ne!(json_64, 0);

    let Value::I32(math_ok) = vm
        .call_by_name("check_t22b_math_intrinsics", vec![])
        .expect("vm math")
    else {
        panic!("expected i32");
    };
    assert_eq!(math_ok, 1111, "all 5 T22b math intrinsics must match");

    // 2. Cranelift JIT (`--jit-verify`) + unverified fast JIT for 1,000,000 binary wire round-trips.
    let mut session = LiveSession::new(
        mir64.clone(),
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..Default::default()
        },
    )
    .expect("cranelift compile");
    assert_eq!(
        session.call_by_name("check_reflection_and_const_generics", vec![]).expect("jit refl"),
        Value::I32(refl_ok)
    );
    assert_eq!(
        session.call_by_name("check_wire_edges", vec![]).expect("jit wire edges"),
        Value::U64(edge_ok)
    );
    assert_eq!(
        session.call_by_name("run_wire_roundtrips", vec![Value::U32(256)]).expect("jit wire 256"),
        Value::U64(wire_256)
    );
    assert_eq!(
        session.call_by_name("check_json_roundtrips", vec![Value::U32(64)]).expect("jit json 64"),
        Value::U64(json_64)
    );
    assert_eq!(
        session.call_by_name("check_t22b_math_intrinsics", vec![]).expect("jit math"),
        Value::I32(math_ok)
    );
    let mut fast_jit = LiveSession::new(
        mir64.clone(),
        JitOptions::default(),
    )
    .expect("cranelift fast compile");
    let Value::U64(wire_1m) = fast_jit
        .call_by_name("run_wire_roundtrips", vec![Value::U32(1_000_000)])
        .expect("jit wire 1m")
    else {
        panic!("expected u64");
    };
    assert_ne!(wire_1m, 0);

    // 3. Native LLVM (-O0 + ASan/UBSan and -O3 with full 1,000,000 wire + JSON batch).
    let harness = format!(
        r#"
        #include <stdint.h>
        #include <stdio.h>
        extern int32_t check_reflection_and_const_generics(void);
        extern uint64_t check_wire_edges(void);
        extern uint64_t run_wire_roundtrips(uint32_t iters);
        extern uint64_t check_json_roundtrips(uint32_t iters);
        extern int32_t check_t22b_math_intrinsics(void);
        int main(void) {{
            if (check_reflection_and_const_generics() != {refl_ok}) return 1;
            if (check_wire_edges() != {edge_ok}ULL) return 2;
            if (run_wire_roundtrips(256u) != {wire_256}ULL) return 3;
            if (check_json_roundtrips(64u) != {json_64}ULL) return 4;
            if (check_t22b_math_intrinsics() != {math_ok}) return 5;
            if (run_wire_roundtrips(1000000u) != {wire_1m}ULL) return 6;
            return 0;
        }}
        "#
    );
    for opt in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level: opt,
            ..Default::default()
        };
        let ir = emit_module(&mir64, &opts).expect("emit native LLVM");
        if opt == OptLevel::O0 {
            let san_dir = std::env::temp_dir().join(format!("slime_t09_asan_{}", std::process::id()));
            std::fs::create_dir_all(&san_dir).expect("mkdir asan");
            let ll = san_dir.join("mod.ll");
            let main_c = san_dir.join("main.c");
            let san_bin = san_dir.join("bin");
            std::fs::write(&ll, &ir.llvm_ir).expect("write ll");
            let san_harness = format!(
                "#include <math.h>\n{}\nfloat __slime_cr_atan2f(float y, float x) {{ return atan2f(y, x); }}\nfloat __slime_cr_powf(float a, float b) {{ return powf(a, b); }}\nfloat __slime_cr_asinf(float x) {{ return asinf(x); }}\nfloat __slime_cr_acosf(float x) {{ return acosf(x); }}\n{harness}", include_str!("sanitizer_trap.h")
            );
            std::fs::write(&main_c, san_harness).expect("write main.c");
            let mut build = Command::new("clang");
            // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
            // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); run the same harness
            // uninstrumented on Windows so the parity assertions still execute.
            build.args(["-O1", "-g", "-Wno-override-module"]);
            #[cfg(not(target_os = "windows"))]
            build.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
            build.arg(&ll).arg(&main_c);
            if !cfg!(windows) {
                build.arg("-lm");
            }
            let build = build.arg("-o").arg(&san_bin).output().expect("clang asan");
            assert!(
                build.status.success(),
                "clang ASan build failed:\n{}",
                String::from_utf8_lossy(&build.stderr)
            );
            let san_run = Command::new(&san_bin)
                .env("ASAN_OPTIONS", "halt_on_error=1")
                .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
                .output()
                .expect("run asan");
            let _ = std::fs::remove_dir_all(&san_dir);
            assert!(
                san_run.status.success(),
                "ASan/UBSan failed: status={:?} stderr={}",
                san_run.status,
                String::from_utf8_lossy(&san_run.stderr)
            );
        }
        let out_path = std::env::temp_dir().join(format!("slime_t09_native_{}_{opt:?}", std::process::id()));
        let bin = compile_native(&ir.llvm_ir, &out_path, &opts, Some(&harness)).expect("compile native LLVM");
        let run = Command::new(&bin.path).output().expect("run native");
        let _ = std::fs::remove_file(&bin.path);
        assert!(
            run.status.success(),
            "native {opt:?} failed: status={:?} stderr={}",
            run.status,
            String::from_utf8_lossy(&run.stderr)
        );
    }

    // 4. Freestanding wasm32 executed via Node.js (incl. 1,000,000 wire round-trips).
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        ..Default::default()
    };
    let w_ir = emit_module(&mir32, &w_opts).expect("emit wasm LLVM");
    let w_dir = std::env::temp_dir().join(format!("slime_t09_wasm_{}", std::process::id()));
    std::fs::create_dir_all(&w_dir).expect("mkdir wasm");
    let w_path = w_dir.join("t09.wasm");
    let wasm = compile_wasm(&w_ir.llvm_ir, &w_path, &w_opts).expect("compile wasm");
    let mjs = format!(
        r#"
        import fs from 'node:fs';
        const bytes = fs.readFileSync({:?});
        const {{ instance }} = await WebAssembly.instantiate(bytes, {{
            env: {{
                __slime_trap(code) {{ throw new Error('trap:' + code); }},
                __slime_cr_atan2f(y, x) {{ return Math.fround(Math.atan2(y, x)); }},
                __slime_cr_powf(a, b) {{ return Math.fround(Math.pow(a, b)); }},
            }}
        }});
        if (instance.exports.check_reflection_and_const_generics() !== {refl_ok}) process.exit(1);
        if (instance.exports.check_wire_edges() !== {edge_ok}n) process.exit(2);
        if (instance.exports.run_wire_roundtrips(256) !== {wire_256}n) process.exit(3);
        if (instance.exports.check_json_roundtrips(64) !== {json_64}n) process.exit(4);
        if (instance.exports.check_t22b_math_intrinsics() !== {math_ok}) process.exit(5);
        if (instance.exports.run_wire_roundtrips(1000000) !== {wire_1m}n) process.exit(6);
        "#,
        wasm.path.to_string_lossy()
    );
    let mjs_path = w_dir.join("check.mjs");
    std::fs::write(&mjs_path, mjs).expect("write mjs");
    let node = Command::new("node").arg(&mjs_path).output().expect("node");
    let _ = std::fs::remove_dir_all(&w_dir);
    assert!(
        node.status.success(),
        "wasm32 run failed: status={:?} stderr={}",
        node.status,
        String::from_utf8_lossy(&node.stderr)
    );
}

#[test]
fn t09_negative_reflection_and_const_generic_diagnostics() {
    let cases = [
        (
            "non-struct .fields",
            "enum E { A }\nfn f() { comptime for x in E.fields { let _ = x.name } }",
            "E0313",
        ),
        (
            "non-enum .variants",
            "struct S { a: i32 }\nfn f() { comptime for v in S.variants { let _ = v.name } }",
            "E0313",
        ),
        (
            "const generic overflow",
            "fn bad<const N: usize>() -> [i32; N + 1] { [0i32; N + 1] }\nfn main() { let _ = bad::<18446744073709551615usize>() }",
            "E0320",
        ),
        (
            "const generic underflow",
            "fn bad<const N: usize>() -> [i32; N - 1] { [0i32; N - 1] }\nfn main() { let _ = bad::<0usize>() }",
            "E0320",
        ),
        (
            "const generic div0",
            "fn bad<const N: usize>() -> [i32; N / 0] { [0i32; N / 0] }\nfn main() { let _ = bad::<4usize>() }",
            "E0320",
        ),
        (
            "const generic overflow in param type position",
            "fn take<const N: usize>(xs: [i32; N + 1]) -> i32 { xs[0usize] }\nfn main() { let _ = take::<18446744073709551615usize>([0i32; 0]) }",
            "E0320",
        ),
    ];
    for (label, src, want) in cases {
        if want.is_empty() {
            continue;
        }
        let codes = error_codes(src);
        assert!(
            codes.iter().any(|c| c == want),
            "{label}: expected {want}, got {codes:?}\nsrc:\n{src}"
        );
    }

    // Actual descriptor escape (returning `f` from comptime loop via binding or calling unsupported op).
    let escape_src = "struct S { a: i32 }\nfn f() { comptime for x in S.fields { let y = x; let _ = y } }";
    let escape_codes = error_codes(escape_src);
    assert!(
        escape_codes.iter().any(|c| c == "E0313"),
        "descriptor escape must reject with E0313, got {escape_codes:?}"
    );

    // Fuel limit (> 1024 reflected fields across nested calls in one lowering).
    let mut big = String::from("struct Big {\n");
    for i in 0..1030 {
        big.push_str(&format!("    f{i}: i32,\n"));
    }
    big.push_str("}\nfn blow() { comptime for f in Big.fields { let _ = f.index } }\n");
    let fuel_codes = error_codes(&big);
    assert!(
        fuel_codes.iter().any(|c| c == "E0313"),
        "fuel limit must reject with E0313, got {fuel_codes:?}"
    );
}

#[test]
fn t09_frontend_hooks_caps_attrs_and_wgsl_math() {
    // 1. All 6 host capabilities (`Clock`, `Fs`, `Net`, `Random`, `Env`, `Args`) are runtime_active.
    let caps_src = r#"
fn use_all() uses { Clock, Fs, Net, Random, Env, Args } {
    let _ = Clock.now_ms()
    let _ = Random.next_u64()
    let _ = Env.get("PATH")
    let _ = Args.get(0usize)
    let _ = Fs.read("a.txt")
    let _ = Net.get("http://example.invalid")
}
fn main() uses { Clock, Fs, Net, Random, Env, Args } {
    use_all()
}
"#;
    let parsed = parse(FileId(0), caps_src);
    let hir = lower_module(ModuleId(0), &parsed.module);
    let check = check_module_for_target(&hir, PointerWidth::W64);
    let e0315: Vec<_> = check
        .diagnostics
        .as_slice()
        .iter()
        .filter(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0315"))
        .collect();
    assert!(e0315.is_empty(), "expected all 6 host caps active, got {e0315:?}");

    // 2. `@fast_math` and `@on_cancel` parse cleanly without args and reject args.
    let attrs_ok = "@fast_math\nfn fast(x: f32) -> f32 { x * x }\n@on_cancel\nfn cleanup() {}\n";
    let parsed_ok = parse(FileId(0), attrs_ok);
    let hir_ok = lower_module(ModuleId(0), &parsed_ok.module);
    assert!(!hir_ok.diagnostics.has_errors(), "attrs ok: {:?}", hir_ok.diagnostics);
    assert!(hir_ok.fns.values().any(|f| f.attrs.is_fast_math));
    assert!(hir_ok.fns.values().any(|f| f.attrs.is_on_cancel));

    let attrs_bad = "@fast_math(1)\nfn fast(x: f32) -> f32 { x }\n@on_cancel(1)\nfn cleanup() {}\n";
    let parsed_bad = parse(FileId(0), attrs_bad);
    let hir_bad = lower_module(ModuleId(0), &parsed_bad.module);
    assert!(hir_bad.diagnostics.has_errors(), "attrs with args must fail");

    // 3. All 5 T22b math intrinsics lower to GPU WGSL IR cleanly.
    let gpu_src = r#"
@gpu(fragment)
pub fn math_kernel(@location(0) x: f32, @location(1) n: vec3) -> @location(0) vec4 {
    let s = sign(x)
    let a = asin(0.25f32)
    let c = acos(0.25f32)
    let e = exp2(2.0f32)
    let r = refract(vec3(0.0f32, -1.0f32, 0.0f32), n, 0.75f32)
    vec4(s + a, c, e, r.y)
}
"#;
    let gpu = compile_to_gpu("t22b_math", gpu_src).expect("compile_to_gpu");
    let dumped = format!("{gpu:?}");
    for sym in ["Sign", "Asin", "Acos", "Exp2", "Refract"] {
        assert!(dumped.contains(sym), "GPU IR missing {sym}: {dumped}");
    }
}
