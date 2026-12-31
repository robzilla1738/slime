//! Blind adversarial review tests for V03 (`slime-llvm` SIMD & `@lanes`).

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use slime_llvm::emit::host_triple;
use slime_llvm::simd::lanes_ifconv::{emit_lanes_fixed_variant, plan_lanes_func, LanesOptions};
use slime_llvm::simd::multiversion::{
    default_tiers_for_triple, emit_combined_global_ctors, emit_multiversion_lanes,
    emit_multiversion_lanes_with_ctor,
};
use slime_llvm::simd::scalable::{emit_lanes_scalable_variant, emit_scalable_ordered_sum};
use slime_llvm::simd::vec_elem::{SimdIsa, SimdTy, VecElemTy};
use slime_llvm::simd::vector_ops::{
    emit_fixed_vec_binop, emit_fixed_vec_cmp, emit_fixed_vec_dot_ordered,
    emit_fixed_vec_reduce_ordered, emit_fixed_vec_select, emit_fixed_vec_shuffle, VecBinOp, VecCmp,
};
use slime_mir::{
    BinOp, CastKind, ConstValue, Function, Operand, Place, Rvalue, Span, Statement, Terminator,
    TrapCode, Type, UnOp,
};

static TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let p = std::env::temp_dir().join(format!("slime_v03_rev_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).expect("create temp dir");
    p
}

fn find_tool(name: &str) -> Option<String> {
    let brew = format!("/opt/homebrew/opt/llvm/bin/{name}");
    if std::path::Path::new(&brew).exists() {
        return Some(brew);
    }
    #[cfg(windows)]
    let out = Command::new("where").arg(name).output().ok()?;
    #[cfg(not(windows))]
    let out = Command::new("which").arg(name).output().ok()?;
    if out.status.success() {
        let s = String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_owned();
        if !s.is_empty() {
            return Some(s);
        }
    }
    None
}

fn clang_bin() -> String {
    find_tool("clang").unwrap_or_else(|| "clang".to_owned())
}

fn llc_bin() -> String {
    find_tool("llc").unwrap_or_else(|| "llc".to_owned())
}

fn build_module(triple: &str, decls: &BTreeSet<String>, body: &str, attrs: &[String]) -> String {
    let mut s = format!("target triple = \"{triple}\"\n\n");
    s.push_str(
        "declare void @__slime_trap(i32) noreturn\n\n",
    );
    for d in decls {
        if d.contains("__slime_trap") {
            continue;
        }
        s.push_str(d);
        s.push('\n');
    }
    s.push('\n');
    s.push_str(body);
    s.push('\n');
    for a in attrs {
        s.push_str(a);
        s.push('\n');
    }
    s.push_str(
        "\n!0 = distinct !{!0, !1}\n!1 = !{!\"llvm.loop.vectorize.enable\", i1 false}\n!2 = !{!\"branch_weights\", i32 1, i32 1000}\n",
    );
    s
}

fn compile_and_run_c(tag: &str, ll: &str, c_src: &str, extra_flags: &[&str]) -> String {
    let dir = temp_dir(tag);
    let ll_path = dir.join("k.ll");
    let c_path = dir.join("main.c");
    let bin_path = dir.join(if cfg!(windows) { "run.exe" } else { "run" });
    fs::write(&ll_path, ll).expect("write ll");
    fs::write(&c_path, c_src).expect("write c");
    let clang = clang_bin();
    let mut cmd = Command::new(&clang);
    cmd.arg("-O2")
        .arg("-Wno-override-module")
        .arg("-ffp-contract=off")
        .arg(&ll_path)
        .arg(&c_path)
        .arg("-o")
        .arg(&bin_path);
    for f in extra_flags {
        cmd.arg(f);
    }
    // The native reference uses fmaf, provided by libm on Linux.
    if cfg!(target_os = "linux") {
        cmd.arg("-lm");
    }
    let build = cmd.output().expect("spawn clang");
    assert!(
        build.status.success(),
        "clang failed for {tag}:\nstdout: {}\nstderr: {}\nIR:\n{ll}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&bin_path).output().expect("run binary");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "binary failed for {tag} (status={:?}):\nstdout: {}\nstderr: {}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    String::from_utf8_lossy(&run.stdout).into_owned()
}

fn sp() -> Span {
    Span::synthetic()
}

fn host_isa() -> SimdIsa {
    let triple = host_triple();
    if triple.starts_with("x86_64-") {
        SimdIsa::Avx2
    } else {
        SimdIsa::Neon
    }
}

fn trap_harness_c() -> &'static str {
    r#"
#include <setjmp.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
static jmp_buf g_jb;
static volatile int g_trap_code = 0;
void __slime_trap(int32_t code) {
    g_trap_code = code;
    longjmp(g_jb, 1);
}
static uint32_t f32b(float x) { uint32_t u; memcpy(&u, &x, 4); return u; }
static float b2f32(uint32_t u) { float x; memcpy(&x, &u, 4); return x; }
static uint64_t f64b(double x) { uint64_t u; memcpy(&u, &x, 8); return u; }
static double b2f64(uint64_t u) { double x; memcpy(&x, &u, 8); return x; }
"#
}

/// Defect probe 1: Two multi-version `@lanes` kernels in a single LLVM IR module
/// must NOT collide on `@llvm.global_ctors`.
#[test]
fn review_two_multiversion_kernels_in_one_module_must_compile() {
    let triple = host_triple();
    let tiers = default_tiers_for_triple(triple, false);
    let opts = LanesOptions {
        strict_nan: true,
        explicit_lanes: None,
        scalar_loop_md: 0,
        cold_true_md: Some(2),
    };
    let make_id = |name: &str| {
        let mut f = Function::new(name, Type::F32, sp());
        let x = f.add_param("x", Type::F32, false, sp());
        let b0 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Return {
            value: Operand::copy_local(x),
            span: sp(),
        });
        f
    };
    let mv1 =
        emit_multiversion_lanes_with_ctor(&make_id("mv_one"), "mv_one", triple, &tiers, opts, 10, false)
            .expect("emit mv_one");
    let mv2 =
        emit_multiversion_lanes_with_ctor(&make_id("mv_two"), "mv_two", triple, &tiers, opts, 30, false)
            .expect("emit mv_two");
    let mut decls = mv1.decls.clone();
    decls.extend(mv2.decls.clone());
    let mut attrs = mv1.attr_groups.clone();
    attrs.extend(mv2.attr_groups.clone());
    let init1 = mv1.init_fn.as_deref().expect("init1");
    let init2 = mv2.init_fn.as_deref().expect("init2");
    let ctors = emit_combined_global_ctors(&[init1, init2]);
    let ll = build_module(
        triple,
        &decls,
        &format!("{}\n{}\n{ctors}", mv1.ir, mv2.ir),
        &attrs,
    );
    let c = r#"
#include <stdint.h>
#include <stdio.h>
void __slime_trap(int32_t c) { (void)c; __builtin_trap(); }
extern int32_t mv_one_dispatch(int32_t n, const float *x, float *o);
extern int32_t mv_two_dispatch(int32_t n, const float *x, float *o);
int main(void) {
    float x[5] = {1,2,3,4,5}, o1[5] = {0}, o2[5] = {0};
    if (mv_one_dispatch(5, x, o1) != 5) return 1;
    if (mv_two_dispatch(5, x, o2) != 5) return 2;
    for (int i = 0; i < 5; i++) if (o1[i] != x[i] || o2[i] != x[i]) return 3;
    puts("OK");
    return 0;
}
"#;
    let out = compile_and_run_c("two_mv", &ll, c, &[]);
    assert_eq!(out.trim(), "OK");
}

