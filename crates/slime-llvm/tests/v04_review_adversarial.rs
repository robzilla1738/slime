//! Independent blind adversarial tests for V04 profile-guided optimization.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_llvm::driver::compile_native;
use slime_llvm::emit::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_llvm::profile::{
    merge_profiles, parse_profile_or_recording, summarize_slmrun02, PgoMode,
};
use slime_mir::opt::ProfileData;
use slime_mir::{
    BasicBlock, BinOp, BlockId, BuildProfile, CastKind, ConstValue, FuncId, Function, LocalDecl,
    LocalId, Module, Operand, Place, Projection, Rvalue, Span, Statement, Terminator, Type,
};

fn temp_dir(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("slime_v04_adv_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    h
}

fn build_slmrun02(hdr: &str, frames: &[(u64, u16, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"SLMRUN02");
    out.extend_from_slice(&(hdr.len() as u32).to_le_bytes());
    out.extend_from_slice(&fnv1a64(hdr.as_bytes()).to_le_bytes());
    out.extend_from_slice(hdr.as_bytes());
    for &(seq, kind, body) in frames {
        let mut csum_buf = Vec::with_capacity(10 + body.len());
        csum_buf.extend_from_slice(&seq.to_le_bytes());
        csum_buf.extend_from_slice(&kind.to_le_bytes());
        csum_buf.extend_from_slice(body.as_bytes());
        let csum = fnv1a64(&csum_buf);
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&seq.to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&csum.to_le_bytes());
        out.extend_from_slice(body.as_bytes());
    }
    out
}

fn local(id: u32, name: &str, ty: Type, mutable: bool, span: Span) -> LocalDecl {
    LocalDecl {
        id: LocalId(id),
        name: name.into(),
        ty,
        mutable,
        is_temporary: false,
        span,
    }
}

fn wrap_pub_i32_2(m: &mut Module, name: &str, target: FuncId, s: Span) -> FuncId {
    let mut f = Function::new(name, Type::I32, s);
    f.is_pub = true;
    f.param_count = 2;
    f.locals = vec![
        local(0, "a", Type::I32, false, s),
        local(1, "b", Type::I32, false, s),
        local(2, "r", Type::I32, true, s),
    ];
    f.blocks = vec![
        BasicBlock {
            id: BlockId(0),
            stmts: Vec::new(),
            terminator: Terminator::Call {
                callee: Operand::FuncRef(target),
                args: vec![
                    Operand::Copy(Place::local(LocalId(0))),
                    Operand::Copy(Place::local(LocalId(1))),
                ],
                dst: Some(Place::local(LocalId(2))),
                next: BlockId(1),
                span: s,
            },
        },
        BasicBlock {
            id: BlockId(1),
            stmts: Vec::new(),
            terminator: Terminator::Return {
                value: Operand::Copy(Place::local(LocalId(2))),
                span: s,
            },
        },
    ];
    m.add_function(f)
}

#[test]
fn reject_malformed_incomplete_nonmonotonic_and_wildcard_profiles() {
    // Missing format_version / complete in SLMRUN02 header must fail closed.
    let minimal_hdr = build_slmrun02(
        r#"{"a":1}"#,
        &[(1, 6, r#"{"seq":1,"span":{"func":"handle"}}"#)],
    );
    assert!(
        parse_profile_or_recording(&minimal_hdr, "arm64-apple-darwin", "0.1.0").is_err(),
        "SLMRUN02 header lacking format_version/complete must be rejected"
    );

    // Incomplete recording must fail closed.
    let incomplete = build_slmrun02(
        r#"{"format_version":2,"complete":false,"dropped_events":3,"target_triple":"arm64-apple-darwin"}"#,
        &[(1, 6, r#"{"seq":1,"span":{"func":"handle"}}"#)],
    );
    assert!(
        parse_profile_or_recording(&incomplete, "arm64-apple-darwin", "0.1.0").is_err(),
        "incomplete SLMRUN02 recording must be rejected"
    );

    // Non-JSON payload or unknown RunEventKind must fail closed.
    let bad_kind = build_slmrun02(
        r#"{"format_version":2,"complete":true,"target_triple":"arm64-apple-darwin"}"#,
        &[(1, 999, r#"not-json-at-all"#)],
    );
    assert!(
        parse_profile_or_recording(&bad_kind, "arm64-apple-darwin", "0.1.0").is_err(),
        "SLMRUN02 with unknown kind or non-JSON payload must be rejected"
    );

    // summarize_slmrun02 must reject non-monotonic sequence numbers.
    let non_mono = build_slmrun02(
        r#"{"format_version":2,"complete":true,"target_triple":"arm64-apple-darwin"}"#,
        &[
            (5, 6, r#"{"seq":5,"span":{"func":"handle"}}"#),
            (3, 6, r#"{"seq":3,"span":{"func":"handle"}}"#),
        ],
    );
    assert!(
        summarize_slmrun02(&non_mono).is_err(),
        "summarize_slmrun02 must reject non-monotonic seq"
    );

    // Wildcard "local" / "" must not transitively merge incompatible architectures.
    let mut local_prof = ProfileData::new("local", "0.1.0");
    local_prof.record_func("hot", 10);
    let mut arm_prof = ProfileData::new("arm64-apple-darwin", "0.1.0");
    arm_prof.record_func("hot", 20);
    let mut x86_prof = ProfileData::new("x86_64-pc-linux-gnu", "0.1.0");
    x86_prof.record_func("hot", 30);
    assert!(
        merge_profiles(&[local_prof, arm_prof.clone(), x86_prof.clone()]).is_err(),
        "merge_profiles must not mix arm64 and x86_64 via leading local wildcard"
    );
    let mut empty_prof = ProfileData::new("", "0.1.0");
    empty_prof.record_func("hot", 5);
    assert!(
        merge_profiles(&[empty_prof, arm_prof, x86_prof]).is_err(),
        "merge_profiles must not mix arm64 and x86_64 via leading empty wildcard"
    );
}

#[test]
fn specialize_invalidates_entry_copies_on_borrow_and_swap() {
    let s = Span::synthetic();
    let mut m = Module::new("v04_adv_invalidation");

    // copy_and_borrow(flag, alt): x = flag; r = &mut x; *r = alt; return if x == 0 { 100 } else { 200 }
    let mut f_borrow = Function::new("copy_and_borrow", Type::I32, s);
    f_borrow.is_pub = false;
    f_borrow.param_count = 2;
    f_borrow.locals = vec![
        local(0, "flag", Type::I32, false, s),
        local(1, "alt", Type::I32, false, s),
        local(2, "x", Type::I32, true, s),
        local(
            3,
            "r",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::I32),
            },
            false,
            s,
        ),
        local(4, "cond", Type::Bool, false, s),
    ];
    f_borrow.blocks = vec![
        BasicBlock {
            id: BlockId(0),
            stmts: vec![
                Statement::Assign {
                    place: Place::local(LocalId(2)),
                    rvalue: Rvalue::Use(Operand::Copy(Place::local(LocalId(0)))),
                    span: s,
                },
                Statement::Assign {
                    place: Place::local(LocalId(3)),
                    rvalue: Rvalue::Borrow {
                        mutable: true,
                        place: Place::local(LocalId(2)),
                    },
                    span: s,
                },
                Statement::Assign {
                    place: Place {
                        local: LocalId(3),
                        projections: vec![Projection::Deref],
                    },
                    rvalue: Rvalue::Use(Operand::Copy(Place::local(LocalId(1)))),
                    span: s,
                },
                Statement::Assign {
                    place: Place::local(LocalId(4)),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::Eq,
                        lhs: Operand::Copy(Place::local(LocalId(2))),
                        rhs: Operand::Const(ConstValue::I32(0)),
                    },
                    span: s,
                },
            ],
            terminator: Terminator::Branch {
                cond: Operand::Copy(Place::local(LocalId(4))),
                then_block: BlockId(1),
                else_block: BlockId(2),
                span: s,
            },
        },
        BasicBlock {
            id: BlockId(1),
            stmts: Vec::new(),
            terminator: Terminator::Return {
                value: Operand::Const(ConstValue::I32(100)),
                span: s,
            },
        },
        BasicBlock {
            id: BlockId(2),
            stmts: Vec::new(),
            terminator: Terminator::Return {
                value: Operand::Const(ConstValue::I32(200)),
                span: s,
            },
        },
    ];
    let borrow_id = m.add_function(f_borrow);

    // copy_and_swap(flag, alt): x = flag; y = alt; swap(x, y); return if x == 0 { 10 } else { 20 }
    let mut f_swap = Function::new("copy_and_swap", Type::I32, s);
    f_swap.is_pub = false;
    f_swap.param_count = 2;
    f_swap.locals = vec![
        local(0, "flag", Type::I32, false, s),
        local(1, "alt", Type::I32, false, s),
        local(2, "x", Type::I32, true, s),
        local(3, "y", Type::I32, true, s),
        local(4, "cond", Type::Bool, false, s),
    ];
    f_swap.blocks = vec![
        BasicBlock {
            id: BlockId(0),
            stmts: vec![
                Statement::Assign {
                    place: Place::local(LocalId(2)),
                    rvalue: Rvalue::Use(Operand::Copy(Place::local(LocalId(0)))),
                    span: s,
                },
                Statement::Assign {
                    place: Place::local(LocalId(3)),
                    rvalue: Rvalue::Use(Operand::Copy(Place::local(LocalId(1)))),
                    span: s,
                },
                Statement::Swap {
                    a: Place::local(LocalId(2)),
                    b: Place::local(LocalId(3)),
                    span: s,
                },
                Statement::Assign {
                    place: Place::local(LocalId(4)),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::Eq,
                        lhs: Operand::Copy(Place::local(LocalId(2))),
                        rhs: Operand::Const(ConstValue::I32(0)),
                    },
                    span: s,
                },
            ],
            terminator: Terminator::Branch {
                cond: Operand::Copy(Place::local(LocalId(4))),
                then_block: BlockId(1),
                else_block: BlockId(2),
                span: s,
            },
        },
        BasicBlock {
            id: BlockId(1),
            stmts: Vec::new(),
            terminator: Terminator::Return {
                value: Operand::Const(ConstValue::I32(10)),
                span: s,
            },
        },
        BasicBlock {
            id: BlockId(2),
            stmts: Vec::new(),
            terminator: Terminator::Return {
                value: Operand::Const(ConstValue::I32(20)),
                span: s,
            },
        },
    ];
    let swap_id = m.add_function(f_swap);

    let pub_b = wrap_pub_i32_2(&mut m, "run_borrow", borrow_id, s);
    let pub_s = wrap_pub_i32_2(&mut m, "run_swap", swap_id, s);
    m.entry_points = vec![pub_b, pub_s];

    let default_opts = CodegenOptions::default();
    let mut prof = ProfileData::new(&default_opts.native_triple, env!("CARGO_PKG_VERSION"));
    prof.record_func("copy_and_borrow", 64);
    prof.record_const_arg("copy_and_borrow", 0, "i32:0", 64);
    prof.record_func("copy_and_swap", 64);
    prof.record_const_arg("copy_and_swap", 0, "i32:0", 64);

    // Emit at O0 so V04 specialize_hot_values directly sees the un-folded borrow and swap.
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        profile: BuildProfile::Dev,
        tree_shake: false,
        pgo: PgoMode::Use(prof),
        ..default_opts
    };
    let em = emit_module(&m, &opts).expect("emit PGO module");
    let harness = r#"
#include <stdint.h>
extern int32_t run_borrow(int32_t, int32_t);
extern int32_t run_swap(int32_t, int32_t);
int main(void) {
    if (run_borrow(0, 1) != 200) return 10;
    if (run_borrow(0, 0) != 100) return 11;
    if (run_swap(0, 1) != 20) return 20;
    if (run_swap(0, 0) != 10) return 21;
    return 0;
}
"#;
    let dir = temp_dir("invalidation");
    let bin = dir.join("inv_bin");
    compile_native(&em.llvm_ir, &bin, &opts, Some(harness)).expect("compile native");
    let status = Command::new(&bin).status().expect("run binary");
    assert!(
        status.success(),
        "stale constant propagated across borrow/swap: {status}"
    );
    fs::remove_dir_all(&dir).expect("cleanup");
}

#[test]
fn specialize_f32_signaling_nan_preserves_exact_bits() {
    let s = Span::synthetic();
    let mut m = Module::new("v04_adv_f32_snan");

    let mut f = Function::new("f32_bits_helper", Type::U32, s);
    f.is_pub = false;
    f.param_count = 1;
    f.locals = vec![
        local(0, "v", Type::F32, false, s),
        local(1, "b", Type::U32, false, s),
        local(2, "z", Type::Bool, false, s),
        local(3, "r", Type::U32, true, s),
    ];
    f.blocks = vec![
        BasicBlock {
            id: BlockId(0),
            stmts: vec![
                Statement::Assign {
                    place: Place::local(LocalId(1)),
                    rvalue: Rvalue::Cast {
                        kind: CastKind::F32ToBits,
                        operand: Operand::Copy(Place::local(LocalId(0))),
                    },
                    span: s,
                },
                Statement::Assign {
                    place: Place::local(LocalId(2)),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::Eq,
                        lhs: Operand::Copy(Place::local(LocalId(1))),
                        rhs: Operand::Const(ConstValue::U32(0)),
                    },
                    span: s,
                },
            ],
            terminator: Terminator::Branch {
                cond: Operand::Copy(Place::local(LocalId(2))),
                then_block: BlockId(1),
                else_block: BlockId(2),
                span: s,
            },
        },
        BasicBlock {
            id: BlockId(1),
            stmts: vec![Statement::Assign {
                place: Place::local(LocalId(3)),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                span: s,
            }],
            terminator: Terminator::Goto(BlockId(3)),
        },
        BasicBlock {
            id: BlockId(2),
            stmts: vec![Statement::Assign {
                place: Place::local(LocalId(3)),
                rvalue: Rvalue::Cast {
                    kind: CastKind::F32ToBits,
                    operand: Operand::Copy(Place::local(LocalId(0))),
                },
                span: s,
            }],
            terminator: Terminator::Goto(BlockId(3)),
        },
        BasicBlock {
            id: BlockId(3),
            stmts: Vec::new(),
            terminator: Terminator::Return {
                value: Operand::Copy(Place::local(LocalId(3))),
                span: s,
            },
        },
    ];
    let hid = m.add_function(f);

    let mut pub_f = Function::new("run_f32_bits", Type::U32, s);
    pub_f.is_pub = true;
    pub_f.param_count = 1;
    pub_f.locals = vec![
        local(0, "v", Type::F32, false, s),
        local(1, "r", Type::U32, true, s),
    ];
    pub_f.blocks = vec![
        BasicBlock {
            id: BlockId(0),
            stmts: Vec::new(),
            terminator: Terminator::Call {
                callee: Operand::FuncRef(hid),
                args: vec![Operand::Copy(Place::local(LocalId(0)))],
                dst: Some(Place::local(LocalId(1))),
                next: BlockId(1),
                span: s,
            },
        },
        BasicBlock {
            id: BlockId(1),
            stmts: Vec::new(),
            terminator: Terminator::Return {
                value: Operand::Copy(Place::local(LocalId(1))),
                span: s,
            },
        },
    ];
    let pid = m.add_function(pub_f);
    m.entry_points = vec![pid];

    let default_opts = CodegenOptions::default();
    let mut prof = ProfileData::new(&default_opts.native_triple, env!("CARGO_PKG_VERSION"));
    prof.record_func("f32_bits_helper", 64);
    prof.record_const_arg("f32_bits_helper", 0, "f32:0x7f800001", 64);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        profile: BuildProfile::Dev,
        tree_shake: false,
        pgo: PgoMode::Use(prof),
        ..default_opts
    };
    let em = emit_module(&m, &opts).expect("emit f32 sNaN module");
    let harness = r#"
#include <stdint.h>
#include <string.h>
extern uint32_t run_f32_bits(float);
static float f32_from_bits(uint32_t b) {
    float f;
    memcpy(&f, &b, sizeof(f));
    return f;
}
int main(void) {
    if (run_f32_bits(f32_from_bits(0x7f800001u)) != 0x7f800001u) return 10;
    if (run_f32_bits(f32_from_bits(0x7fc00001u)) != 0x7fc00001u) return 11;
    if (run_f32_bits(f32_from_bits(0x7fc00002u)) != 0x7fc00002u) return 12;
    if (run_f32_bits(f32_from_bits(0x80000000u)) != 0x80000000u) return 13;
    if (run_f32_bits(f32_from_bits(0x00000000u)) != 0x00000000u) return 14;
    return 0;
}
"#;
    let dir = temp_dir("f32_snan");
    let bin = dir.join("snan_bin");
    compile_native(&em.llvm_ir, &bin, &opts, Some(harness)).expect("compile sNaN native");
    let status = Command::new(&bin).status().expect("run sNaN binary");
    assert!(
        status.success(),
        "f32 signaling NaN bits were altered under PgoMode::Use: {status}"
    );
    fs::remove_dir_all(&dir).expect("cleanup");
}

#[test]
fn entry_count_clamped_and_no_trivial_copy_clone_and_hot_spec_placement() {
    let s = Span::synthetic();
    let mut m = Module::new("v04_adv_metadata");

    // Trivial copy helper must not be cloned by specialize_hot_values.
    let mut trivial = Function::new("trivial_copy", Type::I32, s);
    trivial.is_pub = false;
    trivial.param_count = 1;
    trivial.locals = vec![
        local(0, "mode", Type::I32, false, s),
        local(1, "tmp", Type::I32, false, s),
    ];
    trivial.blocks = vec![BasicBlock {
        id: BlockId(0),
        stmts: vec![Statement::Assign {
            place: Place::local(LocalId(1)),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(LocalId(0)))),
            span: s,
        }],
        terminator: Terminator::Return {
            value: Operand::Copy(Place::local(LocalId(1))),
            span: s,
        },
    }];
    let tid = m.add_function(trivial);

    // Branching helper with dominant mode=0 must emit hot metadata on any clone.
    let mut branchy = Function::new("branchy_hot", Type::I32, s);
    branchy.is_pub = false;
    branchy.param_count = 2;
    branchy.locals = vec![
        local(0, "mode", Type::I32, false, s),
        local(1, "x", Type::I32, false, s),
        local(2, "c", Type::Bool, false, s),
    ];
    branchy.blocks = vec![
        BasicBlock {
            id: BlockId(0),
            stmts: vec![Statement::Assign {
                place: Place::local(LocalId(2)),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::Eq,
                    lhs: Operand::Copy(Place::local(LocalId(0))),
                    rhs: Operand::Const(ConstValue::I32(0)),
                },
                span: s,
            }],
            terminator: Terminator::Branch {
                cond: Operand::Copy(Place::local(LocalId(2))),
                then_block: BlockId(1),
                else_block: BlockId(2),
                span: s,
            },
        },
        BasicBlock {
            id: BlockId(1),
            stmts: Vec::new(),
            terminator: Terminator::Return {
                value: Operand::Copy(Place::local(LocalId(1))),
                span: s,
            },
        },
        BasicBlock {
            id: BlockId(2),
            stmts: Vec::new(),
            terminator: Terminator::Return {
                value: Operand::Const(ConstValue::I32(9)),
                span: s,
            },
        },
    ];
    let bid = m.add_function(branchy);

    let mut cold = Function::new("cold_helper", Type::I32, s);
    cold.is_pub = false;
    cold.param_count = 1;
    cold.locals = vec![local(0, "x", Type::I32, false, s)];
    cold.blocks = vec![BasicBlock {
        id: BlockId(0),
        stmts: Vec::new(),
        terminator: Terminator::Return {
            value: Operand::Copy(Place::local(LocalId(0))),
            span: s,
        },
    }];
    let cid = m.add_function(cold);

    let mut main_fn = Function::new("main", Type::I32, s);
    main_fn.is_pub = true;
    main_fn.locals = vec![
        local(0, "a", Type::I32, true, s),
        local(1, "b", Type::I32, true, s),
        local(2, "c", Type::I32, true, s),
    ];
    main_fn.blocks = vec![
        BasicBlock {
            id: BlockId(0),
            stmts: Vec::new(),
            terminator: Terminator::Call {
                callee: Operand::FuncRef(tid),
                args: vec![Operand::Const(ConstValue::I32(0))],
                dst: Some(Place::local(LocalId(0))),
                next: BlockId(1),
                span: s,
            },
        },
        BasicBlock {
            id: BlockId(1),
            stmts: Vec::new(),
            terminator: Terminator::Call {
                callee: Operand::FuncRef(bid),
                args: vec![
                    Operand::Copy(Place::local(LocalId(0))),
                    Operand::Const(ConstValue::I32(5)),
                ],
                dst: Some(Place::local(LocalId(1))),
                next: BlockId(2),
                span: s,
            },
        },
        BasicBlock {
            id: BlockId(2),
            stmts: Vec::new(),
            terminator: Terminator::Call {
                callee: Operand::FuncRef(cid),
                args: vec![Operand::Copy(Place::local(LocalId(1)))],
                dst: Some(Place::local(LocalId(2))),
                next: BlockId(3),
                span: s,
            },
        },
        BasicBlock {
            id: BlockId(3),
            stmts: Vec::new(),
            terminator: Terminator::Return {
                value: Operand::Copy(Place::local(LocalId(2))),
                span: s,
            },
        },
    ];
    let mid = m.add_function(main_fn);
    m.entry_points = vec![mid];

    let default_opts = CodegenOptions::default();
    let mut prof = ProfileData::new(&default_opts.native_triple, env!("CARGO_PKG_VERSION"));
    prof.record_func("trivial_copy", u64::MAX);
    prof.record_const_arg("trivial_copy", 0, "i32:0", 64);
    prof.record_func("branchy_hot", 100);
    prof.record_const_arg("branchy_hot", 0, "i32:0", 100);
    prof.record_func("cold_helper", 0);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        profile: BuildProfile::Dev,
        tree_shake: false,
        pgo: PgoMode::Use(prof),
        ..default_opts
    };
    let em = emit_module(&m, &opts).expect("emit metadata module");
    assert!(
        !em.llvm_ir.contains("trivial_copy__pgo_val_"),
        "trivial copy with zero folding must not bloat module with a clone"
    );
    assert!(
        !em.llvm_ir.contains(&format!("i64 {}", u64::MAX)),
        "function_entry_count must clamp u64::MAX to <= i64::MAX"
    );
    if let Some(spec_pos) = em.llvm_ir.find("define internal i32 @branchy_hot__pgo_val_") {
        let spec_line = em.llvm_ir[spec_pos..].lines().next().unwrap_or("");
        assert!(
            spec_line.contains("hot") && spec_line.contains("!prof !"),
            "specialized hot clone missing hot/entry_count metadata: {spec_line}"
        );
        let cold_pos = em
            .llvm_ir
            .find("define internal i32 @cold_helper(")
            .expect("cold_helper defined");
        assert!(
            spec_pos < cold_pos,
            "specialized hot clone must be emitted before cold functions"
        );
    }
    for bad_flag in [
        " nnan ",
        " ninf ",
        " nsz ",
        " reassoc ",
        " contract ",
        " arcp ",
        " afn ",
        " fast ",
    ] {
        assert!(
            !em.llvm_ir.contains(bad_flag),
            "forbidden fast-math flag {bad_flag}"
        );
    }
}
