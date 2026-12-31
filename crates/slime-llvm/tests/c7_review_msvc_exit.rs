//! Ordinary program symbols must not conflict with the CRT registration hook.
use slime_llvm::{emit_module, CodegenOptions, TrapMode};
use slime_mir::{ConstValue, Function, MirIntrinsic, Module, Operand, Span, Terminator, Type};

const MSVC: &str = "x86_64-pc-windows-msvc";

fn scope_program(helper: &str) -> Module {
    let mut module = Module::new("shutdown");
    let span = Span::synthetic();
    for name in [helper, "new_scope"] {
        let mut f = Function::new(name, Type::U64, span);
        if name == "new_scope" {
            f.intrinsic = Some(MirIntrinsic::TaskScopeNew);
            f.is_pub = true;
        }
        let entry = f.add_block();
        f.block_mut(entry).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::U64(99)),
            span,
        });
        module.add_function(f);
    }
    let mut caller = Function::new("probe", Type::U64, span);
    caller.is_pub = true;
    let result = caller.add_local("result", Type::U64, false, span);
    let begin = caller.add_block();
    let end = caller.add_block();
    caller.block_mut(begin).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(0)),
        args: vec![],
        dst: Some(slime_mir::Place::local(result)),
        next: end,
        span,
    });
    caller.block_mut(end).set_term(Terminator::Return {
        value: Operand::copy_local(result),
        span,
    });
    module.add_function(caller);
    module
}

fn scope_module(triple: &str, trap_mode: TrapMode, helper: &str) -> String {
    emit_module(
        &scope_program(helper),
        &CodegenOptions {
            native_triple: triple.into(),
            trap_mode,
            tree_shake: false,
            ..Default::default()
        },
    )
    .expect("emit")
    .llvm_ir
}

#[test]
fn user_helper_and_crt_callback_do_not_share_one_symbol() {
    let ir = scope_module(MSVC, TrapMode::TrapCode, "atexit");
    let declarations = ir
        .lines()
        .filter(|line| {
            (line.starts_with("declare ") || line.starts_with("define "))
                && line.contains("@atexit(")
        })
        .collect::<Vec<_>>();
    assert!(declarations.len() <= 1, "{declarations:?}");
    let helper = ir
        .split_once("ret i64 99")
        .expect("ordinary helper")
        .0
        .rsplit_once("define ")
        .expect("helper definition")
        .1
        .lines()
        .next()
        .expect("header")
        .split_once('@')
        .expect("symbol")
        .1
        .split_once('(')
        .expect("parameters")
        .0;
    let caller = ir
        .split_once("@probe(")
        .expect("caller")
        .1
        .split_once("\n}")
        .expect("end of caller")
        .0;
    assert!(
        caller.contains(&format!("call i64 @{helper}()")),
        "{caller}"
    );
}

#[test]
fn only_msvc_registers_and_rejects_registration_failure_without_destroying_a_published_pool() {
    for triple in ["x86_64-pc-windows-gnu", "x86_64-unknown-linux-gnu"] {
        let ir = scope_module(triple, TrapMode::TrapCode, "simple");
        assert!(!ir.contains("@atexit("));
        assert!(ir.contains("@llvm.global_dtors"));
    }
    for mode in [
        TrapMode::TrapCode,
        TrapMode::TrapSite,
        TrapMode::Unreachable,
    ] {
        let ir = scope_module(MSVC, mode, "simple");
        assert!(ir.contains("@llvm.global_dtors"));
        let body = ir
            .split_once("define internal ptr @__slime_default_pool(")
            .expect("pool builder")
            .1
            .split_once("\n}")
            .expect("end of function")
            .0;
        let winning = body
            .split_once("won_blk:")
            .expect("winning CAS")
            .1
            .split_once("lost_blk:")
            .expect("losing CAS")
            .0;
        assert!(!winning.contains("call void @slime_task_pool_destroy("));
        assert!(winning.contains("icmp ne ptr %np, null"));
        assert!(winning.contains("icmp eq i32 %rc, 0"));
        assert!(winning.contains("br i1 %registered, label %ready, label %failed"));
        assert!(winning.contains("call void @__slime_trap(i32 5)\n  unreachable"));
        assert!(ir
            .lines()
            .any(|s| (s.starts_with("declare ") || s.starts_with("define "))
                && s.contains("@__slime_trap(")));
    }
}

#[test]
fn crt_name_conflicts_are_diagnosed_only_for_the_affected_runtime() {
    let opts = CodegenOptions {
        native_triple: MSVC.into(),
        tree_shake: false,
        ..Default::default()
    };
    let mut program = scope_program("atexit");
    program.functions[0].is_pub = true;
    let err = emit_module(&program, &opts).expect_err("reserved public symbol");
    assert!(err.to_string().contains("atexit"));
    program.functions[1].intrinsic = None;
    let ordinary = emit_module(&program, &opts).expect("no task runtime");
    assert!(ordinary.llvm_ir.contains("i64 @atexit()"));
    assert!(!ordinary.llvm_ir.contains("declare i32 @atexit("));
    let alias = CodegenOptions {
        export_aliases: vec![("probe".into(), "atexit".into())],
        ..opts
    };
    let err = emit_module(&scope_program("plain"), &alias).expect_err("reserved export alias");
    assert!(err.to_string().contains("atexit"));
}
