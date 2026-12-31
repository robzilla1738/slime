//! Regression test for `compute_defer_canon_nan` / `all_returns_are_arith_canonical`.
//!
//! Ensures a `Terminator::Call { dst: Some(r), .. }` writing a local `r` that flows into
//! `Terminator::Return` disables deferred return-site NaN canonicalization so raw signaling
//! NaN bits returned by the callee are preserved bit-for-bit, while pure arithmetic scalar
//! float functions still canonicalize once at `Return`.
#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::process::Command;

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::{
    BinOp, CastKind, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};

fn sp() -> Span {
    Span::synthetic()
}

#[test]
fn call_dst_disables_deferred_return_canon_nan_and_preserves_snan_bits() {
    let mut m = Module::new("g07_canon_nan_call_dst");

    // Returns raw signaling NaN (0x7f80_0001) with zero float args.
    let mut raw_snan = Function::new("raw_snan_no_float_args", Type::F32, sp());
    let snan_local = raw_snan.add_local("s", Type::F32, false, sp());
    let sbb = raw_snan.add_block();
    raw_snan.entry_block = sbb;
    raw_snan.block_mut(sbb).push(Statement::Assign {
        place: Place::local(snan_local),
        rvalue: Rvalue::Cast {
            kind: CastKind::BitsToF32,
            operand: Operand::Const(ConstValue::U32(0x7f80_0001)),
        },
        span: sp(),
    });
    raw_snan.block_mut(sbb).set_term(Terminator::Return {
        value: Operand::copy_local(snan_local),
        span: sp(),
    });
    let raw_snan_id = m.add_function(raw_snan);

    // `let mut r = x + 1.0; if c { r = raw_snan_no_float_args(); } return r;`
    let mut branch_call = Function::new("branch_call", Type::F32, sp());
    branch_call.is_pub = true;
    let px = branch_call.add_param("x", Type::F32, false, sp());
    let pc = branch_call.add_param("c", Type::Bool, false, sp());
    let pr = branch_call.add_local("r", Type::F32, false, sp());
    let bb_entry = branch_call.add_block();
    let bb_then = branch_call.add_block();
    let bb_exit = branch_call.add_block();
    branch_call.entry_block = bb_entry;
    branch_call.block_mut(bb_entry).push(Statement::Assign {
        place: Place::local(pr),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::copy_local(px),
            rhs: Operand::Const(ConstValue::F32(1.0)),
        },
        span: sp(),
    });
    branch_call.block_mut(bb_entry).set_term(Terminator::Branch {
        cond: Operand::copy_local(pc),
        then_block: bb_then,
        else_block: bb_exit,
        span: sp(),
    });
    branch_call.block_mut(bb_then).set_term(Terminator::Call {
        callee: Operand::FuncRef(raw_snan_id),
        args: Vec::new(),
        dst: Some(Place::local(pr)),
        next: bb_exit,
        span: sp(),
    });
    branch_call.block_mut(bb_exit).set_term(Terminator::Return {
        value: Operand::copy_local(pr),
        span: sp(),
    });
    m.add_function(branch_call);

    // Pure arithmetic function: should still canonicalize once at `Return`.
    let mut pure_arith = Function::new("pure_arith", Type::F32, sp());
    pure_arith.is_pub = true;
    let ax = pure_arith.add_param("x", Type::F32, false, sp());
    let ay = pure_arith.add_param("y", Type::F32, false, sp());
    let t0 = pure_arith.add_local("t0", Type::F32, false, sp());
    let t1 = pure_arith.add_local("t1", Type::F32, false, sp());
    let t2 = pure_arith.add_local("t2", Type::F32, false, sp());
    let abb = pure_arith.add_block();
    pure_arith.entry_block = abb;
    pure_arith.block_mut(abb).push(Statement::Assign {
        place: Place::local(t0),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::copy_local(ax),
            rhs: Operand::Const(ConstValue::F32(1.25)),
        },
        span: sp(),
    });
    pure_arith.block_mut(abb).push(Statement::Assign {
        place: Place::local(t1),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::copy_local(t0),
            rhs: Operand::Const(ConstValue::F32(0.05)),
        },
        span: sp(),
    });
    pure_arith.block_mut(abb).push(Statement::Assign {
        place: Place::local(t2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FSub,
            lhs: Operand::copy_local(t1),
            rhs: Operand::copy_local(ay),
        },
        span: sp(),
    });
    pure_arith.block_mut(abb).set_term(Terminator::Return {
        value: Operand::copy_local(t2),
        span: sp(),
    });
    m.add_function(pure_arith);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&m, &opts).expect("emit llvm ir").llvm_ir;

    let start = ir.find("define float @pure_arith(").expect("pure_arith IR");
    let body_end = ir[start..].find("\n}\n").expect("pure_arith body end");
    let pure_body = &ir[start..start + body_end];
    // V02 PR A (#205) emits FP-domain `fcmp uno` + quiet NaN `2143289344` (0x7fc00000).
    let canon_checks = pure_body.matches("2143289344").count();
    let uno_checks = pure_body.matches("fcmp uno float").count();
    assert_eq!(
        (canon_checks, uno_checks), (1, 1),
        "expected single deferred return canonicalization in pure_arith, got canon={canon_checks} uno={uno_checks}:\n{pure_body}"
    );

    let dir = std::env::temp_dir().join(format!(
        "slime_g07_canon_nan_call_dst_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let ll = dir.join("mod.ll");
    let c = dir.join("main.c");
    let bin = dir.join("test_bin");
    fs::write(&ll, &ir).unwrap();
    fs::write(
        &c,
        r#"#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdbool.h>
extern float branch_call(float x, bool c);
extern float pure_arith(float x, float y);
static uint32_t bits(float x) { uint32_t u; memcpy(&u, &x, 4); return u; }
static float from_bits(uint32_t u) { float x; memcpy(&x, &u, 4); return x; }
int main(void) {
    uint32_t b_call = bits(branch_call(1.0f, true));
    uint32_t b_arith = bits(branch_call(from_bits(0x7f800001u), false));
    uint32_t b_pure = bits(pure_arith(from_bits(0x7f800001u), 2.0f));
    if (b_call != 0x7f800001u) {
        fprintf(stderr, "call branch corrupted sNaN: %08x\n", b_call);
        return 1;
    }
    if (b_arith != 0x7fc00000u) {
        fprintf(stderr, "arith branch did not canonicalize NaN: %08x\n", b_arith);
        return 2;
    }
    if (b_pure != 0x7fc00000u) {
        fprintf(stderr, "pure_arith did not canonicalize NaN: %08x\n", b_pure);
        return 3;
    }
    return 0;
}
"#,
    )
    .unwrap();
    let cc = Command::new("clang")
        .args(["-O2"])
        .arg(&c)
        .arg(&ll)
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("run clang");
    assert!(
        cc.status.success(),
        "clang failed: {}",
        String::from_utf8_lossy(&cc.stderr)
    );
    let run = Command::new(&bin).output().expect("run test_bin");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "runtime failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
}
