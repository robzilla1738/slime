//! Blind Phase-2 adversarial tests for `crates/slime-llvm/src/ops/overflow_elide.rs`.
//!
//! Verifies that `emit_module` at `OptLevel::O3` does NOT unsafely rewrite
//! `CheckedAdd` to `WrapAdd` across:
//! 1. Stale `preds_cmp` after overwriting the boolean condition or its operands
//! 2. `Statement::Swap` swapping an unbounded value into a previously bounded local
//! 3. `Terminator::Call` writing directly into a previously bounded local
//! 4. Pure counting loops containing an extra `CheckedAdd` with a wider bound than `acc_delta`

use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::{
    verify_all, BasicBlock, BinOp, BlockId, ConstValue, FuncId, Function, LocalDecl, LocalId,
    Module, Operand, Place, Rvalue, Span, Statement, Terminator, Type,
};

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

fn local(id: u32, ty: Type, name: &str, mutable: bool, is_temporary: bool) -> LocalDecl {
    LocalDecl { id: LocalId(id), is_temporary, name: name.into(), ty, mutable, span: Span::synthetic() }
}

fn compile_and_check_trap(module: &mut Module, c_harness: &str, cases: &[(&str, &str)]) -> Vec<String> {
    verify_all(module).expect("MIR must be valid");
    let n = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("l07_mir_ovf_{}_{n}", std::process::id()));
    fs::create_dir_all(&dir).expect("mkdir");
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(module, &opts).expect("emit O3");
    let bin = compile_native(&ir.llvm_ir, &dir.join("mir_ovf"), &opts, Some(c_harness)).expect("link");
    let mut failures = Vec::new();
    for (arg, label) in cases {
        let out = Command::new(&bin.path).arg(arg).output().expect("run");
        if out.status.success() {
            failures.push(format!("{label}: exited 0 ({})", String::from_utf8_lossy(&out.stdout).trim()));
        }
    }
    let _ = fs::remove_dir_all(&dir);
    failures
}