/// Defect probe 2: `Branch { then_block == else_block }` must NOT drop lanes.
#[test]
fn review_branch_same_target_must_preserve_all_lanes() {
    let triple = host_triple();
    let tiers = default_tiers_for_triple(triple, false);
    let mut f = Function::new("same_tgt", Type::I32, sp());
    let x = f.add_param("x", Type::I32, false, sp());
    let c = f.add_local("c", Type::Bool, false, sp());
    let b0 = f.add_block();
    let b1 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Gt,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    f.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(c),
        then_block: b1,
        else_block: b1,
        span: sp(),
    });
    f.block_mut(b1).set_term(Terminator::Return {
        value: Operand::copy_local(x),
        span: sp(),
    });
    let mv = emit_multiversion_lanes(&f, "same_tgt", triple, &tiers, LanesOptions::default(), 10)
        .expect("emit same_tgt");
    let ll = build_module(triple, &mv.decls, &mv.ir, &mv.attr_groups);
    let c = format!(
        "{}\n{}",
        trap_harness_c(),
        r#"
extern int32_t same_tgt_dispatch(int32_t n, const int32_t *x, int32_t *o);
int main(void) {
    int32_t x[9] = {5, -3, 7, -1, 11, 0, 13, -9, 17};
    int32_t o[9] = {99,99,99,99,99,99,99,99,99};
    same_tgt_dispatch(9, x, o);
    for (int i = 0; i < 9; i++) {
        if (o[i] != x[i]) {
            printf("MISMATCH i=%d got=%d want=%d\n", i, o[i], x[i]);
            return 1;
        }
    }
    puts("OK");
    return 0;
}
"#
    );
    let out = compile_and_run_c("same_tgt", &ll, &c, &[]);
    assert_eq!(out.trim(), "OK");
}

/// Defect probe 3: `SwitchInt` with duplicate targets sharing the same block
/// (or a case sharing `otherwise`) must preserve ALL lanes.
#[test]
fn review_switch_duplicate_targets_must_preserve_all_lanes() {
    let triple = host_triple();
    let tiers = default_tiers_for_triple(triple, false);
    let mut f = Function::new("sw_dup", Type::I32, sp());
    let x = f.add_param("x", Type::I32, false, sp());
    let b0 = f.add_block();
    let b_hit = f.add_block();
    let b_other = f.add_block();
    f.block_mut(b0).set_term(Terminator::SwitchInt {
        discr: Operand::copy_local(x),
        targets: vec![(1, b_hit), (2, b_hit), (3, b_other)],
        otherwise: b_other,
        span: sp(),
    });
    f.block_mut(b_hit).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(100)),
        span: sp(),
    });
    f.block_mut(b_other).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(200)),
        span: sp(),
    });
    let mv = emit_multiversion_lanes(&f, "sw_dup", triple, &tiers, LanesOptions::default(), 10)
        .expect("emit sw_dup");
    let ll = build_module(triple, &mv.decls, &mv.ir, &mv.attr_groups);
    let c = format!(
        "{}\n{}",
        trap_harness_c(),
        r#"
extern int32_t sw_dup_dispatch(int32_t n, const int32_t *x, int32_t *o);
int main(void) {
    int32_t x[8] = {1, 2, 3, 4, 1, 2, 3, 0};
    int32_t want[8] = {100, 100, 200, 200, 100, 100, 200, 200};
    int32_t o[8] = {0};
    sw_dup_dispatch(8, x, o);
    for (int i = 0; i < 8; i++) {
        if (o[i] != want[i]) {
            printf("MISMATCH i=%d x=%d got=%d want=%d\n", i, x[i], o[i], want[i]);
            return 1;
        }
    }
    puts("OK");
    return 0;
}
"#
    );
    let out = compile_and_run_c("sw_dup", &ll, &c, &[]);
    assert_eq!(out.trim(), "OK");
}

