//! L04 lowering parity & bloat tests: static dispatch (zero vtable / zero alloc),
//! direct-vs-indirect call dispatch reporting, generic body sharing ON vs OFF
//! (>= 30% smaller with identical output across VM/JIT/native/Wasm32), `@specialize`,
//! signed/unsigned sharing soundness, and const-generic arithmetic/defaults parity.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{
    compile_source_for_target, lower_to_mir_with_sharing, verify_mir, BuildProfile,
    CallDispatchKind, CopyReason,
};
use slime_mir::MirIntrinsic;
use slime_vm::{Value, Vm};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_tmp(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_l04_{label}_{}_{nanos}_{seq}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn compile_with_sharing(
    src: &str,
    width: PointerWidth,
    share: bool,
) -> (slime_mir::Module, slime_lower::SizeLedger, slime_lower::DispatchReport) {
    let (hir, check) = compile_source_for_target(src, width).expect("frontend check");
    let (mut mir, ledger, dispatch) =
        lower_to_mir_with_sharing("l04_test", &hir, &check, BuildProfile::Dev, share)
            .expect("lower");
    verify_mir(&mut mir).expect("verify");
    (mir, ledger, dispatch)
}

fn run_native_i32(mir: &slime_mir::Module, opt: OptLevel) -> (i32, usize) {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: opt,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit native");
    let ir_len = emitted.llvm_ir.len();
    let renamed = emitted
        .llvm_ir
        .replace("define i32 @main(", "define i32 @__slime_user_main(");
    let harness = "#include <stdio.h>\nextern int __slime_user_main(void);\nint main(void) { printf(\"%d\", __slime_user_main()); return 0; }\n";
    let dir = unique_tmp("native");
    let bin = dir.join("t");
    compile_native(&renamed, &bin, &opts, Some(harness)).expect("compile native");
    let out = Command::new(&bin).output().expect("exec native");
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "native failed: {}", String::from_utf8_lossy(&out.stderr));
    (
        String::from_utf8_lossy(&out.stdout).trim().parse().expect("i32"),
        ir_len,
    )
}

fn run_wasm_i32(mir: &slime_mir::Module) -> (i32, usize) {
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        wasm_exports: vec!["main".to_owned()],
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit wasm");
    let dir = unique_tmp("wasm");
    let wasm = dir.join("t.wasm");
    compile_wasm(&emitted.llvm_ir, &wasm, &opts).expect("compile wasm");
    let wasm_len = fs::metadata(&wasm).expect("stat").len() as usize;
    let out = Command::new("node")
        .args([
            "-e",
            "const fs=require('fs');const b=fs.readFileSync(process.argv[1]);\
             WebAssembly.instantiate(b).then(r=>console.log(r.instance.exports.main()));",
        ])
        .arg(&wasm)
        .output()
        .expect("exec node");
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "wasm failed: {}", String::from_utf8_lossy(&out.stderr));
    (
        String::from_utf8_lossy(&out.stdout).trim().parse().expect("i32"),
        wasm_len,
    )
}

#[test]
fn static_trait_loop_has_zero_vtables_zero_allocs_and_direct_dispatch() {
    let src = r#"
trait Step {
    fn step(self, x: i32) -> i32
}
@copy
struct Linear { a: i32, b: i32 }
impl Step for Linear {
    fn step(self, x: i32) -> i32 { x * self.a + self.b }
}
fn sum_loop<T: Step>(s: T, count: i32) -> i32 {
    let mut acc = 0i32
    let mut i = 0i32
    while i < count {
        acc = acc + s.step(i)
        i = i + 1i32
    }
    acc
}
@export
pub fn main() -> i32 {
    sum_loop(Linear { a: 3i32, b: 2i32 }, 10i32)
}
"#;
    // sum_{i=0..10} (3i + 2) = 3 * 45 + 20 = 155
    let expected = 155;
    let (mir64, _ledger, dispatch) = compile_with_sharing(src, PointerWidth::W64, true);
    assert!(mir64.vtables.is_empty(), "expected zero vtables, got {:?}", mir64.vtables);
    assert_eq!(dispatch.indirect_count, 0, "expected zero indirect calls: {dispatch:?}");
    assert!(dispatch.direct_count >= 2, "expected direct calls: {dispatch:?}");
    assert!(dispatch.sites.iter().all(|s| s.kind == CallDispatchKind::Direct));
    for f in &mir64.functions {
        assert!(
            !matches!(
                f.intrinsic,
                Some(MirIntrinsic::SharedNew { .. } | MirIntrinsic::FatPtrMake { .. } | MirIntrinsic::FatPtrCall { .. })
            ),
            "unexpected heap/vtable intrinsic in static loop: {:?}",
            f.intrinsic
        );
    }

    let mut vm = Vm::new(&mir64);
    assert_eq!(vm.call_by_name("main", vec![]).expect("vm"), Value::I32(expected));
    let mut jit = LiveSession::new(mir64.clone(), JitOptions::default().with_verify(true)).expect("jit");
    assert_eq!(jit.call_by_name("main", vec![]).expect("jit"), Value::I32(expected));
    assert_eq!(run_native_i32(&mir64, OptLevel::O0).0, expected);
    assert_eq!(run_native_i32(&mir64, OptLevel::O3).0, expected);
    let (mir32, _, _) = compile_with_sharing(src, PointerWidth::W32, true);
    assert_eq!(run_wasm_i32(&mir32).0, expected);
}

