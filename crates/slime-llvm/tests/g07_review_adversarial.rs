//! Blind adversarial tests for G07 `compute_defer_canon_nan` / `all_returns_are_arith_canonical`.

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
fn f64_call_dst_copy_chain_and_pure_arith_preserve_exact_nan_bits() -> Result<(), String> {
    let mut m = Module::new("g07_rev_canon_nan_f64");

    // Returns raw f64 signaling NaN (0x7ff0_0000_0000_0001) with zero float args.
    let mut raw_snan = Function::new("raw_snan_f64", Type::F64, sp());
    let snan_local = raw_snan.add_local("s", Type::F64, false, sp());
    let sbb = raw_snan.add_block();
    raw_snan.entry_block = sbb;
    raw_snan.block_mut(sbb).push(Statement::Assign {
        place: Place::local(snan_local),
        rvalue: Rvalue::Cast {
            kind: CastKind::BitsToF64,
            operand: Operand::Const(ConstValue::U64(0x7ff0_0000_0000_0001)),
        },
        span: sp(),
    });
    raw_snan.block_mut(sbb).set_term(Terminator::Return {
        value: Operand::copy_local(snan_local),
        span: sp(),
    });
    let raw_snan_id = m.add_function(raw_snan);

    // 2-hop copy chain: `let mut a = x + 1.0; if c { a = raw_snan_f64(); } let b = a; return b;`
    let mut chain = Function::new("branch_call_copy_f64", Type::F64, sp());
    chain.is_pub = true;
    let px = chain.add_param("x", Type::F64, false, sp());
    let pc = chain.add_param("c", Type::Bool, false, sp());
    let pa = chain.add_local("a", Type::F64, false, sp());
    let pb = chain.add_local("b", Type::F64, false, sp());
    let bb_entry = chain.add_block();
    let bb_then = chain.add_block();
    let bb_exit = chain.add_block();
    chain.entry_block = bb_entry;
    chain.block_mut(bb_entry).push(Statement::Assign {
        place: Place::local(pa),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::copy_local(px),
            rhs: Operand::Const(ConstValue::F64(1.0)),
        },
        span: sp(),
    });
    chain.block_mut(bb_entry).set_term(Terminator::Branch {
        cond: Operand::copy_local(pc),
        then_block: bb_then,
        else_block: bb_exit,
        span: sp(),
    });
    chain.block_mut(bb_then).set_term(Terminator::Call {
        callee: Operand::FuncRef(raw_snan_id),
        args: Vec::new(),
        dst: Some(Place::local(pa)),
        next: bb_exit,
        span: sp(),
    });
    chain.block_mut(bb_exit).push(Statement::Assign {
        place: Place::local(pb),
        rvalue: Rvalue::Use(Operand::copy_local(pa)),
        span: sp(),
    });
    chain.block_mut(bb_exit).set_term(Terminator::Return {
        value: Operand::copy_local(pb),
        span: sp(),
    });
    m.add_function(chain);

    // Pure f64 arithmetic: should emit exactly 1 deferred canonicalization check (0x7ff0_0000_0000_0000).
    let mut pure_f64 = Function::new("pure_arith_f64", Type::F64, sp());
    pure_f64.is_pub = true;
    let ax = pure_f64.add_param("x", Type::F64, false, sp());
    let ay = pure_f64.add_param("y", Type::F64, false, sp());
    let t0 = pure_f64.add_local("t0", Type::F64, false, sp());
    let t1 = pure_f64.add_local("t1", Type::F64, false, sp());
    let t2 = pure_f64.add_local("t2", Type::F64, false, sp());
    let abb = pure_f64.add_block();
    pure_f64.entry_block = abb;
    pure_f64.block_mut(abb).push(Statement::Assign {
        place: Place::local(t0),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::copy_local(ax),
            rhs: Operand::Const(ConstValue::F64(1.5)),
        },
        span: sp(),
    });
    pure_f64.block_mut(abb).push(Statement::Assign {
        place: Place::local(t1),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::copy_local(t0),
            rhs: Operand::copy_local(ay),
        },
        span: sp(),
    });
    pure_f64.block_mut(abb).push(Statement::Assign {
        place: Place::local(t2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FSub,
            lhs: Operand::copy_local(t1),
            rhs: Operand::Const(ConstValue::F64(0.25)),
        },
        span: sp(),
    });
    pure_f64.block_mut(abb).set_term(Terminator::Return {
        value: Operand::copy_local(t2),
        span: sp(),
    });
    m.add_function(pure_f64);

    // Pure f64 pass-through: must not canonicalize raw sNaN parameter bits.
    let mut passthrough = Function::new("pass_f64", Type::F64, sp());
    passthrough.is_pub = true;
    let p0 = passthrough.add_param("x", Type::F64, false, sp());
    let pbb = passthrough.add_block();
    passthrough.entry_block = pbb;
    passthrough.block_mut(pbb).set_term(Terminator::Return {
        value: Operand::copy_local(p0),
        span: sp(),
    });
    m.add_function(passthrough);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&m, &opts)
        .map_err(|e| format!("emit_module failed: {e:?}"))?
        .llvm_ir;

    let start = ir
        .find("define double @pure_arith_f64(")
        .ok_or_else(|| "missing pure_arith_f64 IR".to_string())?;
    let end = ir[start..]
        .find("\n}\n")
        .ok_or_else(|| "missing pure_arith_f64 end".to_string())?;
    let body = &ir[start..start + end];
    // V02 PR A (#205) emits FP-domain `fcmp uno` + quiet NaN `9221120237041090560` (0x7ff8_0000_0000_0000).
    let checks = body.matches("9221120237041090560").count();
    let uno_checks = body.matches("fcmp uno double").count();
    if checks != 1 || uno_checks != 1 {
        return Err(format!(
            "expected 1 deferred canonicalization check in pure_arith_f64, got checks={checks} uno={uno_checks}:\n{body}"
        ));
    }

    let dir = std::env::temp_dir().join(format!(
        "slime_g07_rev_canon_nan_f64_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| format!("mkdir: {e}"))?;
    let ll = dir.join("mod.ll");
    let c = dir.join("main.c");
    let bin = dir.join("test_bin");
    fs::write(&ll, &ir).map_err(|e| format!("write ll: {e}"))?;
    fs::write(
        &c,
        r#"#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdbool.h>
extern double branch_call_copy_f64(double x, bool c);
extern double pure_arith_f64(double x, double y);
extern double pass_f64(double x);
static uint64_t bits(double x) { uint64_t u; memcpy(&u, &x, 8); return u; }
static double from_bits(uint64_t u) { double x; memcpy(&x, &u, 8); return x; }
int main(void) {
    uint64_t snan = 0x7ff0000000000001ULL;
    uint64_t qnan = 0x7ff8000000000000ULL;
    uint64_t b_call = bits(branch_call_copy_f64(1.0, true));
    uint64_t b_arith = bits(branch_call_copy_f64(from_bits(snan), false));
    uint64_t b_pure = bits(pure_arith_f64(from_bits(snan), 2.0));
    uint64_t b_pass = bits(pass_f64(from_bits(snan)));
    if (b_call != snan) {
        fprintf(stderr, "f64 call copy corrupted sNaN: %016llx\n", (unsigned long long)b_call);
        return 1;
    }
    if (b_arith != qnan) {
        fprintf(stderr, "f64 arith branch bad qNaN: %016llx\n", (unsigned long long)b_arith);
        return 2;
    }
    if (b_pure != qnan) {
        fprintf(stderr, "f64 pure_arith bad qNaN: %016llx\n", (unsigned long long)b_pure);
        return 3;
    }
    if (b_pass != snan) {
        fprintf(stderr, "f64 passthrough corrupted sNaN: %016llx\n", (unsigned long long)b_pass);
        return 4;
    }
    return 0;
}
"#,
    )
    .map_err(|e| format!("write c: {e}"))?;
    let cc = Command::new("clang")
        .args(["-O2"])
        .arg(&c)
        .arg(&ll)
        .arg("-o")
        .arg(&bin)
        .output()
        .map_err(|e| format!("run clang: {e}"))?;
    if !cc.status.success() {
        let _ = fs::remove_dir_all(&dir);
        return Err(format!("clang failed: {}", String::from_utf8_lossy(&cc.stderr)));
    }
    let run = Command::new(&bin).output().map_err(|e| format!("run bin: {e}"))?;
    let _ = fs::remove_dir_all(&dir);
    if !run.status.success() {
        return Err(format!("runtime failed: {}", String::from_utf8_lossy(&run.stderr)));
    }
    Ok(())
}
