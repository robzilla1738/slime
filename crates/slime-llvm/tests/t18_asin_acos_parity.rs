//! T18 VM + LLVM (`-O0`, `-O3`, freestanding `wasm32`) bit-exact parity for
//! `MirIntrinsic::{FAsinF32, FAcosF32, FAsinF64, FAcosF64}`, `@fast_math` native
//! `llvm.{asin,acos}.*` emission, and zero-byte unused invariant.
//! (Cranelift JIT parity vs `slime-vm` lives in `slime-cranelift/tests/t18_asin_acos_jit.rs`.)

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_llvm::driver::{compile_native, compile_wasm};
use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    check_no_alloc, verify_module, BuildProfile, Function, MirIntrinsic, Module, Operand, Place,
    Span, Terminator, Type,
};
use slime_vm::{Value, Vm};

fn sp() -> Span {
    Span::new(0, 0, 1)
}

struct CleanDir(PathBuf);
impl Drop for CleanDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn temp_dir(label: &str) -> CleanDir {
    let d = env::temp_dir().join(format!(
        "slime_t18_asin_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |t| t.as_nanos())
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    CleanDir(d)
}

fn add_unary_intr(m: &mut Module, name: &str, ty: Type, intr: MirIntrinsic, fast: bool) -> slime_mir::FuncId {
    let mut f = Function::new(name, ty.clone(), sp());
    f.add_param("x", ty, false, sp());
    f.intrinsic = Some(intr);
    f.is_fast_math = fast;
    m.add_function(f)
}

fn add_pub_wrapper(m: &mut Module, name: &str, ty: Type, target: slime_mir::FuncId, no_alloc: bool) -> slime_mir::FuncId {
    let mut f = Function::new(name, ty.clone(), sp());
    f.is_pub = true;
    f.is_no_alloc = no_alloc;
    let x = f.add_param("x", ty.clone(), false, sp());
    let y = f.add_local("y", ty, false, sp());
    let b0 = f.add_block();
    let b1 = f.add_block();
    f.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(target),
        args: vec![Operand::copy_local(x)],
        dst: Some(Place::local(y)),
        next: b1,
        span: sp(),
    });
    f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(y), span: sp() });
    m.add_function(f)
}