#[test]
fn dispatch_report_distinguishes_direct_and_indirect_calls() {
    let src = r#"
trait Op { fn apply(self, x: i32) -> i32 }
@copy struct Add { k: i32 }
impl Op for Add { fn apply(self, x: i32) -> i32 { x + self.k } }
fn call_static<T: Op>(op: T, x: i32) -> i32 { op.apply(x) }
fn call_dynamic(op: dyn Op, x: i32) -> i32 { op.apply(x) }
pub fn main() -> i32 {
    let a = Add { k: 5i32 }
    call_static(a, 10i32) + call_dynamic(a, 10i32)
}
"#;
    let (mir, _, dispatch) = compile_with_sharing(src, PointerWidth::W64, true);
    assert!(
        dispatch.sites.iter().any(|s| s.caller.contains("call_static") && s.kind == CallDispatchKind::Direct),
        "expected direct dispatch in call_static: {dispatch:?}"
    );
    assert!(
        dispatch.sites.iter().any(|s| s.caller.contains("call_dynamic") && s.kind == CallDispatchKind::Indirect),
        "expected indirect dispatch in call_dynamic: {dispatch:?}"
    );
    let mut vm = Vm::new(&mir);
    assert_eq!(vm.call_by_name("main", vec![]).expect("vm"), Value::I32(30));
}

fn run_native_i32_arg(mir: &slime_mir::Module, opt: OptLevel, arg: i32, iters: u32) -> (i32, usize, std::time::Duration) {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: opt,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit native");
    let ir_len = emitted.llvm_ir.len();
    let harness = format!(
        r#"
#if defined(_WIN32) && defined(_MSC_VER)
#include "slime_win32.h"
#else
#include <time.h>
#endif
#include <stdio.h>
#include <stdint.h>

extern int run(int);
int main(void) {{
    int acc = 0;
    for (uint32_t i = 0; i < 200u; i++) {{ acc ^= run({arg} + (int)(i & 7u)); }}
    struct timespec t0, t1;
    if (clock_gettime(CLOCK_MONOTONIC, &t0) != 0) return 1;
    acc = 0;
    for (uint32_t i = 0; i < {iters}u; i++) {{ acc ^= run({arg} + (int)(i & 7u)); }}
    if (clock_gettime(CLOCK_MONOTONIC, &t1) != 0) return 1;
    double ms = (t1.tv_sec - t0.tv_sec) * 1e3 + (t1.tv_nsec - t0.tv_nsec) * 1e-6;
    printf("%d %.3f", acc, ms);
    return 0;
}}
"#
    );
    let dir = unique_tmp("native_arg");
    let bin = dir.join("t");
    compile_native(&emitted.llvm_ir, &bin, &opts, Some(&harness)).expect("compile native");
    let out = Command::new(&bin).output().expect("exec native");
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "native failed: {}", String::from_utf8_lossy(&out.stderr));
    let txt = String::from_utf8_lossy(&out.stdout);
    let mut parts = txt.split_whitespace();
    let val: i32 = parts.next().expect("i32").parse().expect("parse i32");
    let ms: f64 = parts.next().expect("ms").parse().expect("parse ms");
    (val, ir_len, std::time::Duration::from_secs_f64(ms / 1000.0))
}

fn run_wasm_i32_arg(mir: &slime_mir::Module, arg: i32) -> (i32, usize) {
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        wasm_exports: vec!["run".to_owned()],
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit wasm");
    let dir = unique_tmp("wasm_arg");
    let wasm = dir.join("t.wasm");
    compile_wasm(&emitted.llvm_ir, &wasm, &opts).expect("compile wasm");
    let wasm_len = fs::metadata(&wasm).expect("stat").len() as usize;
    let out = Command::new("node")
        .args([
            "-e",
            "const fs=require('fs');const b=fs.readFileSync(process.argv[1]);\
             const arg=Number(process.argv[2]);\
             WebAssembly.instantiate(b).then(r=>console.log(r.instance.exports.run(arg)));",
        ])
        .arg(&wasm)
        .arg(arg.to_string())
        .output()
        .expect("exec node");
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "wasm failed: {}", String::from_utf8_lossy(&out.stderr));
    (
        String::from_utf8_lossy(&out.stdout).trim().parse().expect("i32"),
        wasm_len,
    )
}