/// Defect probe 4: `vec4:` unroll uses `tmp = (k + 1) * 1000`, so a function with
/// >1000 SSA temps causes duplicate SSA names in LLVM IR.
#[test]
fn review_vec4_many_temporaries_must_not_collide_ssa_names() {
    let triple = host_triple();
    let isa = host_isa();
    let mut f = Function::new("big_dag", Type::I32, sp());
    let x = f.add_param("x", Type::I32, false, sp());
    let b0 = f.add_block();
    let mut cur = x;
    // 1050 CheckedAdd instructions -> >1050 fresh SSA prefixes inside PredBuilder per chunk.
    for _ in 0..1050 {
        let next = f.add_local("t", Type::I32, false, sp());
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(next),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(cur),
                rhs: Operand::Const(ConstValue::I32(1)),
            },
            span: sp(),
        });
        cur = next;
    }
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(cur),
        span: sp(),
    });
    let plan = plan_lanes_func(&f).expect("plan big_dag");
    let em = emit_lanes_fixed_variant(
        &f,
        &plan,
        "big_dag_v",
        "big_dag_scalar",
        isa,
        triple,
        LanesOptions::default(),
        10,
    )
    .expect("emit big_dag");
    let stub_scalar = "define internal void @big_dag_scalar(i32 %c, ptr %i0, ptr %o) #10 { ret void }\n";
    let ll = build_module(
        triple,
        &em.decls,
        &format!("{stub_scalar}\n{}", em.ir),
        &[em.attr_group],
    );
    let dir = temp_dir("big_dag");
    let ll_path = dir.join("big.ll");
    fs::write(&ll_path, &ll).expect("write ll");
    let out = Command::new(llc_bin())
        .arg("-verify-machineinstrs")
        .arg("-filetype=null")
        .arg(&ll_path)
        .output()
        .expect("spawn llc");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "llc failed on >1000-temp @lanes kernel (SSA collision):\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Defect probe 5: `emit_fixed_vec_shuffle` with `lanes == 1`, `two_input == false`,
/// and `b == NULL` must not dereference `%b`.
#[test]
fn review_shuffle_lanes1_single_input_must_not_load_null_b() {
    let triple = host_triple();
    let isa = host_isa();
    let vty = SimdTy::new(VecElemTy::F32, 1).expect("vty");
    let em = emit_fixed_vec_shuffle("shuf1", vty, &[0], false, isa, triple, 10).expect("emit");
    let ll = build_module(triple, &em.decls, &em.ir, &[em.attr_group]);
    let c = r#"
#include <stdint.h>
#include <stdio.h>
extern void shuf1(const float *a, const float *b, float *out);
int main(void) {
    float a[1] = {42.5f}, o[1] = {0.0f};
    shuf1(a, NULL, o);
    if (o[0] != 42.5f) return 1;
    puts("OK");
    return 0;
}
"#;
    let out = compile_and_run_c("shuf1_null_b", &ll, c, &[]);
    assert_eq!(out.trim(), "OK");
    assert!(
        !em.ir.contains("load float, ptr %b"),
        "single-input shuffle (lanes=1, two_input=false) unconditionally emits `load float, ptr %b` (UB on NULL %b):\n{}",
        em.ir
    );
}