#[test]
fn t18_asin_acos_four_backend_bit_exact_and_fast_math_and_zero_bytes() {
    let mut m = Module::new("t18_asin_acos");
    let i_asinf = add_unary_intr(&mut m, "i_asinf", Type::F32, MirIntrinsic::FAsinF32, false);
    let i_acosf = add_unary_intr(&mut m, "i_acosf", Type::F32, MirIntrinsic::FAcosF32, false);
    let i_asin = add_unary_intr(&mut m, "i_asin", Type::F64, MirIntrinsic::FAsinF64, false);
    let i_acos = add_unary_intr(&mut m, "i_acos", Type::F64, MirIntrinsic::FAcosF64, false);

    let w_asinf = add_pub_wrapper(&mut m, "slime_asinf", Type::F32, i_asinf, true);
    let w_acosf = add_pub_wrapper(&mut m, "slime_acosf", Type::F32, i_acosf, true);
    let w_asin = add_pub_wrapper(&mut m, "slime_asin", Type::F64, i_asin, true);
    let w_acos = add_pub_wrapper(&mut m, "slime_acos", Type::F64, i_acos, true);
    m.entry_points = vec![w_asinf, w_acosf, w_asin, w_acos];

    verify_module(&m).expect("verify module");
    check_no_alloc(&m).expect("asin/acos must be allowed in @no_alloc");

    let f32_inputs: &[f32] = &[
        0.0, -0.0, 0.25, -0.25, 0.5, -0.5, 0.70710677, -0.70710677,
        0.99999994, -0.99999994, 1.0, -1.0, 1e-38, -1e-38,
        1.5, -1.5, f32::INFINITY, f32::NEG_INFINITY, f32::NAN,
    ];
    let f64_inputs: &[f64] = &[
        0.0, -0.0, 0.25, -0.25, 0.5, -0.5, std::f64::consts::FRAC_1_SQRT_2, -std::f64::consts::FRAC_1_SQRT_2,
        0.9999999999999999, -0.9999999999999999, 1.0, -1.0, 1e-300, -1e-300,
        1.5, -1.5, f64::INFINITY, f64::NEG_INFINITY, f64::NAN,
    ];

    // 1. VM reference (Cranelift JIT parity checked in slime-cranelift/tests/t18_asin_acos_jit.rs).
    let mut vm = Vm::new(&m);

    let mut want_asinf = Vec::new();
    let mut want_acosf = Vec::new();
    for &x in f32_inputs {
        let Value::F32(vs) = vm.call_by_name("slime_asinf", vec![Value::F32(x)]).expect("vm asinf") else { panic!() };
        want_asinf.push(vs.to_bits());

        let Value::F32(vc) = vm.call_by_name("slime_acosf", vec![Value::F32(x)]).expect("vm acosf") else { panic!() };
        want_acosf.push(vc.to_bits());
    }

    let mut want_asin = Vec::new();
    let mut want_acos = Vec::new();
    for &x in f64_inputs {
        let Value::F64(vs) = vm.call_by_name("slime_asin", vec![Value::F64(x)]).expect("vm asin") else { panic!() };
        want_asin.push(vs.to_bits());

        let Value::F64(vc) = vm.call_by_name("slime_acos", vec![Value::F64(x)]).expect("vm acos") else { panic!() };
        want_acos.push(vc.to_bits());
    }

    // 2. Native LLVM -O0 and -O3 (__slime_cr_asin[f] / __slime_cr_acos[f]).
    let dir = temp_dir("parity");
    let f32_hex: Vec<String> = f32_inputs.iter().map(|v| format!("0x{:08x}u", v.to_bits())).collect();
    let f64_hex: Vec<String> = f64_inputs.iter().map(|v| format!("0x{:016x}ULL", v.to_bits())).collect();
    let want_asinf_hex: Vec<String> = want_asinf.iter().map(|b| format!("0x{b:08x}u")).collect();
    let want_acosf_hex: Vec<String> = want_acosf.iter().map(|b| format!("0x{b:08x}u")).collect();
    let want_asin_hex: Vec<String> = want_asin.iter().map(|b| format!("0x{b:016x}ULL")).collect();
    let want_acos_hex: Vec<String> = want_acos.iter().map(|b| format!("0x{b:016x}ULL")).collect();

    let harness = format!(
        r#"
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
extern float slime_asinf(float);
extern float slime_acosf(float);
extern double slime_asin(double);
extern double slime_acos(double);
static int eq_f32(float a, uint32_t want) {{
    uint32_t got; float wf; memcpy(&got, &a, 4); memcpy(&wf, &want, 4);
    if (isnan(a) && isnan(wf)) return 1;
    return got == want;
}}
static int eq_f64(double a, uint64_t want) {{
    uint64_t got; double wd; memcpy(&got, &a, 8); memcpy(&wd, &want, 8);
    if (isnan(a) && isnan(wd)) return 1;
    return got == want;
}}
int main(void) {{
    uint32_t x32[] = {{ {x32} }};
    uint32_t was[] = {{ {was} }};
    uint32_t wac[] = {{ {wac} }};
    for (int i = 0; i < {n32}; i++) {{
        float x; memcpy(&x, &x32[i], 4);
        if (!eq_f32(slime_asinf(x), was[i])) {{ fprintf(stderr, "asinf[%d]\n", i); return 1; }}
        if (!eq_f32(slime_acosf(x), wac[i])) {{ fprintf(stderr, "acosf[%d]\n", i); return 2; }}
    }}
    uint64_t x64[] = {{ {x64} }};
    uint64_t wd_as[] = {{ {wd_as} }};
    uint64_t wd_ac[] = {{ {wd_ac} }};
    for (int i = 0; i < {n64}; i++) {{
        double x; memcpy(&x, &x64[i], 8);
        if (!eq_f64(slime_asin(x), wd_as[i])) {{ fprintf(stderr, "asin[%d]\n", i); return 3; }}
        if (!eq_f64(slime_acos(x), wd_ac[i])) {{ fprintf(stderr, "acos[%d]\n", i); return 4; }}
    }}
    return 0;
}}
"#,
        x32 = f32_hex.join(","),
        was = want_asinf_hex.join(","),
        wac = want_acosf_hex.join(","),
        n32 = f32_inputs.len(),
        x64 = f64_hex.join(","),
        wd_as = want_asin_hex.join(","),
        wd_ac = want_acos_hex.join(","),
        n64 = f64_inputs.len(),
    );

    for (label, opt) in [("o0", OptLevel::O0), ("o3", OptLevel::O3)] {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level: opt,
            trap_mode: TrapMode::TrapCode,
            ..CodegenOptions::default()
        };
        let em = emit_module(&m, &opts).expect("emit native");
        assert!(em.llvm_ir.contains("call float @__slime_cr_asinf("));
        assert!(em.llvm_ir.contains("call float @__slime_cr_acosf("));
        assert!(em.llvm_ir.contains("call double @__slime_cr_asin("));
        assert!(em.llvm_ir.contains("call double @__slime_cr_acos("));
        assert!(!em.llvm_ir.contains("@llvm.asin."));
        assert!(!em.llvm_ir.contains("@llvm.acos."));
        let bin = dir.0.join(format!("bin_{label}"));
        compile_native(&em.llvm_ir, &bin, &opts, Some(&harness)).expect("compile native");
        let run = Command::new(&bin).output().expect("run native");
        assert!(run.status.success(), "native {label} failed: {}", String::from_utf8_lossy(&run.stderr));
    }

    // 3. Freestanding wasm32 executed via Node.
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        wasm_exports: vec!["slime_asinf".into(), "slime_acosf".into(), "slime_asin".into(), "slime_acos".into()],
        ..CodegenOptions::default()
    };
    let w_em = emit_module(&m, &w_opts).expect("emit wasm32");
    let w_path = dir.0.join("asin_acos.wasm");
    compile_wasm(&w_em.llvm_ir, &w_path, &w_opts).expect("compile wasm32");
    let f32_u: Vec<String> = f32_inputs.iter().map(|v| v.to_bits().to_string()).collect();
    let f64_u: Vec<String> = f64_inputs.iter().map(|v| format!("{}n", v.to_bits())).collect();
    let was_u: Vec<String> = want_asinf.iter().map(|b| b.to_string()).collect();
    let wac_u: Vec<String> = want_acosf.iter().map(|b| b.to_string()).collect();
    let wd_as_u: Vec<String> = want_asin.iter().map(|b| format!("{b}n")).collect();
    let wd_ac_u: Vec<String> = want_acos.iter().map(|b| format!("{b}n")).collect();
    let js = format!(
        r#"
const fs = require("fs");
const ab = new ArrayBuffer(8);
const dv = new DataView(ab);
const f32Bits = (v) => {{ dv.setFloat32(0, v, true); return dv.getUint32(0, true); }};
const u32ToF32 = (b) => {{ dv.setUint32(0, b, true); return dv.getFloat32(0, true); }};
const f64Bits = (v) => {{ dv.setFloat64(0, v, true); return dv.getBigUint64(0, true); }};
const u64ToF64 = (b) => {{ dv.setBigUint64(0, b, true); return dv.getFloat64(0, true); }};
WebAssembly.instantiate(fs.readFileSync({w_path:?}), {{}}).then(({{ instance }}) => {{
  const ex = instance.exports;
  const x32 = [{x32}]; const was = [{was}]; const wac = [{wac}];
  for (let i = 0; i < x32.length; i++) {{
    const x = u32ToF32(x32[i]);
    const g1 = ex.slime_asinf(x), g2 = ex.slime_acosf(x);
    if (!(Number.isNaN(g1) && Number.isNaN(u32ToF32(was[i]))) && f32Bits(g1) !== was[i]) process.exit(1);
    if (!(Number.isNaN(g2) && Number.isNaN(u32ToF32(wac[i]))) && f32Bits(g2) !== wac[i]) process.exit(2);
  }}
  const x64 = [{x64}]; const wd_as = [{wd_as}]; const wd_ac = [{wd_ac}];
  for (let i = 0; i < x64.length; i++) {{
    const x = u64ToF64(x64[i]);
    const g1 = ex.slime_asin(x), g2 = ex.slime_acos(x);
    if (!(Number.isNaN(g1) && Number.isNaN(u64ToF64(wd_as[i]))) && f64Bits(g1) !== wd_as[i]) process.exit(3);
    if (!(Number.isNaN(g2) && Number.isNaN(u64ToF64(wd_ac[i]))) && f64Bits(g2) !== wd_ac[i]) process.exit(4);
  }}
}});
"#,
        w_path = w_path.display().to_string(),
        x32 = f32_u.join(","),
        was = was_u.join(","),
        wac = wac_u.join(","),
        x64 = f64_u.join(","),
        wd_as = wd_as_u.join(","),
        wd_ac = wd_ac_u.join(","),
    );
    let node = Command::new("node").args(["-e", &js]).output().expect("node");
    assert!(node.status.success(), "node wasm failed (code {:?}): {}", node.status.code(), String::from_utf8_lossy(&node.stderr));

    // 4. @fast_math calls the linked CR helper with fast flags; LLVM has no asin/acos intrinsics.
    let mut fm = Module::new("t18_fast_math");
    let f_asinf = add_unary_intr(&mut fm, "f_asinf", Type::F32, MirIntrinsic::FAsinF32, true);
    let f_acosf = add_unary_intr(&mut fm, "f_acosf", Type::F32, MirIntrinsic::FAcosF32, true);
    let f_asin = add_unary_intr(&mut fm, "f_asin", Type::F64, MirIntrinsic::FAsinF64, true);
    let f_acos = add_unary_intr(&mut fm, "f_acos", Type::F64, MirIntrinsic::FAcosF64, true);
    let pf1 = add_pub_wrapper(&mut fm, "p_asinf", Type::F32, f_asinf, false);
    let pf2 = add_pub_wrapper(&mut fm, "p_acosf", Type::F32, f_acosf, false);
    let pf3 = add_pub_wrapper(&mut fm, "p_asin", Type::F64, f_asin, false);
    let pf4 = add_pub_wrapper(&mut fm, "p_acos", Type::F64, f_acos, false);
    fm.entry_points = vec![pf1, pf2, pf3, pf4];
    let fm_nat = emit_module(&fm, &CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, ..CodegenOptions::default() }).expect("emit fast native");
    for pat in [
        "call fast float @__slime_cr_asinf(float %p0)",
        "call fast float @__slime_cr_acosf(float %p0)",
        "call fast double @__slime_cr_asin(double %p0)",
        "call fast double @__slime_cr_acos(double %p0)",
    ] {
        assert!(fm_nat.llvm_ir.contains(pat), "missing `{pat}` in fast-math IR");
    }
    assert!(!fm_nat.llvm_ir.contains("@llvm.asin."));
    assert!(!fm_nat.llvm_ir.contains("@llvm.acos."));
    let fm_bin = dir.0.join("fast_bin");
    compile_native(
        &fm_nat.llvm_ir,
        &fm_bin,
        &CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, ..CodegenOptions::default() },
        Some("extern float p_asinf(float); extern float p_acosf(float); extern double p_asin(double); extern double p_acos(double); int main(void){return (p_asinf(0.0f)==0.0f && p_acosf(1.0f)==0.0f && p_asin(0.0)==0.0 && p_acos(1.0)==0.0)?0:1;}"),
    )
    .expect("compile fast native");
    assert!(Command::new(&fm_bin).output().expect("run fast native").status.success());

    let fm_wasm_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O2,
        wasm_exports: vec!["p_asinf".into(), "p_acosf".into(), "p_asin".into(), "p_acos".into()],
        ..CodegenOptions::default()
    };
    let fm_wasm = emit_module(&fm, &fm_wasm_opts).expect("emit fast wasm");
    assert!(!fm_wasm.llvm_ir.contains("@llvm.asin."));
    assert!(!fm_wasm.llvm_ir.contains("@llvm.acos."));
    assert!(fm_wasm.llvm_ir.contains("call fast float @__slime_cr_asinf("));
    let fm_wasm_path = dir.0.join("fast_trig.wasm");
    compile_wasm(&fm_wasm.llvm_ir, &fm_wasm_path, &fm_wasm_opts).expect("compile fast wasm");
    let fm_js = format!(
        r#"const fs=require("fs");WebAssembly.instantiate(fs.readFileSync({:?}),{{}}).then(({{instance}})=>{{const e=instance.exports;if(e.p_asinf(0)!==0||e.p_acosf(1)!==0||e.p_asin(0)!==0||e.p_acos(1)!==0)process.exit(1);}});"#,
        fm_wasm_path.display().to_string()
    );
    let fm_node = Command::new("node").args(["-e", &fm_js]).output().expect("node fast wasm");
    assert!(fm_node.status.success(), "fast wasm failed: {}", String::from_utf8_lossy(&fm_node.stderr));

    // 5. Zero-byte invariant: non-math module emits zero asin/acos symbols.
    let mut tiny = Module::new("tiny_no_math");
    let mut tf = Function::new("id", Type::I32, sp());
    tf.is_pub = true;
    let x = tf.add_param("x", Type::I32, false, sp());
    let bb = tf.add_block();
    tf.block_mut(bb).set_term(slime_mir::Terminator::Return { value: Operand::copy_local(x), span: sp() });
    tiny.entry_points = vec![tiny.add_function(tf)];
    let t_ir = emit_module(&tiny, &CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, profile: BuildProfile::Release, ..CodegenOptions::default() }).expect("emit tiny").llvm_ir;
    for forbidden in ["__slime_cr_asin", "__slime_cr_acos", "@llvm.asin.", "@llvm.acos."] {
        assert!(!t_ir.contains(forbidden), "unexpected `{forbidden}` in non-math IR");
    }
}