#[test]
fn generic_sharing_shrinks_by_over_30_percent_and_preserves_outputs_and_specialize() {
    let mut src = String::new();
    for i in 0..20 {
        src.push_str(&format!("@copy struct Rec{i} {{ a: i32, b: i32 }}\n"));
    }
    src.push_str(
        r#"
fn mix<T>(x: T, seed: i32) -> i32 {
    let mut acc = seed
    let mut i = 0i32
    while i < 16i32 {
        let step = ((acc ^ (i * 179i32)) + 12345i32) % 1000003i32
        if step % 3i32 == 0i32 {
            acc = (step * 7i32 + i * 13i32) % 100003i32
        } else if step % 3i32 == 1i32 {
            acc = (step * 11i32 - i * 17i32) % 100019i32
        } else {
            acc = (step * 13i32 + i * 19i32) % 100043i32
        }
        i = i + 1i32
    }
    let mut j = 0i32
    while j < 12i32 {
        let k = (acc + j * 31i32) % 97i32
        if k < 25i32 {
            acc = (acc * 5i32 + k * 7i32 + 17i32) % 65521i32
        } else if k < 50i32 {
            acc = (acc * 9i32 + k * 3i32 + 29i32) % 65519i32
        } else if k < 75i32 {
            acc = (acc * 15i32 - k * 5i32 + 41i32) % 65497i32
        } else {
            acc = (acc * 21i32 + k * 11i32 + 53i32) % 65479i32
        }
        j = j + 1i32
    }
    let mut m = 0i32
    while m < 8i32 {
        let t = (acc ^ (m * 991i32)) % 997i32
        acc = (acc + t * t + m * 37i32) % 1000003i32
        if acc < 0i32 {
            acc = -acc
        }
        m = m + 1i32
    }
    acc
}

@specialize
fn fast_tag<T>(x: T, seed: i32) -> i32 {
    seed + 7i32
}

@export
pub fn run(seed: i32) -> i32 {
    let mut sum = 0i32
"#,
    );
    for i in 0..20 {
        src.push_str(&format!(
            "    sum = sum + mix(Rec{i} {{ a: {i}i32, b: {}i32 }}, seed + {i}i32)\n",
            i + 1
        ));
    }
    src.push_str("    sum = sum + fast_tag(Rec0 { a: 0i32, b: 1i32 }, seed + 1i32) + fast_tag(Rec1 { a: 1i32, b: 2i32 }, seed + 2i32)\n");
    src.push_str("    sum\n}\n");

    let (mir_off, ledger_off, _) = compile_with_sharing(&src, PointerWidth::W64, false);
    let (mir_on, ledger_on, _) = compile_with_sharing(&src, PointerWidth::W64, true);

    assert!(!ledger_off.sharing_enabled);
    assert!(ledger_on.sharing_enabled);
    assert!(
        ledger_on.savings_ratio() >= 0.30,
        "expected >= 30% MIR savings from generic sharing, got {:.1}% ({ledger_on:?})",
        ledger_on.savings_ratio() * 100.0
    );
    assert!(
        ledger_on.shared_copies >= 19,
        "expected at least 19 shared copies of mix<Rec*>, got {ledger_on:?}"
    );
    assert!(
        ledger_on
            .entries
            .iter()
            .filter(|e| e.template == "fast_tag")
            .all(|e| e.reason == CopyReason::Specialize),
        "expected @specialize fast_tag to retain dedicated copies: {ledger_on:?}"
    );
    assert_eq!(ledger_on.specialized_copies, 2, "got {ledger_on:?}");

    let seed = 17i32;
    let mut vm_off = Vm::new(&mir_off);
    let mut vm_on = Vm::new(&mir_on);
    let expected = vm_off.call_by_name("run", vec![Value::I32(seed)]).expect("vm off");
    assert_eq!(vm_on.call_by_name("run", vec![Value::I32(seed)]).expect("vm on"), expected);
    let Value::I32(expected_i32) = expected else {
        panic!("expected i32");
    };

    let mut jit = LiveSession::new(mir_on.clone(), JitOptions::default().with_verify(true)).expect("jit");
    assert_eq!(jit.call_by_name("run", vec![Value::I32(seed)]).expect("jit"), expected);

    let (nat_off, ir_off, _) = run_native_i32_arg(&mir_off, OptLevel::O0, seed, 1);
    let (nat_on, ir_on, _) = run_native_i32_arg(&mir_on, OptLevel::O0, seed, 1);
    assert_eq!(nat_off, expected_i32);
    assert_eq!(nat_on, expected_i32);
    assert!(
        (ir_on as f64) <= (ir_off as f64) * 0.70,
        "expected emitted LLVM IR >= 30% smaller: off={ir_off} on={ir_on}"
    );

    let (mir32_on, _, _) = compile_with_sharing(&src, PointerWidth::W32, true);
    let (mir32_off, _, _) = compile_with_sharing(&src, PointerWidth::W32, false);
    let (w_off, wbytes_off) = run_wasm_i32_arg(&mir32_off, seed);
    let (w_on, wbytes_on) = run_wasm_i32_arg(&mir32_on, seed);
    assert_eq!(w_off, expected_i32);
    assert_eq!(w_on, expected_i32);

    let (o3_off, _, t_off) = run_native_i32_arg(&mir_off, OptLevel::O3, seed, 2000);
    let (o3_on, _, t_on) = run_native_i32_arg(&mir_on, OptLevel::O3, seed, 2000);
    assert_eq!(o3_off, o3_on);
    let speed_ratio = t_on.as_secs_f64() / t_off.as_secs_f64().max(1e-9);
    eprintln!(
        "generic_sharing metrics: mir_savings={:.1}% ir_o0={ir_off}->{ir_on} ({:.1}%) wasm_o3={wbytes_off}->{wbytes_on} ({:.1}%) native_o3_ms={:.2}->{:.2} ratio={speed_ratio:.3}x",
        ledger_on.savings_ratio() * 100.0,
        (1.0 - ir_on as f64 / ir_off as f64) * 100.0,
        (1.0 - wbytes_on as f64 / wbytes_off as f64) * 100.0,
        t_off.as_secs_f64() * 1000.0,
        t_on.as_secs_f64() * 1000.0,
    );
    assert!(
        (wbytes_on as f64) <= (wbytes_off as f64) * 0.70,
        "expected wasm bytes >= 30% smaller with sharing ON: off={wbytes_off} on={wbytes_on}"
    );
}

#[test]
fn signed_and_unsigned_generics_are_never_unsoundly_merged() {
    let src = r#"
fn div_check<T>(x: T, y: T) -> T { x }
fn cmp_i32(a: i32, b: i32) -> i32 { if a < b { 1i32 } else { 0i32 } }
fn cmp_u32(a: u32, b: u32) -> i32 { if a < b { 1i32 } else { 0i32 } }
pub fn main() -> i32 {
    let si = cmp_i32(div_check(-1i32, 0i32), 1i32)
    let su = cmp_u32(div_check(4294967295u32, 0u32), 1u32)
    si * 10i32 + su
}
"#;
    let (mir, _, _) = compile_with_sharing(src, PointerWidth::W64, true);
    let mut vm = Vm::new(&mir);
    // -1i32 < 1i32 is true (1), u32::MAX < 1u32 is false (0) => 10
    assert_eq!(vm.call_by_name("main", vec![]).expect("vm"), Value::I32(10));
}

#[test]
fn const_generic_arithmetic_and_defaults_match_across_backends() {
    let src = r#"
struct Ring<T, const N: usize = 4> { buf: [T; N] }
fn sum_ring3(r: Ring<i32, 3>) -> i32 {
    r.buf[0usize] + r.buf[1usize] + r.buf[2usize]
}
@export
pub fn main() -> i32 {
    let r: Ring<i32, 1 + 2> = Ring { buf: [10i32, 20i32, 30i32] }
    let d: Ring<i32> = Ring { buf: [1i32, 2i32, 3i32, 4i32] }
    sum_ring3(r) + d.buf[3usize]
}
"#;
    let expected = 64;
    let (mir64, _, _) = compile_with_sharing(src, PointerWidth::W64, true);
    let mut vm = Vm::new(&mir64);
    assert_eq!(vm.call_by_name("main", vec![]).expect("vm"), Value::I32(expected));
    let mut jit = LiveSession::new(mir64.clone(), JitOptions::default().with_verify(true)).expect("jit");
    assert_eq!(jit.call_by_name("main", vec![]).expect("jit"), Value::I32(expected));
    assert_eq!(run_native_i32(&mir64, OptLevel::O3).0, expected);
    let (mir32, _, _) = compile_with_sharing(src, PointerWidth::W32, true);
    assert_eq!(run_wasm_i32(&mir32).0, expected);
}