/// Defect probe 6: Scalable SVE/RVV feature parity — `SwitchInt`, `SatAdd`,
/// `CountOnes`/`LeadingZeros`/`TrailingZeros`, and checked casts must compile
/// through `emit_lanes_scalable_variant` just like fixed-width ISAs.
#[test]
fn review_scalable_sve_rvv_feature_parity() {
    let mut errs = Vec::new();
    let sve_triple = "aarch64-unknown-linux-gnu";

    // Case A: SwitchInt
    {
        let mut f = Function::new("sv_sw", Type::I32, sp());
        let x = f.add_param("x", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        f.block_mut(b0).set_term(Terminator::SwitchInt {
            discr: Operand::copy_local(x),
            targets: vec![(1, b1)],
            otherwise: b2,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::I32(10)),
            span: sp(),
        });
        f.block_mut(b2).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::I32(20)),
            span: sp(),
        });
        let plan = plan_lanes_func(&f).expect("plan switch");
        if let Err(e) = emit_lanes_scalable_variant(
            &f,
            &plan,
            "sv_sw",
            "sv_sw_s",
            SimdIsa::Sve,
            sve_triple,
            LanesOptions::default(),
            10,
            true,
        ) {
            errs.push(format!("SVE SwitchInt: {e}"));
        }
    }

    // Case B: SatAdd
    {
        let mut f = Function::new("sv_sat", Type::I32, sp());
        let a = f.add_param("a", Type::I32, false, sp());
        let b = f.add_param("b", Type::I32, false, sp());
        let r = f.add_local("r", Type::I32, false, sp());
        let b0 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::SatAdd,
                lhs: Operand::copy_local(a),
                rhs: Operand::copy_local(b),
            },
            span: sp(),
        });
        f.block_mut(b0).set_term(Terminator::Return {
            value: Operand::copy_local(r),
            span: sp(),
        });
        let plan = plan_lanes_func(&f).expect("plan sat");
        if let Err(e) = emit_lanes_scalable_variant(
            &f,
            &plan,
            "sv_sat",
            "sv_sat_s",
            SimdIsa::Rvv,
            "riscv64-unknown-linux-gnu",
            LanesOptions::default(),
            10,
            true,
        ) {
            errs.push(format!("RVV SatAdd: {e}"));
        }
    }

    // Case C: CountOnes
    {
        let mut f = Function::new("sv_pop", Type::I32, sp());
        let a = f.add_param("a", Type::I32, false, sp());
        let r = f.add_local("r", Type::I32, false, sp());
        let b0 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::UnaryOp {
                op: UnOp::CountOnes,
                operand: Operand::copy_local(a),
            },
            span: sp(),
        });
        f.block_mut(b0).set_term(Terminator::Return {
            value: Operand::copy_local(r),
            span: sp(),
        });
        let plan = plan_lanes_func(&f).expect("plan pop");
        if let Err(e) = emit_lanes_scalable_variant(
            &f,
            &plan,
            "sv_pop",
            "sv_pop_s",
            SimdIsa::Sve,
            sve_triple,
            LanesOptions::default(),
            10,
            true,
        ) {
            errs.push(format!("SVE CountOnes: {e}"));
        }
    }

    // Case D: Checked cast F32ToI32Checked
    {
        let mut f = Function::new("sv_cast", Type::I32, sp());
        let a = f.add_param("a", Type::F32, false, sp());
        let r = f.add_local("r", Type::I32, false, sp());
        let b0 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::Cast {
                kind: CastKind::F32ToI32Checked,
                operand: Operand::copy_local(a),
            },
            span: sp(),
        });
        f.block_mut(b0).set_term(Terminator::Return {
            value: Operand::copy_local(r),
            span: sp(),
        });
        let plan = plan_lanes_func(&f).expect("plan cast");
        if let Err(e) = emit_lanes_scalable_variant(
            &f,
            &plan,
            "sv_cast",
            "sv_cast_s",
            SimdIsa::Sve,
            sve_triple,
            LanesOptions::default(),
            10,
            true,
        ) {
            errs.push(format!("SVE F32ToI32Checked: {e}"));
        }
    }

    assert!(
        errs.is_empty(),
        "Scalable SVE/RVV missing operations accepted by plan_lanes_func:\n{}",
        errs.join("\n")
    );

    // Also validate all 4 emitted scalable kernels through `llc -verify-machineinstrs`
    // on both SVE (aarch64) and RVV (riscv64) targets!
    let verify_scalable = |name: &str, f: &Function, isa: SimdIsa, triple: &str| {
        let plan = plan_lanes_func(f).expect("plan");
        let em = emit_lanes_scalable_variant(
            f,
            &plan,
            name,
            &format!("{name}_scalar_body"),
            isa,
            triple,
            LanesOptions::default(),
            10,
            true,
        )
        .expect("emit scalable");
        let ll = build_module(triple, &em.decls, &em.ir, &[em.attr_group]);
        let dir = temp_dir(name);
        let ll_path = dir.join("sv.ll");
        fs::write(&ll_path, &ll).expect("write sv.ll");
        let out = Command::new(llc_bin())
            .arg("-verify-machineinstrs")
            .arg("-filetype=null")
            .arg(&ll_path)
            .output()
            .expect("spawn llc");
        let _ = fs::remove_dir_all(&dir);
        assert!(
            out.status.success(),
            "llc failed on scalable {name} ({triple}):\n{}\nIR:\n{ll}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    {
        let mut f = Function::new("sv_sw_v", Type::I32, sp());
        let x = f.add_param("x", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        f.block_mut(b0).set_term(Terminator::SwitchInt {
            discr: Operand::copy_local(x),
            targets: vec![(1, b1), (2, b1)],
            otherwise: b2,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::I32(10)),
            span: sp(),
        });
        f.block_mut(b2).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::I32(20)),
            span: sp(),
        });
        verify_scalable("sv_sw_sve", &f, SimdIsa::Sve, sve_triple);
        verify_scalable("sv_sw_rvv", &f, SimdIsa::Rvv, "riscv64-unknown-linux-gnu");
    }
    {
        let mut f = Function::new("sv_sat_v", Type::I32, sp());
        let a = f.add_param("a", Type::I32, false, sp());
        let b = f.add_param("b", Type::I32, false, sp());
        let r = f.add_local("r", Type::I32, false, sp());
        let b0 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::SatAdd,
                lhs: Operand::copy_local(a),
                rhs: Operand::copy_local(b),
            },
            span: sp(),
        });
        f.block_mut(b0).set_term(Terminator::Return {
            value: Operand::copy_local(r),
            span: sp(),
        });
        verify_scalable("sv_sat_sve", &f, SimdIsa::Sve, sve_triple);
        verify_scalable("sv_sat_rvv", &f, SimdIsa::Rvv, "riscv64-unknown-linux-gnu");
    }
    {
        let mut f = Function::new("sv_pop_v", Type::I32, sp());
        let a = f.add_param("a", Type::I32, false, sp());
        let r = f.add_local("r", Type::I32, false, sp());
        let b0 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::UnaryOp {
                op: UnOp::CountOnes,
                operand: Operand::copy_local(a),
            },
            span: sp(),
        });
        f.block_mut(b0).set_term(Terminator::Return {
            value: Operand::copy_local(r),
            span: sp(),
        });
        verify_scalable("sv_pop_sve", &f, SimdIsa::Sve, sve_triple);
        verify_scalable("sv_pop_rvv", &f, SimdIsa::Rvv, "riscv64-unknown-linux-gnu");
    }
    {
        let mut f = Function::new("sv_f2i_v", Type::I32, sp());
        let a = f.add_param("a", Type::F32, false, sp());
        let r = f.add_local("r", Type::I32, false, sp());
        let b0 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::Cast {
                kind: CastKind::F32ToI32Checked,
                operand: Operand::copy_local(a),
            },
            span: sp(),
        });
        f.block_mut(b0).set_term(Terminator::Return {
            value: Operand::copy_local(r),
            span: sp(),
        });
        verify_scalable("sv_f2i_sve", &f, SimdIsa::Sve, sve_triple);
        verify_scalable("sv_f2i_rvv", &f, SimdIsa::Rvv, "riscv64-unknown-linux-gnu");
    }
}

/// Defect probe 7: `emit_scalable_ordered_sum` initializes `%acc = +0.0` and
/// uses `zeroinitializer` (`+0.0`) for inactive tail lanes, flipping `-0.0` to `+0.0`!
#[test]
fn review_scalable_ordered_sum_ir_preserves_negative_zero_check() {
    let em = emit_scalable_ordered_sum(
        "sv_sum_f32",
        VecElemTy::F32,
        SimdIsa::Sve,
        "aarch64-unknown-linux-gnu",
        10,
    )
    .expect("emit sv_sum_f32");
    // In IEEE-754, (-0.0) + (-0.0) == -0.0, whereas (+0.0) + (-0.0) == +0.0.
    // Check that the reduction either seeds with -0.0 (or in[0]) and masks passthru with -0.0.
    assert!(
        em.ir.contains("-0.0") || em.ir.contains("0x80000000"),
        "scalable ordered FP sum seeds/pads with +0.0 instead of -0.0, flipping sum([-0.0; N]) to +0.0:\n{}",
        em.ir
    );
}