#[test]
fn fast_trig_helper_contract_links_and_matches_exact_bits() {
    let mut fm = Module::new("r14_fast_trig");
    let f_asinf = add_unary_intr(&mut fm, "f_asinf", Type::F32, MirIntrinsic::FAsinF32, true);
    let f_acosf = add_unary_intr(&mut fm, "f_acosf", Type::F32, MirIntrinsic::FAcosF32, true);
    let f_asin = add_unary_intr(&mut fm, "f_asin", Type::F64, MirIntrinsic::FAsinF64, true);
    let f_acos = add_unary_intr(&mut fm, "f_acos", Type::F64, MirIntrinsic::FAcosF64, true);
    let pf1 = add_pub_wrapper(&mut fm, "p_asinf", Type::F32, f_asinf, false);
    let pf2 = add_pub_wrapper(&mut fm, "p_acosf", Type::F32, f_acosf, false);
    let pf3 = add_pub_wrapper(&mut fm, "p_asin", Type::F64, f_asin, false);
    let pf4 = add_pub_wrapper(&mut fm, "p_acos", Type::F64, f_acos, false);
    fm.entry_points = vec![pf1, pf2, pf3, pf4];
    verify_module(&fm).expect("verify fast module");

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        ..CodegenOptions::default()
    };
    let fast_em = emit_module(&fm, &opts).expect("emit fast helper module");
    for pat in [
        "call fast float @__slime_cr_asinf(float %p0)",
        "call fast float @__slime_cr_acosf(float %p0)",
        "call fast double @__slime_cr_asin(double %p0)",
        "call fast double @__slime_cr_acos(double %p0)",
        "declare float @__slime_cr_asinf(float)",
        "declare float @__slime_cr_acosf(float)",
        "declare double @__slime_cr_asin(double)",
        "declare double @__slime_cr_acos(double)",
    ] {
        assert!(fast_em.llvm_ir.contains(pat), "fast IR missing `{pat}`");
    }
    assert!(!fast_em.llvm_ir.contains("@llvm.asin."));
    assert!(!fast_em.llvm_ir.contains("@llvm.acos."));

    let f32_inputs: &[f32] = &[
        0.0, -0.0, 0.25, -0.25, 0.5, -0.5, 0.70710677, -0.70710677, 0.99999994,
        -0.99999994, 1.0, -1.0, 1e-38, -1e-38, 1.5, -1.5, f32::INFINITY,
        f32::NEG_INFINITY, f32::NAN,
    ];
    let f64_inputs: &[f64] = &[
        0.0, -0.0, 0.25, -0.25, 0.5, -0.5, std::f64::consts::FRAC_1_SQRT_2,
        -std::f64::consts::FRAC_1_SQRT_2, 0.9999999999999999, -0.9999999999999999,
        1.0, -1.0, 1e-300, -1e-300, 1.5, -1.5, f64::INFINITY, f64::NEG_INFINITY,
        f64::NAN,
    ];
    let mut vm = Vm::new(&fm);
    let mut want_asinf = Vec::new();
    let mut want_acosf = Vec::new();
    for &x in f32_inputs {
        let Value::F32(v) = vm.call_by_name("p_asinf", vec![Value::F32(x)]).expect("vm asinf") else {
            panic!("expected f32");
        };
        want_asinf.push(v.to_bits());
        let Value::F32(v) = vm.call_by_name("p_acosf", vec![Value::F32(x)]).expect("vm acosf") else {
            panic!("expected f32");
        };
        want_acosf.push(v.to_bits());
    }
    let mut want_asin = Vec::new();
    let mut want_acos = Vec::new();
    for &x in f64_inputs {
        let Value::F64(v) = vm.call_by_name("p_asin", vec![Value::F64(x)]).expect("vm asin") else {
            panic!("expected f64");
        };
        want_asin.push(v.to_bits());
        let Value::F64(v) = vm.call_by_name("p_acos", vec![Value::F64(x)]).expect("vm acos") else {
            panic!("expected f64");
        };
        want_acos.push(v.to_bits());
    }

    let x32: Vec<String> = f32_inputs.iter().map(|v| format!("0x{:08x}u", v.to_bits())).collect();
    let x64: Vec<String> = f64_inputs.iter().map(|v| format!("0x{:016x}ULL", v.to_bits())).collect();
    let was32: Vec<String> = want_asinf.iter().map(|v| format!("0x{v:08x}u")).collect();
    let wac32: Vec<String> = want_acosf.iter().map(|v| format!("0x{v:08x}u")).collect();
    let was64: Vec<String> = want_asin.iter().map(|v| format!("0x{v:016x}ULL")).collect();
    let wac64: Vec<String> = want_acos.iter().map(|v| format!("0x{v:016x}ULL")).collect();
    let harness = format!(
        r#"
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
extern float p_asinf(float);
extern float p_acosf(float);
extern double p_asin(double);
extern double p_acos(double);
static int eq_f32(float a, uint32_t want) {{
    uint32_t got; float wf; memcpy(&got, &a, 4); memcpy(&wf, &want, 4);
    if (isnan(a) && isnan(wf)) return 1;
    return got == want;
}}
static int eq_f64(double a, uint64_t want) {{
    uint64_t got; double wd; memcpy(&got, &a, 8); memcpy(&wd, &want, 8);
    if (isnan(a) && isnan(wd)) return 1;
    return got == want;
}}
int main(void) {{
    uint32_t x32[] = {{ {x32} }};
    uint32_t was[] = {{ {was32} }};
    uint32_t wac[] = {{ {wac32} }};
    for (int i = 0; i < {n32}; i++) {{
        float x; memcpy(&x, &x32[i], 4);
        if (!eq_f32(p_asinf(x), was[i])) {{ fprintf(stderr, "asinf[%d]\n", i); return 1; }}
        if (!eq_f32(p_acosf(x), wac[i])) {{ fprintf(stderr, "acosf[%d]\n", i); return 2; }}
    }}
    uint64_t x64[] = {{ {x64} }};
    uint64_t was64[] = {{ {was64} }};
    uint64_t wac64[] = {{ {wac64} }};
    for (int i = 0; i < {n64}; i++) {{
        double x; memcpy(&x, &x64[i], 8);
        if (!eq_f64(p_asin(x), was64[i])) {{ fprintf(stderr, "asin[%d]\n", i); return 3; }}
        if (!eq_f64(p_acos(x), wac64[i])) {{ fprintf(stderr, "acos[%d]\n", i); return 4; }}
    }}
    return 0;
}}
"#,
        x32 = x32.join(","),
        was32 = was32.join(","),
        wac32 = wac32.join(","),
        n32 = f32_inputs.len(),
        x64 = x64.join(","),
        was64 = was64.join(","),
        wac64 = wac64.join(","),
        n64 = f64_inputs.len(),
    );

    let dir = temp_dir("helper_contract");
    let fast_bin = dir.0.join("fast_bin");
    compile_native(&fast_em.llvm_ir, &fast_bin, &opts, Some(&harness))
        .expect("compile fast helper binary");
    let run = Command::new(&fast_bin).output().expect("run fast helper binary");
    assert!(
        run.status.success(),
        "fast helper binary failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    let mut exact = fm.clone();
    for f in &mut exact.functions {
        f.is_fast_math = false;
    }
    let exact_em = emit_module(&exact, &opts).expect("emit exact twin");
    for pat in [
        "call float @__slime_cr_asinf(float %p0)",
        "call float @__slime_cr_acosf(float %p0)",
        "call double @__slime_cr_asin(double %p0)",
        "call double @__slime_cr_acos(double %p0)",
    ] {
        assert!(exact_em.llvm_ir.contains(pat), "exact twin missing `{pat}`");
    }
    assert!(!exact_em.llvm_ir.contains("call fast float @__slime_cr_"));
    let exact_bin = dir.0.join("exact_bin");
    compile_native(&exact_em.llvm_ir, &exact_bin, &opts, Some(&harness))
        .expect("compile exact twin binary");
    let run = Command::new(&exact_bin).output().expect("run exact twin binary");
    assert!(
        run.status.success(),
        "exact twin binary failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    #[cfg(not(target_os = "windows"))]
    {
        let nm = Command::new("nm").arg(&fast_bin).output().expect("nm fast binary");
        assert!(nm.status.success(), "nm fast binary failed");
        let syms = String::from_utf8_lossy(&nm.stdout);
        for required in ["__slime_cr_asinf", "__slime_cr_acosf", "__slime_cr_asin", "__slime_cr_acos"] {
            assert!(syms.contains(required), "fast binary missing helper `{required}`");
        }
        for line in syms.lines().filter(|line| line.contains(" U ")) {
            assert!(
                !line.contains("asin") && !line.contains("acos"),
                "fast trig must not leave host libm asin/acos unresolved: {line}"
            );
        }
    }

    let fast_size = fs::metadata(&fast_bin).expect("stat fast binary").len();
    let exact_size = fs::metadata(&exact_bin).expect("stat exact binary").len();
    assert!(
        fast_size <= exact_size + exact_size / 100,
        "fast trig binary grew from {exact_size} to {fast_size} bytes"
    );

    let cr_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/wasm_math/cr");
    let fast_ll = dir.0.join("fast_lld.ll");
    let harness_c = dir.0.join("harness.c");
    fs::write(&fast_ll, &fast_em.llvm_ir).expect("write fast IR");
    fs::write(&harness_c, &harness).expect("write harness");
    let ir_obj = dir.0.join("fast_lld.o");
    let ir_compile = Command::new("clang")
        .args(["-O2", "-c", "-x", "ir"])
        .arg(&fast_ll)
        .arg("-o")
        .arg(&ir_obj)
        .output()
        .expect("clang IR object");
    assert!(
        ir_compile.status.success(),
        "clang IR object failed:\n{}",
        String::from_utf8_lossy(&ir_compile.stderr)
    );
    let harness_obj = dir.0.join("harness.o");
    let harness_compile = Command::new("clang")
        .args(["-O2", "-ffp-contract=off", "-c"])
        .arg(&harness_c)
        .arg("-o")
        .arg(&harness_obj)
        .output()
        .expect("clang harness object");
    assert!(
        harness_compile.status.success(),
        "clang harness object failed:\n{}",
        String::from_utf8_lossy(&harness_compile.stderr)
    );
    let mut lld_inputs = vec![harness_obj, ir_obj.clone()];
    for src in ["slime_math_bf.c", "slime_math_f32.c", "slime_math_fma.c", "slime_math_f64.c"] {
        let obj = dir.0.join(src.replace(".c", ".o"));
        let out = Command::new("clang")
            .args(["-c", "-O3", "-I"])
            .arg(&cr_dir)
            .args([
                "-ffreestanding",
                "-fno-stack-protector",
                "-ffp-contract=off",
                "-fno-builtin",
                "-fvisibility=hidden",
            ])
            .arg(cr_dir.join(src))
            .arg("-o")
            .arg(&obj)
            .output()
            .expect("clang CR object");
        assert!(
            out.status.success(),
            "CR object {src} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        lld_inputs.push(obj);
    }
    #[cfg(target_os = "windows")]
    {
        // Win64 PE images carry no COFF symbol table, so nm on the executable
        // reports no symbols. Inspect the object files that are linked into
        // fast_lld; running it below proves the definitions were retained.
        let mut defined = String::new();
        for obj in &lld_inputs {
            let nm = Command::new("llvm-nm").arg(obj).output().expect("llvm-nm object");
            assert!(
                nm.status.success(),
                "llvm-nm object failed:\n{}",
                String::from_utf8_lossy(&nm.stderr)
            );
            defined.push_str(&String::from_utf8_lossy(&nm.stdout));
        }
        for required in ["__slime_cr_asinf", "__slime_cr_acosf", "__slime_cr_asin", "__slime_cr_acos"] {
            assert!(defined.contains(required), "fast binary inputs missing helper `{required}`");
        }
        let nm_ir = Command::new("llvm-nm").arg(&ir_obj).output().expect("llvm-nm IR object");
        assert!(nm_ir.status.success(), "llvm-nm IR object failed");
        let ir_syms = String::from_utf8_lossy(&nm_ir.stdout);
        for line in ir_syms.lines().filter(|line| line.contains(" U ")) {
            let symbol = line.split_whitespace().last().unwrap_or("");
            let bare = symbol.trim_start_matches('_');
            assert!(
                !matches!(bare, "asin" | "asinf" | "acos" | "acosf"),
                "fast trig must not leave host libm asin/acos unresolved: {line}"
            );
        }
    }
    let lld_bin = dir.0.join("fast_lld");
    let mut link_cmd = Command::new("clang");
    link_cmd.args(["-O2", "-fuse-ld=lld"]).args(&lld_inputs);
    // The CR objects keep an external sqrt reference under -fno-builtin; glibc
    // keeps it in libm, while macOS libSystem and Windows UCRT provide it.
    #[cfg(not(target_os = "windows"))]
    link_cmd.arg("-lm");
    let link = link_cmd
        .arg("-o")
        .arg(&lld_bin)
        .output()
        .expect("lld link");
    assert!(
        link.status.success(),
        "lld link failed:\n{}",
        String::from_utf8_lossy(&link.stderr)
    );
    let run = Command::new(&lld_bin).output().expect("run lld binary");
    assert!(
        run.status.success(),
        "lld-linked fast trig binary failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
}