#[test]
fn o3_overflow_elision_must_preserve_traps_across_stale_preds_swap_and_call() {
    let s = Span::synthetic();
    let mut m = Module::new("ovf_elide_adv");

    // 1. stale_pred(x: i32, flag: bool) -> i32:
    //    c = x < 10; c = flag; if c { x + 1 } else { 0 }
    let f0 = Function {
        id: FuncId(0),
        name: "stale_pred".into(),
        locals: vec![
            local(0, Type::I32, "x", false, false),
            local(1, Type::Bool, "flag", false, false),
            local(2, Type::Bool, "c", true, false),
            local(3, Type::I32, "ret", true, false),
        ],
        param_count: 2,
        param_takes: vec![],
        carried_transfer: vec![],
        ret_ty: Type::I32,
        blocks: vec![
            BasicBlock {
                id: BlockId(0),
                stmts: vec![
                    Statement::Assign {
                        place: Place::local(LocalId(2)),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::Lt,
                            lhs: Operand::copy_local(LocalId(0)),
                            rhs: Operand::Const(ConstValue::I32(10)),
                        },
                        span: s,
                    },
                    Statement::Assign {
                        place: Place::local(LocalId(2)),
                        rvalue: Rvalue::Use(Operand::copy_local(LocalId(1))),
                        span: s,
                    },
                ],
                terminator: Terminator::Branch {
                    cond: Operand::copy_local(LocalId(2)),
                    then_block: BlockId(1),
                    else_block: BlockId(2),
                    span: s,
                },
            },
            BasicBlock {
                id: BlockId(1),
                stmts: vec![Statement::Assign {
                    place: Place::local(LocalId(3)),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::CheckedAdd,
                        lhs: Operand::copy_local(LocalId(0)),
                        rhs: Operand::Const(ConstValue::I32(1)),
                    },
                    span: s,
                }],
                terminator: Terminator::Return { value: Operand::copy_local(LocalId(3)), span: s },
            },
            BasicBlock {
                id: BlockId(2),
                stmts: vec![],
                terminator: Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: s },
            },
        ],
        entry_block: BlockId(0),
        is_pub: true,
        is_no_alloc: true,
        step_budget: None,
        is_real_time: false,
        is_may_park: false,
        is_worker_blocking: false,
        is_world_ctor: false,
        is_step: false,
        is_render: false,
        gpu_stage: None,
        needs: Default::default(),
        narrow_views: Default::default(),
        narrow_local_shapes: Default::default(),
        secret_locals: Default::default(),
        call_cleanup: Default::default(),
        trap_cleanup: Default::default(),
        gpu_io: vec![],
        span: s,
        lexical_scopes: vec![],
        return_loan_shared_mask: 0,
        return_loan_mut_mask: 0,
        is_fast_math: false,
        extern_c: None,
        intrinsic: None,
    };

    // 2. swap_overwrite(b: i32) -> i32:
    //    a = 0; swap(a, b); return a + 1
    let f1 = Function {
        id: FuncId(1),
        name: "swap_overwrite".into(),
        locals: vec![
            local(0, Type::I32, "b", true, false),
            local(1, Type::I32, "a", true, false),
            local(2, Type::I32, "ret", true, false),
        ],
        param_count: 1,
        param_takes: vec![],
        carried_transfer: vec![],
        ret_ty: Type::I32,
        blocks: vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![
                Statement::Assign {
                    place: Place::local(LocalId(1)),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
                    span: s,
                },
                Statement::Swap { a: Place::local(LocalId(1)), b: Place::local(LocalId(0)), span: s },
                Statement::Assign {
                    place: Place::local(LocalId(2)),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::CheckedAdd,
                        lhs: Operand::copy_local(LocalId(1)),
                        rhs: Operand::Const(ConstValue::I32(1)),
                    },
                    span: s,
                },
            ],
            terminator: Terminator::Return { value: Operand::copy_local(LocalId(2)), span: s },
        }],
        entry_block: BlockId(0),
        is_pub: true,
        is_no_alloc: true,
        step_budget: None,
        is_real_time: false,
        is_may_park: false,
        is_worker_blocking: false,
        is_world_ctor: false,
        is_step: false,
        is_render: false,
        gpu_stage: None,
        needs: Default::default(),
        narrow_views: Default::default(),
        narrow_local_shapes: Default::default(),
        secret_locals: Default::default(),
        call_cleanup: Default::default(),
        trap_cleanup: Default::default(),
        gpu_io: vec![],
        span: s,
        lexical_scopes: vec![],
        return_loan_shared_mask: 0,
        return_loan_mut_mask: 0,
        is_fast_math: false,
        extern_c: None,
        intrinsic: None,
    };

    // 3. id_i32(v: i32) -> i32 + call_overwrite(v: i32) -> i32:
    //    a = 0; call id_i32(v) -> a; return a + 1
    let f2 = Function {
        id: FuncId(2),
        name: "id_i32".into(),
        locals: vec![local(0, Type::I32, "v", false, false)],
        param_count: 1,
        param_takes: vec![],
        carried_transfer: vec![],
        ret_ty: Type::I32,
        blocks: vec![BasicBlock {
            id: BlockId(0),
            stmts: vec![],
            terminator: Terminator::Return { value: Operand::copy_local(LocalId(0)), span: s },
        }],
        entry_block: BlockId(0),
        is_pub: false,
        is_no_alloc: true,
        step_budget: None,
        is_real_time: false,
        is_may_park: false,
        is_worker_blocking: false,
        is_world_ctor: false,
        is_step: false,
        is_render: false,
        gpu_stage: None,
        needs: Default::default(),
        narrow_views: Default::default(),
        narrow_local_shapes: Default::default(),
        secret_locals: Default::default(),
        call_cleanup: Default::default(),
        trap_cleanup: Default::default(),
        gpu_io: vec![],
        span: s,
        lexical_scopes: vec![],
        return_loan_shared_mask: 0,
        return_loan_mut_mask: 0,
        is_fast_math: false,
        extern_c: None,
        intrinsic: None,
    };
    let f3 = Function {
        id: FuncId(3),
        name: "call_overwrite".into(),
        locals: vec![
            local(0, Type::I32, "v", false, false),
            local(1, Type::I32, "a", true, false),
            local(2, Type::I32, "ret", true, false),
        ],
        param_count: 1,
        param_takes: vec![],
        carried_transfer: vec![],
        ret_ty: Type::I32,
        blocks: vec![
            BasicBlock {
                id: BlockId(0),
                stmts: vec![Statement::Assign {
                    place: Place::local(LocalId(1)),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
                    span: s,
                }],
                terminator: Terminator::Call {
                    callee: Operand::FuncRef(FuncId(2)),
                    args: vec![Operand::copy_local(LocalId(0))],
                    dst: Some(Place::local(LocalId(1))),
                    next: BlockId(1),
                    span: s,
                },
            },
            BasicBlock {
                id: BlockId(1),
                stmts: vec![Statement::Assign {
                    place: Place::local(LocalId(2)),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::CheckedAdd,
                        lhs: Operand::copy_local(LocalId(1)),
                        rhs: Operand::Const(ConstValue::I32(1)),
                    },
                    span: s,
                }],
                terminator: Terminator::Return { value: Operand::copy_local(LocalId(2)), span: s },
            },
        ],
        entry_block: BlockId(0),
        is_pub: true,
        is_no_alloc: true,
        step_budget: None,
        is_real_time: false,
        is_may_park: false,
        is_worker_blocking: false,
        is_world_ctor: false,
        is_step: false,
        is_render: false,
        gpu_stage: None,
        needs: Default::default(),
        narrow_views: Default::default(),
        narrow_local_shapes: Default::default(),
        secret_locals: Default::default(),
        call_cleanup: Default::default(),
        trap_cleanup: Default::default(),
        gpu_io: vec![],
        span: s,
        lexical_scopes: vec![],
        return_loan_shared_mask: 0,
        return_loan_mut_mask: 0,
        is_fast_math: false,
        extern_c: None,
        intrinsic: None,
    };

    // 4. counting_loop_dead_larger_add(n: i32) -> i32:
    //    i = 0; acc = 0; while i < n { d = i & 255; d1 = i & 1; t_big = acc + d; t_small = acc + d1; acc = t_small; i = i + 1 }
    //    Wait: `t_big` is NOT assigned to `acc`, yet `try_guard_counting_loop` pushes it to `fast_stmts_indices`
    //    and overwrites `acc_delta` with `Const(1)` from `t_small`!
    //    With n = 2_147_483_647? Better: use u32 or i32 with acc_init = i32::MAX - 10!
    //    With acc_init = i32::MAX - 10, n = 5, d = 255:
    //    Iteration 0: i = 0, d = 0, d1 = 0, t_big = MAX - 10, acc = MAX - 10
    //    Iteration 1: i = 1, d = 1, d1 = 1, t_big = MAX - 9, acc = MAX - 9
    //    ... wait: at i = 11 (n = 12): d = 11, t_big = acc + 11 > MAX -> MUST TRAP!
    //    Wait: with n = 12, acc = MAX - 10 + (0+1+...+10) = MAX + 45 > MAX, so use d = i & 255 and n = 10:
    //    Actually acc_init = i32::MAX - 10, headroom = 10, d1 = i & 1, max_n = 10 / 1 = 10.
    //    At i = 0..10: acc reaches MAX - 10 + 0+1+0+1+0+1+0+1+0 = MAX - 6.
    //    Wait: at i = 7, d = 7, t_big = (MAX - 7) + 7 = MAX; at i = 9, acc = MAX - 6, d = 9, t_big = MAX + 3 -> TRAPS!
    let f4 = Function {
        id: FuncId(4),
        name: "loop_dead_wider_add".into(),
        locals: vec![
            local(0, Type::I32, "n", false, false),
            local(1, Type::I32, "i", true, false),
            local(2, Type::I32, "acc", true, false),
            local(3, Type::Bool, "cond", true, true),
            local(4, Type::I32, "d_big", true, true),
            local(5, Type::I32, "d_small", true, true),
            local(6, Type::I32, "t_big", true, true),
            local(7, Type::I32, "t_small", true, true),
            local(8, Type::I32, "ni", true, true),
        ],
        param_count: 1,
        param_takes: vec![],
        carried_transfer: vec![],
        ret_ty: Type::I32,
        blocks: vec![
            BasicBlock {
                id: BlockId(0),
                stmts: vec![
                    Statement::Assign { place: Place::local(LocalId(1)), rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))), span: s },
                    Statement::Assign { place: Place::local(LocalId(2)), rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(i32::MAX - 10))), span: s },
                ],
                terminator: Terminator::Goto(BlockId(1)),
            },
            BasicBlock {
                id: BlockId(1),
                stmts: vec![Statement::Assign {
                    place: Place::local(LocalId(3)),
                    rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(LocalId(1)), rhs: Operand::copy_local(LocalId(0)) },
                    span: s,
                }],
                terminator: Terminator::Branch { cond: Operand::copy_local(LocalId(3)), then_block: BlockId(2), else_block: BlockId(3), span: s },
            },
            BasicBlock {
                id: BlockId(2),
                stmts: vec![
                    Statement::Assign { place: Place::local(LocalId(4)), rvalue: Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::copy_local(LocalId(1)), rhs: Operand::Const(ConstValue::I32(255)) }, span: s },
                    Statement::Assign { place: Place::local(LocalId(6)), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(LocalId(2)), rhs: Operand::copy_local(LocalId(4)) }, span: s },
                    Statement::Assign { place: Place::local(LocalId(5)), rvalue: Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::copy_local(LocalId(1)), rhs: Operand::Const(ConstValue::I32(1)) }, span: s },
                    Statement::Assign { place: Place::local(LocalId(7)), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(LocalId(2)), rhs: Operand::copy_local(LocalId(5)) }, span: s },
                    Statement::Assign { place: Place::local(LocalId(2)), rvalue: Rvalue::Use(Operand::copy_local(LocalId(7))), span: s },
                    Statement::Assign { place: Place::local(LocalId(8)), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(LocalId(1)), rhs: Operand::Const(ConstValue::I32(1)) }, span: s },
                    Statement::Assign { place: Place::local(LocalId(1)), rvalue: Rvalue::Use(Operand::copy_local(LocalId(8))), span: s },
                ],
                terminator: Terminator::Goto(BlockId(1)),
            },
            BasicBlock {
                id: BlockId(3),
                stmts: vec![],
                terminator: Terminator::Return { value: Operand::copy_local(LocalId(2)), span: s },
            },
        ],
        entry_block: BlockId(0),
        is_pub: true,
        is_no_alloc: true,
        step_budget: None,
        is_real_time: false,
        is_may_park: false,
        is_worker_blocking: false,
        is_world_ctor: false,
        is_step: false,
        is_render: false,
        gpu_stage: None,
        needs: Default::default(),
        narrow_views: Default::default(),
        narrow_local_shapes: Default::default(),
        secret_locals: Default::default(),
        call_cleanup: Default::default(),
        trap_cleanup: Default::default(),
        gpu_io: vec![],
        span: s,
        lexical_scopes: vec![],
        return_loan_shared_mask: 0,
        return_loan_mut_mask: 0,
        is_fast_math: false,
        extern_c: None,
        intrinsic: None,
    };

    m.functions.extend([f0, f1, f2, f3, f4]);

    let c_harness = r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
extern int32_t stale_pred(int32_t, int32_t);
extern int32_t swap_overwrite(int32_t);
extern int32_t call_overwrite(int32_t);
extern int32_t loop_dead_wider_add(int32_t);
int main(int argc, char **argv) {
    int mode = argc > 1 ? atoi(argv[1]) : 0;
    int32_t out = 0;
    if (mode == 0) out = stale_pred(INT32_MAX, 1);
    else if (mode == 1) out = swap_overwrite(INT32_MAX);
    else if (mode == 2) out = call_overwrite(INT32_MAX);
    else if (mode == 3) out = loop_dead_wider_add(10);
    printf("WRAPPED=%d\n", out);
    return 0;
}
"#;
    let failures = compile_and_check_trap(
        &mut m,
        c_harness,
        &[
            ("0", "stale_pred(INT32_MAX, true)"),
            ("1", "swap_overwrite(INT32_MAX)"),
            ("2", "call_overwrite(INT32_MAX)"),
            ("3", "loop_dead_wider_add(10)"),
        ],
    );
    assert!(failures.is_empty(), "O3 overflow_elide unsafely elided traps: {failures:?}");
}
