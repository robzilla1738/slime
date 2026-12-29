//! T18 `@fast_math` codegen and `.slimerun` replay-fidelity tagging tests.

use std::env;
use std::fs;
use std::process::Command;

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    verify_module, BinOp, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator,
    Type, UnOp,
};
use slime_replay::{
    decode_slimerun_bin, encode_slimerun_bin, ReplayFidelity, SlimerunArchive, SlimerunHeader,
};

fn sp() -> Span {
    Span::new(0, 0, 1)
}

fn add_math_kernel(m: &mut Module, name: &str, fast: bool) -> slime_mir::FuncId {
    let mut f = Function::new(name, Type::F64, sp());
    f.is_pub = true;
    f.is_fast_math = fast;
    let x = f.add_param("x", Type::F64, false, sp());
    let y = f.add_param("y", Type::F64, false, sp());
    let z = f.add_param("z", Type::F64, false, sp());
    let t1 = f.add_local("t1", Type::F64, false, sp());
    let t2 = f.add_local("t2", Type::F64, false, sp());
    let t3 = f.add_local("t3", Type::F64, false, sp());
    let t4 = f.add_local("t4", Type::F64, false, sp());
    let t5 = f.add_local("t5", Type::F64, false, sp());
    let bb = f.add_block();
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t1),
        rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(x), rhs: Operand::copy_local(y) },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t2),
        rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t1), rhs: Operand::copy_local(z) },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t3),
        rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(t2), rhs: Operand::copy_local(t1) },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t4),
        rvalue: Rvalue::BinaryOp { op: BinOp::FDiv, lhs: Operand::copy_local(t3), rhs: Operand::copy_local(y) },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t5),
        rvalue: Rvalue::UnaryOp { op: UnOp::FNeg, operand: Operand::copy_local(t4) },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(t5), span: sp() });
    m.add_function(f)
}

#[test]
fn t18_fast_math_emits_fast_flags_only_when_annotated_and_tags_slimerun() {
    let mut m = Module::new("t18_fast_math");
    let strict_id = add_math_kernel(&mut m, "strict_kernel", false);
    let fast_id = add_math_kernel(&mut m, "fast_kernel", true);
    m.entry_points = vec![strict_id, fast_id];
    verify_module(&m).expect("verify");

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit");
    let strict_sec = emitted
        .llvm_ir
        .split("define ")
        .find(|s| s.contains("@strict_kernel("))
        .expect("strict_kernel IR");
    let fast_sec = emitted
        .llvm_ir
        .split("define ")
        .find(|s| s.contains("@fast_kernel("))
        .expect("fast_kernel IR");

    assert!(!strict_sec.contains(" fast "), "non-@fast_math fn must stay strict IEEE / 0 ULP");
    for pat in ["fadd fast", "fsub fast", "fmul fast", "fdiv fast", "fneg fast"] {
        assert!(fast_sec.contains(pat), "@fast_math fn missing `{pat}`:\n{fast_sec}");
    }

    // Native compile & execute check.
    let dir = env::temp_dir().join(format!("slime_t18_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let ll = dir.join("t18.ll");
    let hc = dir.join("h.c");
    let bin = dir.join(if cfg!(windows) { "t18.exe" } else { "t18" });
    fs::write(&ll, &emitted.llvm_ir).expect("write ll");
    fs::write(
        &hc,
        "#include <math.h>\n#include <stdio.h>\n#include <stdint.h>\n#include <stdlib.h>\nvoid __slime_trap(int32_t c){ abort(); }\nextern double strict_kernel(double,double,double);\nextern double fast_kernel(double,double,double);\nint main(void){ double s=strict_kernel(1.5,2.0,3.0); double f=fast_kernel(1.5,2.0,3.0); return (fabs(s+1.5)<1e-12 && fabs(f+1.5)<1e-12)?0:1; }\n",
    )
    .expect("write hc");
    let mut comp_cmd = Command::new("clang");
    comp_cmd.args(["-O2"]).arg(&ll).arg(&hc).arg("-o").arg(&bin);
    if !cfg!(windows) {
        comp_cmd.arg("-lm");
    }
    let comp = comp_cmd.output().expect("clang");
    assert!(comp.status.success(), "clang failed:\n{}", String::from_utf8_lossy(&comp.stderr));
    let run = Command::new(&bin).output().expect("run");
    let _ = fs::remove_dir_all(&dir);
    assert!(run.status.success());

    // `.slimerun` header replay-fidelity tagging + binary round-trip.
    let mut h_strict = SlimerunHeader::default();
    h_strict.apply_fidelity_from_module(&m, &[strict_id], false);
    assert_eq!(h_strict.fidelity, ReplayFidelity::Exact);
    assert!(h_strict.portable);

    let mut h_fast = SlimerunHeader::default();
    h_fast.apply_fidelity_from_module(&m, &[strict_id, fast_id], false);
    assert_eq!(h_fast.fidelity, ReplayFidelity::LocalFastMath);
    assert!(!h_fast.portable);
    let raw = encode_slimerun_bin(&SlimerunArchive::new(h_fast)).expect("encode");
    let dec = decode_slimerun_bin(&raw).expect("decode");
    assert_eq!(dec.header.fidelity, ReplayFidelity::LocalFastMath);
    assert!(!dec.header.portable);

    let mut h_taint = SlimerunHeader::default();
    h_taint.apply_fidelity_from_module(&m, &[strict_id, fast_id], true);
    assert_eq!(h_taint.fidelity, ReplayFidelity::BoundaryTainted);
    assert!(!h_taint.portable);
}