/// Defect probe 8: Scalable vs fixed alignment guard contract consistency.
#[test]
fn review_scalable_and_fixed_guard_contracts_match() {
    let mut f = Function::new("g_id", Type::F32, sp());
    let x = f.add_param("x", Type::F32, false, sp());
    let b0 = f.add_block();
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(x),
        span: sp(),
    });
    let plan = plan_lanes_func(&f).expect("plan");
    let fixed = emit_lanes_fixed_variant(
        &f,
        &plan,
        "g_id_neon",
        "g_id_scalar",
        SimdIsa::Neon,
        "aarch64-unknown-linux-gnu",
        LanesOptions::default(),
        10,
    )
    .expect("emit fixed");
    let sve = emit_lanes_scalable_variant(
        &f,
        &plan,
        "g_id_sve",
        "g_id_scalar",
        SimdIsa::Sve,
        "aarch64-unknown-linux-gnu",
        LanesOptions::default(),
        11,
        false,
    )
    .expect("emit sve");
    // Fixed variant rejects unaligned pointers via `and i64 %..., 3`; check SVE matches.
    let fixed_checks_align = fixed.ir.contains("and i64 %oo, 3");
    let sve_checks_align = sve.ir.contains("and i64 %oo, 3");
    assert_eq!(
        fixed_checks_align, sve_checks_align,
        "alignment guard mismatch: fixed_checks_align={fixed_checks_align}, sve_checks_align={sve_checks_align}"
    );
}

