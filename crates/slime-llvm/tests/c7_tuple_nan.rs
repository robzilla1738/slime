//! Private tuple storage may defer arithmetic NaNs only if no payload can escape.
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel};
use slime_mir::{
    verify_all, AggregateKind, BinOp, BuildProfile, ConstValue, Function, Module, Operand, Place,
    Rvalue, Span, Statement, Terminator, Type, UnOp,
};

fn pair(m: &mut Module, name: &str, raw: bool, escape: bool) {
    let span = Span::synthetic();
    let tuple = Type::Tuple(vec![Type::F64, Type::F64]);
    let mut f = Function::new(name, tuple.clone(), span);
    f.is_pub = true;
    let x = f.add_param("x", Type::F64, false, span);
    let ptr = escape.then(|| {
        f.add_param(
            "out",
            Type::Ref {
                inner: Box::new(tuple.clone()),
                mutable: true,
            },
            false,
            span,
        )
    });
    let a = f.add_local("a", Type::F64, true, span);
    let b = f.add_local("b", Type::F64, true, span);
    let i = f.add_local("i", Type::U32, true, span);
    let result = f.add_local("pair", tuple.clone(), true, span);
    let stack = f.add_local("stack", Type::Array(Box::new(tuple.clone()), 2), true, span);
    let bb = f.add_block();
    f.entry_block = bb;
    let copy = Operand::copy_local;
    let mut emit = |place, rvalue| {
        f.block_mut(bb).push(Statement::Assign {
            place,
            rvalue,
            span,
        })
    };
    emit(
        Place::local(a),
        Rvalue::UnaryOp {
            op: UnOp::FSqrt,
            operand: copy(x),
        },
    );
    for _ in 0..4 {
        emit(
            Place::local(a),
            Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: copy(a),
                rhs: Operand::Const(ConstValue::F64(1.0)),
            },
        );
    }
    emit(
        Place::local(b),
        Rvalue::BinaryOp {
            op: BinOp::FDiv,
            lhs: copy(x),
            rhs: copy(x),
        },
    );
    emit(
        Place::local(result),
        Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![copy(a), copy(b)],
        },
    );
    emit(
        Place::local(i),
        Rvalue::Use(Operand::Const(ConstValue::U32(1))),
    );
    emit(
        Place::local(stack),
        Rvalue::Aggregate {
            kind: AggregateKind::Array(tuple.clone()),
            operands: vec![copy(result); 2],
        },
    );
    emit(Place::local(stack).index(i), Rvalue::Use(copy(result)));
    if let Some(p) = ptr {
        emit(Place::local(p).deref(), Rvalue::Use(copy(result)));
    }
    emit(
        Place::local(a),
        Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::Copy(Place::local(stack).index(i).field(0)),
            rhs: Operand::Const(ConstValue::F64(1.0)),
        },
    );
    emit(
        Place::local(result),
        Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![copy(a), copy(if raw { x } else { b })],
        },
    );
    f.block_mut(bb).set_term(Terminator::Return {
        value: copy(result),
        span,
    });
    let id = m.add_function(f);
    if escape {
        return;
    }
    // Project in MIR so the C harness never assumes a platform tuple ABI.
    for field in 0..=1 {
        let mut wrapper = Function::new(format!("{name}_{field}"), Type::F64, span);
        wrapper.is_pub = true;
        let arg = wrapper.add_param("x", Type::F64, false, span);
        let ret = wrapper.add_local("r", tuple.clone(), true, span);
        let call = wrapper.add_block();
        let done = wrapper.add_block();
        wrapper.entry_block = call;
        wrapper.block_mut(call).set_term(Terminator::Call {
            callee: Operand::FuncRef(id),
            args: vec![copy(arg)],
            dst: Some(Place::local(ret)),
            next: done,
            span,
        });
        wrapper.block_mut(done).set_term(Terminator::Return {
            value: Operand::Copy(Place::local(ret).field(field)),
            span,
        });
        m.add_function(wrapper);
    }
}

#[test]
fn only_private_arithmetic_pairs_defer_nan_checks() {
    let mut module = Module::new("pair");
    pair(&mut module, "arithmetic", false, false);
    pair(&mut module, "payload", true, false);
    pair(&mut module, "escaping", false, true);
    verify_all(&mut module).expect("verified tuple MIR");
    let opts = CodegenOptions {
        opt_level: OptLevel::O3,
        profile: BuildProfile::Release,
        tree_shake: false,
        ..Default::default()
    };
    let ir = emit_module(&module, &opts).expect("emit").llvm_ir;
    let checks = |name: &str| {
        let body = ir
            .split(&format!("@{name}("))
            .nth(1)
            .expect("function")
            .split("\n}")
            .next()
            .expect("body");
        for flag in [
            " fast ",
            " nnan ",
            " ninf ",
            " nsz ",
            " reassoc ",
            " contract ",
            " arcp ",
            " afn ",
        ] {
            assert!(!body.contains(flag), "unexpected flag {flag}");
        }
        body.matches("fcmp uno").count() + body.matches("icmp ugt i64").count()
    };
    assert!(checks("escaping") > 2);
    assert!(checks("payload") > 2);
    assert_eq!(checks("arithmetic"), 2);
    let harness = r#"
#include <stdint.h>
#include <string.h>
extern double arithmetic_0(double), arithmetic_1(double), payload_1(double);
static uint64_t bits(double x){uint64_t u; memcpy(&u,&x,sizeof u); return u;}
static double value(uint64_t u){double x; memcpy(&x,&u,sizeof x); return x;}
int main(void) {
    uint64_t nan = UINT64_C(0x7ff8000000000000);
    if (bits(arithmetic_0(-1.0)) != nan || bits(arithmetic_1(0.0)) != nan) return 1;
    if (bits(arithmetic_0(-0.0)) != UINT64_C(0x8000000000000000)) return 2;
    if (bits(arithmetic_0(4.0)) != bits(2.0) || bits(arithmetic_1(-4.0)) != bits(1.0)) return 3;
    if (bits(arithmetic_0(value(UINT64_C(0x7ff0000000000000)))) != UINT64_C(0x7ff0000000000000)) return 4;
    uint64_t payloads[] = {UINT64_C(0xfff8123456789012),UINT64_C(0x7ff0000000000001),UINT64_C(0xfff0000000000001)};
    for (int i=0;i<3;i++) {
        double x = value(payloads[i]);
        if (bits(arithmetic_0(x)) != nan || bits(arithmetic_1(x)) != nan) return 5;
        if (bits(payload_1(x)) != payloads[i]) return 6;
    }
    return 0;
}
"#;
    let path = std::env::temp_dir().join(format!("slime-pair-{}", std::process::id()));
    let bin = compile_native(&ir, &path, &opts, Some(harness)).expect("compile");
    assert!(std::process::Command::new(&bin.path)
        .status()
        .expect("run")
        .success());
}
