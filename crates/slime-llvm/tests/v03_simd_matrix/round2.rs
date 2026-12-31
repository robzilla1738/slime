use super::*;

#[test]
fn round2_llvm_adversarial_regressions() {
    let sp = Span::synthetic();
    let triple = host_triple();
    let tiers = default_tiers_for_triple(triple, false);
    let opts = LanesOptions {
        strict_nan: true,
        explicit_lanes: None,
        scalar_loop_md: 0,
        cold_true_md: None,
    };

    // #3: Branch same-target and SwitchInt duplicate-target must preserve all lanes.
    let mut br_same = Function::new("br_same", Type::I32, sp);
    let bx = LocalId(br_same.add_local("x", Type::I32, false, sp).0);
    br_same.param_count = 1;
    let bc = LocalId(br_same.add_local("c", Type::Bool, false, sp).0);
    let b0 = br_same.add_block();
    let b1 = br_same.add_block();
    br_same.entry_block = b0;
    br_same.block_mut(b0).push(Statement::Assign {
        place: Place::local(bc),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Gt,
            lhs: Operand::copy_local(bx),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp,
    });
    br_same.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(bc),
        then_block: b1,
        else_block: b1,
        span: sp,
    });
    br_same.block_mut(b1).set_term(Terminator::Return {
        value: Operand::copy_local(bx),
        span: sp,
    });

    let mut sw_dup = Function::new("sw_dup", Type::I32, sp);
    let sx = LocalId(sw_dup.add_local("x", Type::I32, false, sp).0);
    sw_dup.param_count = 1;
    let s0 = sw_dup.add_block();
    let s_hit = sw_dup.add_block();
    let s_def = sw_dup.add_block();
    sw_dup.entry_block = s0;
    sw_dup.block_mut(s0).set_term(Terminator::SwitchInt {
        discr: Operand::copy_local(sx),
        targets: vec![(1, s_hit), (2, s_hit)],
        otherwise: s_def,
        span: sp,
    });
    sw_dup.block_mut(s_hit).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(100)),
        span: sp,
    });
    sw_dup.block_mut(s_def).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(7)),
        span: sp,
    });

    // #4: vec4 unroll with >1,100 temporaries must not collide SSA names.
    let mut big = Function::new("big_vec4", Type::I32, sp);
    let gx = LocalId(big.add_local("x", Type::I32, false, sp).0);
    big.param_count = 1;
    let gb = big.add_block();
    big.entry_block = gb;
    let mut cur = gx;
    for k in 0..1100 {
        let nxt = LocalId(big.add_local(format!("t{k}"), Type::I32, false, sp).0);
        big.block_mut(gb).push(Statement::Assign {
            place: Place::local(nxt),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(cur),
                rhs: Operand::Const(ConstValue::I32(1)),
            },
            span: sp,
        });
        cur = nxt;
    }
    big.block_mut(gb).set_term(Terminator::Return {
        value: Operand::copy_local(cur),
        span: sp,
    });

    let b1m = emit_multiversion_lanes_with_ctor(&br_same, "br_same", triple, &tiers, opts, 1, false).expect("br_same");
    let b2m = emit_multiversion_lanes_with_ctor(&sw_dup, "sw_dup", triple, &tiers, opts, 20, false).expect("sw_dup");
    let b3m = emit_multiversion_lanes_with_ctor(&big, "big_vec4", triple, &tiers, opts, 40, false).expect("big_vec4");
    // #5: 1-lane single-input shuffle must NOT load %b (safe with NULL %b).
    let sh1 = emit_fixed_vec_shuffle(
        "perm1",
        SimdTy::new(VecElemTy::F32, 1).expect("ty"),
        &[0],
        false,
        SimdIsa::Scalar,
        triple,
        60,
    )
    .expect("perm1");
    assert!(!sh1.ir.contains("load float, ptr %b"), "single-input permute must not load %b:\n{}", sh1.ir);

    let mut decls = BTreeSet::new();
    for d in b1m.decls.iter().chain(b2m.decls.iter()).chain(b3m.decls.iter()) {
        decls.insert(d.clone());
    }
    let mut ir = format!("target triple = \"{triple}\"\ndeclare void @__slime_trap(i32) cold noreturn nounwind\n");
    for d in decls {
        ir.push_str(&d);
        ir.push('\n');
    }
    ir.push_str(&b1m.ir);
    ir.push_str(&b2m.ir);
    ir.push_str(&b3m.ir);
    ir.push_str(&sh1.ir);
    let inits: Vec<&str> = b1m.init_fn.iter().chain(b2m.init_fn.iter()).chain(b3m.init_fn.iter()).map(String::as_str).collect();
    ir.push('\n');
    ir.push_str(&emit_combined_global_ctors(&inits));
    ir.push_str("!0 = distinct !{!0, !1}\n!1 = !{!\"llvm.loop.vectorize.enable\", i1 false}\n");
    for a in b1m.attr_groups.into_iter().chain(b2m.attr_groups).chain(b3m.attr_groups) {
        ir.push_str(&a);
        ir.push('\n');
    }
    ir.push_str(&sh1.attr_group);
    ir.push('\n');

    let dir = temp_dir("r2");
    let ll = dir.join("r2.ll");
    let c = dir.join("r2.c");
    let exe = dir.join("r2");
    fs::write(&ll, &ir).expect("write r2.ll");
    fs::write(
        &c,
        r#"
#include <stdint.h>
#include <stdio.h>
void __slime_trap(int32_t c) { (void)c; __builtin_trap(); }
extern int32_t br_same_dispatch(int32_t, const int32_t*, int32_t*);
extern int32_t sw_dup_dispatch(int32_t, const int32_t*, int32_t*);
extern int32_t big_vec4_dispatch(int32_t, const int32_t*, int32_t*);
extern void perm1(const float*, const float*, float*);
int main(void) {
    int32_t xs[7] = {5, -3, 7, -1, 11, 0, 13}, out[7] = {0};
    if (br_same_dispatch(7, xs, out) != 7) return 1;
    for (int i = 0; i < 7; i++) if (out[i] != xs[i]) return 2;
    int32_t sw_in[6] = {0, 1, 2, 3, 1, 2}, sw_out[6] = {0}, sw_want[6] = {7, 100, 100, 7, 100, 100};
    if (sw_dup_dispatch(6, sw_in, sw_out) != 6) return 3;
    for (int i = 0; i < 6; i++) if (sw_out[i] != sw_want[i]) return 4;
    int32_t bi[64] = {0}, bo[64] = {0};
    for (int i = 0; i < 64; i++) bi[i] = i;
    if (big_vec4_dispatch(64, bi, bo) != 64) return 5;
    for (int i = 0; i < 64; i++) if (bo[i] != i + 1100) return 6;
    float p_in = 3.25f, p_out = 0.0f;
    perm1(&p_in, NULL, &p_out);
    if (p_out != 3.25f) return 7;
    puts("R2_LLVM_OK");
    return 0;
}
"#,
    )
    .expect("write r2.c");
    let clang = llvm_tool("clang");
    let clang_bin = if clang.exists() { clang } else { PathBuf::from("clang") };
    run_ok(
        Command::new(&clang_bin)
            .args(["-O2", "-x", "ir"])
            .arg(&ll)
            .args(["-x", "c"])
            .arg(&c)
            .args(["-o"])
            .arg(&exe),
    );
    let out = run_ok(&mut Command::new(&exe));
    assert!(out.contains("R2_LLVM_OK"), "{out}");

    // #6: scalable SVE/RVV parity (SwitchInt, SatAdd, CountOnes, F32ToI32Checked, -0.0 sum, align guard).
    let mut sv_fn = Function::new("sv_parity", Type::I32, sp);
    let fx = LocalId(sv_fn.add_local("x", Type::F32, false, sp).0);
    sv_fn.param_count = 1;
    let ix = LocalId(sv_fn.add_local("ix", Type::I32, false, sp).0);
    let sat = LocalId(sv_fn.add_local("sat", Type::I32, false, sp).0);
    let pop = LocalId(sv_fn.add_local("pop", Type::I32, false, sp).0);
    let e0 = sv_fn.add_block();
    let e_hi = sv_fn.add_block();
    let e_lo = sv_fn.add_block();
    sv_fn.entry_block = e0;
    sv_fn.block_mut(e0).push(Statement::Assign { place: Place::local(ix), rvalue: Rvalue::Cast { kind: CastKind::F32ToI32Checked, operand: Operand::copy_local(fx) }, span: sp });
    sv_fn.block_mut(e0).push(Statement::Assign { place: Place::local(sat), rvalue: Rvalue::BinaryOp { op: BinOp::SatAdd, lhs: Operand::copy_local(ix), rhs: Operand::Const(ConstValue::I32(1)) }, span: sp });
    sv_fn.block_mut(e0).push(Statement::Assign { place: Place::local(pop), rvalue: Rvalue::UnaryOp { op: UnOp::CountOnes, operand: Operand::copy_local(sat) }, span: sp });
    sv_fn.block_mut(e0).set_term(Terminator::SwitchInt { discr: Operand::copy_local(pop), targets: vec![(1, e_hi), (2, e_hi)], otherwise: e_lo, span: sp });
    sv_fn.block_mut(e_hi).set_term(Terminator::Return { value: Operand::copy_local(sat), span: sp });
    sv_fn.block_mut(e_lo).set_term(Terminator::Return { value: Operand::copy_local(pop), span: sp });
    let sv_plan = plan_lanes_func(&sv_fn).expect("plan sv_parity");
    let sv_ir = emit_lanes_scalable_variant(&sv_fn, &sv_plan, "sv_parity", "sv_parity_scalar_body", SimdIsa::Sve, "aarch64-unknown-linux-gnu", opts, 1, true).expect("emit scalable parity");
    assert!(sv_ir.ir.contains("%ret_low = and i64 %oo, 3"), "scalable guard missing alignment check:\n{}", sv_ir.ir);
    let sv_sum = emit_scalable_ordered_sum("sum_negz", VecElemTy::F32, SimdIsa::Sve, "aarch64-unknown-linux-gnu", 2).expect("emit scalable sum");
    assert!(sv_sum.ir.contains("-0.0"), "scalable ordered sum must seed/pad -0.0:\n{}", sv_sum.ir);
    let llc = llvm_tool("llc");
    if llc.exists() || Command::new("llc").arg("--version").output().is_ok() {
        let llc_bin = if llc.exists() { llc } else { PathBuf::from("llc") };
        let sv_ll = dir.join("sv_par.ll");
        let mut sir = "target triple = \"aarch64-unknown-linux-gnu\"\ndeclare void @__slime_trap(i32) cold noreturn nounwind\n".to_owned();
        for d in sv_ir.decls { sir.push_str(&d); sir.push('\n'); }
        sir.push_str(&sv_ir.ir);
        sir.push_str("\n!0 = distinct !{!0, !1}\n!1 = !{!\"llvm.loop.vectorize.enable\", i1 false}\n");
        sir.push_str(&sv_ir.attr_group);
        sir.push('\n');
        fs::write(&sv_ll, &sir).expect("write sv_par.ll");
        run_ok(Command::new(&llc_bin).args(["-verify-machineinstrs", "-O2", "-mtriple=aarch64-unknown-linux-gnu", "-mattr=+sve", "-o", "-"]).arg(&sv_ll));
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn lanes_negative_rejects_fast_math_and_wrong_trap_code_anchor() {
    let mut f = build_shade_mir();
    f.is_fast_math = true;
    assert!(plan_lanes_func(&f).is_err());
    assert_eq!(TrapCode::IntegerOverflow as u32, 1);
    assert_eq!(TrapCode::DivideByZero as u32, 2);
}