/// Broad adversarial runtime execution: arbitrary lanes (1..64), all 10 types,
/// IEEE-754 fmin/fmax (sNaN, qNaN payloads, -0.0/+0.0, subnormals, Inf), FMA non-contraction,
/// signed/unsigned div/rem/shift traps, masked trap suppression, boundary casts,
/// non-0/1 select masks, and count=0/tail/unaligned/aliasing guards.
#[test]
fn review_exhaustive_fixed_vector_and_lanes_parity() {
    let triple = host_triple();
    let isa = host_isa();
    let mut decls = BTreeSet::new();
    let mut body = String::new();
    let mut attrs = Vec::new();
    let mut aid = 10usize;

    // 1. Fixed vec cmp + binop + select + reduce + dot across odd lanes.
    for (tag, elem, lanes) in [
        ("i8_13", VecElemTy::I8, 13u32),
        ("u8_64", VecElemTy::U8, 64),
        ("i16_7", VecElemTy::I16, 7),
        ("u16_17", VecElemTy::U16, 17),
        ("i32_5", VecElemTy::I32, 5),
        ("u32_9", VecElemTy::U32, 9),
        ("i64_3", VecElemTy::I64, 3),
        ("u64_5", VecElemTy::U64, 5),
        ("f32_13", VecElemTy::F32, 13),
        ("f64_7", VecElemTy::F64, 7),
    ] {
        let vty = SimdTy::new(elem, lanes).expect("vty");
        let e = emit_fixed_vec_binop(&format!("add_{tag}"), vty, VecBinOp::Add, isa, triple, aid)
            .expect("add");
        decls.extend(e.decls);
        body.push_str(&e.ir);
        attrs.push(e.attr_group);
        aid += 1;
        let e = emit_fixed_vec_cmp(&format!("cmp_lt_{tag}"), vty, VecCmp::Lt, isa, triple, aid)
            .expect("cmp");
        decls.extend(e.decls);
        body.push_str(&e.ir);
        attrs.push(e.attr_group);
        aid += 1;
    }

    // Checked i8 div/rem and shl/shr traps on non-power-of-two lanes = 13.
    let i8_13 = SimdTy::new(VecElemTy::I8, 13).expect("i8_13");
    for (name, op) in [
        ("cdiv_i8_13", VecBinOp::CheckedDiv),
        ("crem_i8_13", VecBinOp::CheckedRem),
        ("shl_i8_13", VecBinOp::Shl),
        ("shr_i8_13", VecBinOp::Shr),
    ] {
        let e = emit_fixed_vec_binop(name, i8_13, op, isa, triple, aid).expect(name);
        decls.extend(e.decls);
        body.push_str(&e.ir);
        attrs.push(e.attr_group);
        aid += 1;
    }

    // Select with non-0/1 mask bytes on f32x7.
    let f32_7 = SimdTy::new(VecElemTy::F32, 7).expect("f32_7");
    let sel = emit_fixed_vec_select("sel_f32_7", f32_7, isa, triple, aid);
    decls.extend(sel.decls);
    body.push_str(&sel.ir);
    attrs.push(sel.attr_group);
    aid += 1;

    // Exact fmin/fmax on f32x5 and f64x3.
    for (tag, elem, lanes) in [("f32_5", VecElemTy::F32, 5), ("f64_3", VecElemTy::F64, 3)] {
        let vty = SimdTy::new(elem, lanes).expect("vty");
        let em = emit_fixed_vec_binop(&format!("fmin_{tag}"), vty, VecBinOp::Min, isa, triple, aid)
            .expect("fmin");
        decls.extend(em.decls);
        body.push_str(&em.ir);
        attrs.push(em.attr_group);
        aid += 1;
        let em = emit_fixed_vec_binop(&format!("fmax_{tag}"), vty, VecBinOp::Max, isa, triple, aid)
            .expect("fmax");
        decls.extend(em.decls);
        body.push_str(&em.ir);
        attrs.push(em.attr_group);
        aid += 1;
    }

    // Ordered dot product (FMA non-contraction) & ordered reduce sum (-0.0 / cancellation).
    let f32_4 = SimdTy::new(VecElemTy::F32, 4).expect("f32_4");
    let dot = emit_fixed_vec_dot_ordered("dot_f32_4", f32_4, isa, triple, aid);
    decls.extend(dot.decls);
    body.push_str(&dot.ir);
    attrs.push(dot.attr_group);
    aid += 1;
    let sum3 = emit_fixed_vec_reduce_ordered("sum_f32_3", SimdTy::new(VecElemTy::F32, 3).expect("3"), true, true, isa, triple, aid);
    decls.extend(sum3.decls);
    body.push_str(&sum3.ir);
    attrs.push(sum3.attr_group);
    aid += 1;

    // @lanes with exact IEEE fmin/fmax (uses llvm.minnum/maxnum path!) + F32ToI32Checked + explicit non-pow2 lanes=3 + mixed trap codes.
    let tiers = default_tiers_for_triple(triple, false);
    let mut f_mm = Function::new("lanes_fmin", Type::F32, sp());
    let a = f_mm.add_param("a", Type::F32, false, sp());
    let b = f_mm.add_param("b", Type::F32, false, sp());
    let r = f_mm.add_local("r", Type::F32, false, sp());
    let b0 = f_mm.add_block();
    f_mm.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FMin,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp(),
    });
    f_mm.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(),
    });
    let plan_mm = plan_lanes_func(&f_mm).expect("plan_mm");
    let em_mm = emit_lanes_fixed_variant(
        &f_mm,
        &plan_mm,
        "lanes_fmin_v",
        "lanes_fmin_s",
        isa,
        triple,
        LanesOptions {
            strict_nan: true,
            explicit_lanes: Some(3),
            scalar_loop_md: 0,
            cold_true_md: Some(2),
        },
        aid,
    )
    .expect("lanes_fmin");
    decls.extend(em_mm.decls);
    body.push_str(&em_mm.ir);
    attrs.push(em_mm.attr_group);
    aid += 1;
    let sb_mm = slime_llvm::simd::lanes_ifconv::emit_lanes_scalar_body(
        &f_mm,
        &plan_mm,
        "lanes_fmin",
        LanesOptions::default(),
        aid,
        &mut decls,
    )
    .expect("sb_mm");
    // Align symbol name with scalar_body_sym passed above.
    body.push_str(&sb_mm.replace("@lanes_fmin_scalar_body", "@lanes_fmin_s"));
    attrs.push(SimdIsa::Scalar.llvm_target_attr_group(triple, aid));
    aid += 1;

    // @lanes F32ToI32Checked boundary test (emit single-variant so no duplicate global_ctors).
    let mut f_fc = Function::new("lanes_f2i", Type::I32, sp());
    let fa = f_fc.add_param("a", Type::F32, false, sp());
    let fr = f_fc.add_local("r", Type::I32, false, sp());
    let fb0 = f_fc.add_block();
    f_fc.block_mut(fb0).push(Statement::Assign {
        place: Place::local(fr),
        rvalue: Rvalue::Cast {
            kind: CastKind::F32ToI32Checked,
            operand: Operand::copy_local(fa),
        },
        span: sp(),
    });
    f_fc.block_mut(fb0).set_term(Terminator::Return {
        value: Operand::copy_local(fr),
        span: sp(),
    });
    let mv_fc = emit_multiversion_lanes(&f_fc, "lanes_f2i", triple, &tiers, LanesOptions::default(), aid)
        .expect("lanes_f2i");
    decls.extend(mv_fc.decls);
    body.push_str(&mv_fc.ir);
    attrs.extend(mv_fc.attr_groups);
    aid += 10;

    // @lanes with sNaN-safe FMin via explicit variant + early return with guarded DivideByZero + Panic.
    let mut f_er = Function::new("lanes_early_trap", Type::I32, sp());
    let x = f_er.add_param("x", Type::I32, false, sp());
    let y = f_er.add_param("y", Type::I32, false, sp());
    let c1 = f_er.add_local("c1", Type::Bool, false, sp());
    let c2 = f_er.add_local("c2", Type::Bool, false, sp());
    let q = f_er.add_local("q", Type::I32, false, sp());
    let eb0 = f_er.add_block();
    let eb_ret1 = f_er.add_block();
    let eb_chk2 = f_er.add_block();
    let eb_panic = f_er.add_block();
    let eb_div = f_er.add_block();
    f_er.block_mut(eb0).push(Statement::Assign {
        place: Place::local(c1),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    f_er.block_mut(eb0).set_term(Terminator::Branch {
        cond: Operand::copy_local(c1),
        then_block: eb_ret1,
        else_block: eb_chk2,
        span: sp(),
    });
    f_er.block_mut(eb_ret1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(-7)),
        span: sp(),
    });
    f_er.block_mut(eb_chk2).push(Statement::Assign {
        place: Place::local(c2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::I32(99)),
        },
        span: sp(),
    });
    f_er.block_mut(eb_chk2).set_term(Terminator::Branch {
        cond: Operand::copy_local(c2),
        then_block: eb_panic,
        else_block: eb_div,
        span: sp(),
    });
    f_er.block_mut(eb_panic).set_term(Terminator::Trap {
        code: TrapCode::Panic,
        span: sp(),
    });
    f_er.block_mut(eb_div).push(Statement::Assign {
        place: Place::local(q),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedDiv,
            lhs: Operand::copy_local(x),
            rhs: Operand::copy_local(y),
        },
        span: sp(),
    });
    f_er.block_mut(eb_div).set_term(Terminator::Return {
        value: Operand::copy_local(q),
        span: sp(),
    });
    let plan_er = plan_lanes_func(&f_er).expect("plan_er");
    let em_er = emit_lanes_fixed_variant(
        &f_er,
        &plan_er,
        "lanes_early_v",
        "lanes_early_s",
        isa,
        triple,
        LanesOptions::default(),
        aid,
    )
    .expect("em_er");
    decls.extend(em_er.decls);
    body.push_str(&em_er.ir);
    attrs.push(em_er.attr_group);
    aid += 1;
    let sb_er = slime_llvm::simd::lanes_ifconv::emit_lanes_scalar_body(
        &f_er,
        &plan_er,
        "lanes_early",
        LanesOptions::default(),
        aid,
        &mut decls,
    )
    .expect("sb_er");
    body.push_str(&sb_er.replace("@lanes_early_scalar_body", "@lanes_early_s"));
    attrs.push(SimdIsa::Scalar.llvm_target_attr_group(triple, aid));

    let ll = build_module(triple, &decls, &body, &attrs);
    let c = format!(
        "{}\n{}",
        trap_harness_c(),
        r#"
extern uint64_t cmp_lt_u8_64(const uint8_t *a, const uint8_t *b, uint8_t *m);
extern uint64_t cmp_lt_i8_13(const int8_t *a, const int8_t *b, uint8_t *m);
extern void add_i8_13(const int8_t *a, const int8_t *b, int8_t *o);
extern void cdiv_i8_13(const int8_t *a, const int8_t *b, int8_t *o);
extern void crem_i8_13(const int8_t *a, const int8_t *b, int8_t *o);
extern void shl_i8_13(const int8_t *a, const int8_t *b, int8_t *o);
extern void shr_i8_13(const int8_t *a, const int8_t *b, int8_t *o);
extern void sel_f32_7(const uint8_t *m, const float *a, const float *b, float *o);
extern void fmin_f32_5(const float *a, const float *b, float *o);
extern void fmax_f32_5(const float *a, const float *b, float *o);
extern void fmin_f64_3(const double *a, const double *b, double *o);
extern void fmax_f64_3(const double *a, const double *b, double *o);
extern float dot_f32_4(const float *a, const float *b);
extern float sum_f32_3(const float *a);
extern int32_t lanes_fmin_v(int32_t n, const float *a, const float *b, float *o);
extern int32_t lanes_f2i_dispatch(int32_t n, const float *a, int32_t *o);
extern int32_t lanes_early_v(int32_t n, const int32_t *x, const int32_t *y, int32_t *o);

int main(void) {
    // 1. u8x64 bitmask (lane 0 and lane 63)
    uint8_t ua[64], ub[64], um[64];
    for (int i = 0; i < 64; i++) { ua[i] = 10; ub[i] = 5; }
    ua[0] = 1; ua[31] = 2; ua[63] = 3;
    uint64_t bm = cmp_lt_u8_64(ua, ub, um);
    uint64_t want_bm = (1ULL << 0) | (1ULL << 31) | (1ULL << 63);
    if (bm != want_bm) { printf("FAIL u8_64 bm=0x%llx want=0x%llx\n", (unsigned long long)bm, (unsigned long long)want_bm); return 1; }
    for (int i = 0; i < 64; i++) {
        uint8_t wm = (i == 0 || i == 31 || i == 63) ? 1 : 0;
        if (um[i] != wm) { printf("FAIL u8_64 mask[%d]=%u\n", i, um[i]); return 2; }
    }

    // 2. Signed i8x13 lt + trap-before-write on cdiv/crem/shl/shr
    int8_t ia[13], ib[13], io[13];
    for (int i = 0; i < 13; i++) { ia[i] = 4; ib[i] = 2; io[i] = 77; }
    ia[0] = -128; ib[12] = -1; ia[12] = -128;
    // cmp_lt_i8_13: lane 0 (-128 < 2) and lane 12 (-128 < -1)
    uint8_t im[13] = {0};
    uint64_t ibm = cmp_lt_i8_13(ia, ib, im);
    if (ibm != ((1ULL << 0) | (1ULL << 12))) { printf("FAIL i8_13 cmp 0x%llx\n", (unsigned long long)ibm); return 3; }

    g_trap_code = 0;
    if (setjmp(g_jb) == 0) { cdiv_i8_13(ia, ib, io); puts("FAIL cdiv_i8_13 no trap"); return 4; }
    if (g_trap_code != 1) { printf("FAIL cdiv_i8_13 code=%d\n", g_trap_code); return 5; }
    for (int i = 0; i < 13; i++) if (io[i] != 77) { printf("FAIL cdiv_i8_13 partial write at %d=%d\n", i, io[i]); return 6; }

    for (int i = 0; i < 13; i++) { ia[i] = 4; ib[i] = 2; io[i] = 77; }
    ib[12] = 0;
    g_trap_code = 0;
    if (setjmp(g_jb) == 0) { crem_i8_13(ia, ib, io); puts("FAIL crem_i8_13 no trap"); return 7; }
    if (g_trap_code != 2) { printf("FAIL crem_i8_13 code=%d\n", g_trap_code); return 8; }
    for (int i = 0; i < 13; i++) if (io[i] != 77) { printf("FAIL crem_i8_13 partial write\n"); return 9; }

    for (int i = 0; i < 13; i++) { ia[i] = 1; ib[i] = 3; io[i] = 77; }
    ib[12] = 8; // shift >= bit width
    g_trap_code = 0;
    if (setjmp(g_jb) == 0) { shl_i8_13(ia, ib, io); puts("FAIL shl_i8_13 no trap"); return 10; }
    if (g_trap_code != 1) { printf("FAIL shl_i8_13 code=%d\n", g_trap_code); return 11; }

    // 3. select with non-0/1 mask bytes
    uint8_t sm[7] = {0, 2, 0xFF, 0x80, 0, 1, 0x40};
    float sa[7] = {10, 11, 12, 13, 14, 15, 16};
    float sb[7] = {20, 21, 22, 23, 24, 25, 26};
    float so[7] = {0};
    sel_f32_7(sm, sa, sb, so);
    for (int i = 0; i < 7; i++) {
        float w = sm[i] ? sa[i] : sb[i];
        if (f32b(so[i]) != f32b(w)) { printf("FAIL sel[%d]\n", i); return 12; }
    }

    // 4. fmin/fmax edge cases (fixed vec vs @lanes) incl. sNaN, qNaN payload, -0.0/+0.0, subnormals
    float ma[5] = { b2f32(0x80000000u), b2f32(0x00000000u), b2f32(0x7fc01234u), b2f32(0x7f800001u), b2f32(0x00000001u) };
    float mb[5] = { b2f32(0x00000000u), b2f32(0x80000000u), b2f32(0x7fc05678u), 1.5f, b2f32(0x80000001u) };
    float mo[5] = {0}, lmo[5] = {0};
    fmin_f32_5(ma, mb, mo);
    lanes_fmin_v(5, ma, mb, lmo);
    if (f32b(mo[0]) != 0x80000000u || f32b(mo[1]) != 0x80000000u || f32b(mo[2]) != 0x7fc00000u || f32b(mo[4]) != 0x80000001u) {
        printf("FAIL fmin_f32_5: %x %x %x %x %x\n", f32b(mo[0]), f32b(mo[1]), f32b(mo[2]), f32b(mo[3]), f32b(mo[4]));
        return 13;
    }
    int fmin_snan_mismatch = 0;
    for (int i = 0; i < 5; i++) {
        if (f32b(mo[i]) != f32b(lmo[i])) {
            printf("WARN_DIFF fmin_f32_5 vs lanes_fmin_v lane %d: vec=0x%08x lanes=0x%08x\n", i, f32b(mo[i]), f32b(lmo[i]));
            fmin_snan_mismatch = 1;
        }
    }

    // 5. FMA non-contraction check on dot_f32_4: (1 + 2^-12)^2 - 1 loses 2^-24 without FMA
    float da[4] = { b2f32(0x3f800800u), 1.0f, 0.0f, 0.0f };
    float db[4] = { b2f32(0x3f800800u), -1.0f, 0.0f, 0.0f };
    float got_dot = dot_f32_4(da, db);
    float want_dot = (((da[0]*db[0]) + (da[1]*db[1])) + (da[2]*db[2])) + (da[3]*db[3]);
    // Also verify strictly different from fmaf(da[0], db[0], -1.0f)
    if (f32b(got_dot) != f32b(want_dot) || f32b(got_dot) == f32b(fmaf(da[0], db[0], -1.0f))) {
        printf("FAIL dot non-contraction got=0x%08x want=0x%08x fma=0x%08x\n",
               f32b(got_dot), f32b(want_dot), f32b(fmaf(da[0], db[0], -1.0f)));
        return 15;
    }

    // 6. Ordered sum cancellation & -0.0
    float nz[3] = { b2f32(0x80000000u), b2f32(0x80000000u), b2f32(0x80000000u) };
    if (f32b(sum_f32_3(nz)) != 0x80000000u) {
        printf("FAIL sum(-0.0) = 0x%08x\n", f32b(sum_f32_3(nz)));
        return 16;
    }
    float cc[3] = { 1e16f, 1.0f, -1e16f };
    float wcc = (cc[0] + cc[1]) + cc[2];
    if (f32b(sum_f32_3(cc)) != f32b(wcc)) { printf("FAIL cancel sum\n"); return 17; }

    // 7. @lanes F32ToI32Checked exact boundaries
    float okf[5] = { -2147483648.0f, b2f32(0x4effffffu), -0.0f, 0.5f, -0.5f };
    int32_t oki[5] = {0};
    lanes_f2i_dispatch(5, okf, oki);
    if (oki[0] != INT32_MIN || oki[1] != 2147483520 || oki[2] != 0 || oki[3] != 0 || oki[4] != 0) {
        printf("FAIL f2i ok: %d %d %d %d %d\n", oki[0], oki[1], oki[2], oki[3], oki[4]);
        return 18;
    }
    for (int t = 0; t < 4; t++) {
        float badv[4] = { 1.0f, 2.0f, 3.0f, 4.0f };
        badv[3] = (t == 0) ? 2147483648.0f : (t == 1) ? -2147483904.0f : (t == 2) ? NAN : INFINITY;
        volatile int32_t bo[4] = {99,99,99,99};
        g_trap_code = 0;
        if (setjmp(g_jb) == 0) { lanes_f2i_dispatch(4, badv, (int32_t*)bo); printf("FAIL f2i bad t=%d no trap\n", t); return 19; }
        if (g_trap_code != 1) { printf("FAIL f2i bad t=%d code=%d\n", t, g_trap_code); return 20; }
        printf("INFO f2i bad t=%d replay out: %d %d %d %d\n", t, bo[0], bo[1], bo[2], bo[3]);
        if (bo[0] != 99 && bo[0] != 1) {
            printf("FAIL f2i bad t=%d unexpected bo[0]=%d\n", t, bo[0]);
            return 21;
        }
    }

    // 8. Early return suppresses Panic & DivideByZero; active lanes fire exact TrapCode in ascending order!
    int32_t ex1[6] = { -1, -2, 10, 20, -3, 30 };
    int32_t ey1[6] = {  0,  0,  2,  5,  0,  3 };
    int32_t eo1[6] = {0};
    lanes_early_v(6, ex1, ey1, eo1);
    int32_t ew1[6] = { -7, -7, 5, 4, -7, 10 };
    for (int i = 0; i < 6; i++) if (eo1[i] != ew1[i]) { printf("FAIL early ok %d\n", i); return 22; }

    int32_t ex2[6] = { 10, 99, 10, 10, 10, 10 };
    int32_t ey2[6] = {  2,  0,  0,  2,  2,  2 };
    volatile int32_t eo2[6] = {77,77,77,77,77,77};
    g_trap_code = 0;
    if (setjmp(g_jb) == 0) { lanes_early_v(6, ex2, ey2, (int32_t*)eo2); puts("FAIL early panic no trap"); return 23; }
    if (g_trap_code != 5) { printf("FAIL early panic code=%d want=5\n", g_trap_code); return 24; }
    printf("INFO early panic prefix: %d %d\n", eo2[0], eo2[1]);

    // count=0, alias, unaligned guards on lanes_early_v
    int32_t buf[10] = {1,2,3,4,5,6,7,8,9,10};
    if (lanes_early_v(0, ex1, ey1, eo1) != 0) { puts("FAIL count=0"); return 26; }
    if (lanes_early_v(4, buf, ey1, buf + 1) != 0) { puts("FAIL alias"); return 27; }
    uint8_t raw[32] = {0};
    if (lanes_early_v(4, (const int32_t*)(raw + 1), ey1, eo1) != 0) { puts("FAIL unaligned"); return 28; }

    if (fmin_snan_mismatch) { puts("FAIL_FMIN_SNAN"); return 14; }
    puts("OK");
    return 0;
}
"#
    );
    let out = compile_and_run_c("exhaustive_fixed", &ll, &c, &[]);
    assert_eq!(out.lines().last().map(str::trim), Some("OK"), "full output:\n{out}");
}
