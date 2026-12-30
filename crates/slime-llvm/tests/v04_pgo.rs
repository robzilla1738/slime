//! End-to-end tests for V04 profile-guided optimization.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_llvm::driver::compile_native;
use slime_llvm::emit::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_llvm::profile::{
    merge_profiles, parse_profile_or_recording, validate_profile_for_target, PgoMode,
};
use slime_mir::opt::ProfileData;
use slime_mir::{
    BasicBlock, BinOp, BlockId, BuildProfile, CastKind, ConstValue, FuncId, Function, LocalDecl,
    LocalId, Module, Operand, Place, Rvalue, Span, Statement, Terminator, Type,
};

fn temp_dir(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("slime_v04_{tag}_{}_{n}", std::process::id()));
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

fn make_slmrun02(target_triple: &str, funcs: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"SLMRUN02");
    let hdr = format!(r#"{{"target_triple":"{target_triple}","complete":true}}"#);
    out.extend_from_slice(&(hdr.len() as u32).to_le_bytes());
    out.extend_from_slice(&fnv1a64(hdr.as_bytes()).to_le_bytes());
    out.extend_from_slice(hdr.as_bytes());
    for (i, func) in funcs.iter().enumerate() {
        let seq = (i as u64) + 1;
        let kind: u16 = 6;
        let body = format!(
            r#"{{"seq":{seq},"span":{{"line":10,"col":4,"file":"main.slime","func":"{func}"}}}}"#
        );
        let mut csum_buf = Vec::new();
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

fn build_pgo_test_module() -> Module {
    let s = Span::synthetic();
    let mut m = Module::new("v04_pgo_mod");

    // Internal helper `dispatch(mode: i32, x: i64) -> i64`:
    // branches on mode == 0 (hot path) vs otherwise, with a loop back-edge so
    // V02's acyclic `cross_pkg_inline` leaves it as a real call target for PGO.
    let mut dispatch = Function::new("dispatch", Type::I64, s);
    dispatch.is_pub = false;
    dispatch.param_count = 2;
    dispatch.locals = vec![
        local(0, "mode", Type::I32, false, s),
        local(1, "x", Type::I64, false, s),
        local(2, "is_zero", Type::Bool, false, s),
        local(3, "res", Type::I64, true, s),
        local(4, "iter", Type::I32, true, s),
        local(5, "cont", Type::Bool, false, s),
    ];
    dispatch.blocks = vec![
        BasicBlock {
            id: BlockId(0),
            stmts: vec![
                Statement::Assign {
                    place: Place::local(LocalId(4)),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
                    span: s,
                },
                Statement::Assign {
                    place: Place::local(LocalId(2)),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::Eq,
                        lhs: Operand::Copy(Place::local(LocalId(0))),
                        rhs: Operand::Const(ConstValue::I32(0)),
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
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::WrapAdd,
                    lhs: Operand::Copy(Place::local(LocalId(1))),
                    rhs: Operand::Const(ConstValue::I64(7)),
                },
                span: s,
            }],
            terminator: Terminator::Goto(BlockId(3)),
        },
        BasicBlock {
            id: BlockId(2),
            stmts: vec![Statement::Assign {
                place: Place::local(LocalId(3)),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::WrapMul,
                    lhs: Operand::Copy(Place::local(LocalId(1))),
                    rhs: Operand::Const(ConstValue::I64(3)),
                },
                span: s,
            }],
            terminator: Terminator::Goto(BlockId(3)),
        },
        BasicBlock {
            id: BlockId(3),
            stmts: vec![
                Statement::Assign {
                    place: Place::local(LocalId(4)),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::WrapAdd,
                        lhs: Operand::Copy(Place::local(LocalId(4))),
                        rhs: Operand::Const(ConstValue::I32(1)),
                    },
                    span: s,
                },
                Statement::Assign {
                    place: Place::local(LocalId(5)),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::Lt,
                        lhs: Operand::Copy(Place::local(LocalId(4))),
                        rhs: Operand::Const(ConstValue::I32(1)),
                    },
                    span: s,
                },
            ],
            terminator: Terminator::Branch {
                cond: Operand::Copy(Place::local(LocalId(5))),
                then_block: BlockId(3),
                else_block: BlockId(4),
                span: s,
            },
        },
        BasicBlock {
            id: BlockId(4),
            stmts: Vec::new(),
            terminator: Terminator::Return { value: Operand::Copy(Place::local(LocalId(3))), span: s },
        },
    ];
    m.add_function(dispatch);

    // Internal helper `float_sign_bits(v: f64) -> u64` preserving -0.0 vs +0.0 vs NaN payloads.
    // Includes a trivial loop back-edge so it stays a distinct call target for PGO testing.
    let mut fbits = Function::new("float_sign_bits", Type::U64, s);
    fbits.is_pub = false;
    fbits.param_count = 1;
    fbits.locals = vec![
        local(0, "v", Type::F64, false, s),
        local(1, "b", Type::U64, false, s),
        local(2, "z", Type::Bool, false, s),
        local(3, "r", Type::U64, true, s),
        local(4, "iter", Type::I32, true, s),
        local(5, "cont", Type::Bool, false, s),
    ];
    fbits.blocks = vec![
        BasicBlock {
            id: BlockId(0),
            stmts: vec![
                Statement::Assign {
                    place: Place::local(LocalId(4)),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
                    span: s,
                },
                Statement::Assign {
                    place: Place::local(LocalId(1)),
                    rvalue: Rvalue::Cast {
                        kind: CastKind::F64ToBits,
                        operand: Operand::Copy(Place::local(LocalId(0))),
                    },
                    span: s,
                },
                Statement::Assign {
                    place: Place::local(LocalId(2)),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::Eq,
                        lhs: Operand::Copy(Place::local(LocalId(1))),
                        rhs: Operand::Const(ConstValue::U64(0)),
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
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
                span: s,
            }],
            terminator: Terminator::Goto(BlockId(3)),
        },
        BasicBlock {
            id: BlockId(2),
            stmts: vec![Statement::Assign {
                place: Place::local(LocalId(3)),
                rvalue: Rvalue::Use(Operand::Copy(Place::local(LocalId(1)))),
                span: s,
            }],
            terminator: Terminator::Goto(BlockId(3)),
        },
        BasicBlock {
            id: BlockId(3),
            stmts: vec![
                Statement::Assign {
                    place: Place::local(LocalId(4)),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::WrapAdd,
                        lhs: Operand::Copy(Place::local(LocalId(4))),
                        rhs: Operand::Const(ConstValue::I32(1)),
                    },
                    span: s,
                },
                Statement::Assign {
                    place: Place::local(LocalId(5)),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::Lt,
                        lhs: Operand::Copy(Place::local(LocalId(4))),
                        rhs: Operand::Const(ConstValue::I32(1)),
                    },
                    span: s,
                },
            ],
            terminator: Terminator::Branch {
                cond: Operand::Copy(Place::local(LocalId(5))),
                then_block: BlockId(3),
                else_block: BlockId(4),
                span: s,
            },
        },
        BasicBlock {
            id: BlockId(4),
            stmts: Vec::new(),
            terminator: Terminator::Return { value: Operand::Copy(Place::local(LocalId(3))), span: s },
        },
    ];
    m.add_function(fbits);

    // Cold helper never called in training.
    let mut cold_fn = Function::new("never_called", Type::I64, s);
    cold_fn.is_pub = false;
    cold_fn.param_count = 1;
    cold_fn.locals = vec![local(0, "x", Type::I64, false, s)];
    cold_fn.blocks = vec![BasicBlock {
        id: BlockId(0),
        stmts: Vec::new(),
        terminator: Terminator::Return {
            value: Operand::Copy(Place::local(LocalId(0))),
            span: s,
        },
    }];
    m.add_function(cold_fn);

    // Public wrappers exported for the C harness.
    let mut pub_dispatch = Function::new("run_dispatch", Type::I64, s);
    pub_dispatch.is_pub = true;
    pub_dispatch.param_count = 2;
    pub_dispatch.locals = vec![
        local(0, "mode", Type::I32, false, s),
        local(1, "x", Type::I64, false, s),
        local(2, "r", Type::I64, true, s),
    ];
    pub_dispatch.blocks = vec![
        BasicBlock {
            id: BlockId(0),
            stmts: Vec::new(),
            terminator: Terminator::Call {
                callee: Operand::FuncRef(FuncId(0)),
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
            terminator: Terminator::Return { value: Operand::Copy(Place::local(LocalId(2))), span: s },
        },
    ];
    m.add_function(pub_dispatch);

    let mut pub_fbits = Function::new("run_fbits", Type::U64, s);
    pub_fbits.is_pub = true;
    pub_fbits.param_count = 1;
    pub_fbits.locals = vec![
        local(0, "v", Type::F64, false, s),
        local(1, "r", Type::U64, true, s),
    ];
    pub_fbits.blocks = vec![
        BasicBlock {
            id: BlockId(0),
            stmts: Vec::new(),
            terminator: Terminator::Call {
                callee: Operand::FuncRef(FuncId(1)),
                args: vec![Operand::Copy(Place::local(LocalId(0)))],
                dst: Some(Place::local(LocalId(1))),
                next: BlockId(1),
                span: s,
            },
        },
        BasicBlock {
            id: BlockId(1),
            stmts: Vec::new(),
            terminator: Terminator::Return { value: Operand::Copy(Place::local(LocalId(1))), span: s },
        },
    ];
    m.add_function(pub_fbits);

    let mut pub_cold = Function::new("run_cold", Type::I64, s);
    pub_cold.is_pub = true;
    pub_cold.param_count = 1;
    pub_cold.locals = vec![
        local(0, "x", Type::I64, false, s),
        local(1, "r", Type::I64, true, s),
    ];
    pub_cold.blocks = vec![
        BasicBlock {
            id: BlockId(0),
            stmts: Vec::new(),
            terminator: Terminator::Call {
                callee: Operand::FuncRef(FuncId(2)),
                args: vec![Operand::Copy(Place::local(LocalId(0)))],
                dst: Some(Place::local(LocalId(1))),
                next: BlockId(1),
                span: s,
            },
        },
        BasicBlock {
            id: BlockId(1),
            stmts: Vec::new(),
            terminator: Terminator::Return { value: Operand::Copy(Place::local(LocalId(1))), span: s },
        },
    ];
    m.add_function(pub_cold);

    m.entry_points = vec![FuncId(3), FuncId(4), FuncId(5)];
    m
}

#[test]
fn recording_parser_validates_and_rejects_corruption() {
    let raw = make_slmrun02("arm64-apple-darwin", &["execute_checkout", "execute_checkout", "query_state_reply"]);
    let prof = parse_profile_or_recording(&raw, "arm64-apple-darwin", "0.1.0")
        .expect("valid SLMRUN02 must parse");
    assert_eq!(prof.func_count("execute_checkout"), 2);
    assert_eq!(prof.func_count("query_state_reply"), 1);
    assert!(validate_profile_for_target(&prof, "arm64-apple-darwin").is_ok());
    assert!(validate_profile_for_target(&prof, "x86_64-pc-linux-gnu").is_err());

    // Tampered frame byte fails closed.
    let mut bad = raw.clone();
    let last = bad.len() - 1;
    bad[last] ^= 0x01;
    assert!(parse_profile_or_recording(&bad, "arm64-apple-darwin", "0.1.0").is_err());

    // Truncated trailing bytes fail closed.
    assert!(parse_profile_or_recording(&raw[..raw.len() - 3], "arm64-apple-darwin", "0.1.0").is_err());

    // SLMRNG01 directs caller to slime-replay recovery instead of silently ignoring.
    let ring_err = parse_profile_or_recording(b"SLMRNG01extra", "arm64-apple-darwin", "0.1.0")
        .expect_err("SLMRNG01 must fail closed in slime-llvm");
    assert!(ring_err.contains("SLMRNG01"));

    // Merging combines counts deterministically and rejects mismatched triples.
    let mut other = ProfileData::new("arm64-apple-darwin", "0.1.0");
    other.record_func("execute_checkout", 5);
    let merged = merge_profiles(&[prof.clone(), other]).expect("merge compatible");
    assert_eq!(merged.func_count("execute_checkout"), 7);
    let wrong = ProfileData::new("x86_64-pc-linux-gnu", "0.1.0");
    assert!(merge_profiles(&[prof, wrong]).is_err());

    // Tampered text profile fails SHA-256 verification.
    let text = merged.encode_text();
    let tampered = text.replacen("execute_checkout 7", "execute_checkout 99", 1);
    assert!(parse_profile_or_recording(tampered.as_bytes(), "arm64-apple-darwin", "0.1.0").is_err());
}

#[test]
fn pgo_roundtrip_instrument_specialize_layout_and_ieee754() {
    let m = build_pgo_test_module();
    let off_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        profile: BuildProfile::Release,
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let off_em = emit_module(&m, &off_opts).expect("emit off");
    assert!(!off_em.llvm_ir.contains("__slime_pgo_"));
    assert!(!off_em.llvm_ir.contains("function_entry_count"));

    let gen_opts = CodegenOptions {
        pgo: PgoMode::Generate,
        ..off_opts.clone()
    };
    let gen_em = emit_module(&m, &gen_opts).expect("emit generate");
    assert!(gen_em.llvm_ir.contains("@__slime_pgo_fn_counts"));
    assert!(gen_em.llvm_ir.contains("@__slime_pgo_record_val"));

    let dir = temp_dir("roundtrip");
    let train_harness = r#"
#include <stdint.h>
#include <string.h>
extern int64_t run_dispatch(int32_t, int64_t);
extern uint64_t run_fbits(double);
int main(void) {
    int64_t acc = 0;
    for (int i = 0; i < 64; ++i) {
        acc += run_dispatch(0, i);
        double z = 0.0;
        acc += (int64_t)run_fbits(z);
    }
    acc += run_dispatch(1, 5);
    return acc == 0 ? 1 : 0;
}
"#;
    let gen_bin = dir.join("train_bin");
    compile_native(&gen_em.llvm_ir, &gen_bin, &gen_opts, Some(train_harness))
        .expect("compile instrumented binary");
    let pgo_path = dir.join("day1.pgo");
    let status = Command::new(&gen_bin)
        .env("SLIME_PGO_OUT", &pgo_path)
        .status()
        .expect("run training binary");
    assert!(status.success());

    let pgo_text = fs::read_to_string(&pgo_path).expect("read generated profile");
    let prof = ProfileData::decode_text(&pgo_text)
        .expect("C11 SHA-256 and canonical encoding must match Rust decode_text");
    assert_eq!(prof.func_count("dispatch"), 65);
    assert_eq!(prof.func_count("float_sign_bits"), 64);
    assert_eq!(prof.func_count("never_called"), 0);
    assert_eq!(prof.hot_const_arg("dispatch", 0, 16), Some(("i32:0", 64)));
    assert_eq!(
        prof.hot_const_arg("float_sign_bits", 0, 16),
        Some(("f64:0x0000000000000000", 64))
    );

    let use_opts = CodegenOptions {
        pgo: PgoMode::Use(prof),
        ..off_opts
    };
    let use_em = emit_module(&m, &use_opts).expect("emit pgo-use");
    assert!(use_em.llvm_ir.contains("function_entry_count"));
    assert!(use_em.llvm_ir.contains("branch_weights"));
    assert!(use_em.llvm_ir.contains("__pgo_val_"));
    assert!(use_em.llvm_ir.contains("cold noinline"));
    // Hot function must appear before cold function in emission order.
    let hot_pos = use_em.llvm_ir.find("define internal i64 @dispatch(").expect("dispatch defined");
    let cold_pos = use_em.llvm_ir.find("define internal i64 @never_called(").expect("never_called defined");
    assert!(hot_pos < cold_pos, "hot function must be emitted before cold function");
    // Strict IEEE-754: zero fast-math flags.
    for bad_flag in [" nnan ", " ninf ", " nsz ", " reassoc ", " contract ", " arcp ", " afn ", " fast "] {
        assert!(!use_em.llvm_ir.contains(bad_flag), "forbidden fast-math flag {bad_flag}");
    }

    // Verify tuned binary gives bit-exact answers on Day-2 unseen inputs,
    // including -0.0 and distinct NaN payloads vs +0.0!
    let verify_harness = r#"
#include <stdint.h>
#include <stdio.h>
#include <string.h>
extern int64_t run_dispatch(int32_t, int64_t);
extern uint64_t run_fbits(double);
extern int64_t run_cold(int64_t);
static double from_bits(uint64_t b) {
    double d;
    memcpy(&d, &b, sizeof(d));
    return d;
}
int main(void) {
    if (run_dispatch(0, 10) != 17) return 10;
    if (run_dispatch(1, 10) != 30) return 11;
    if (run_dispatch(-99, 10) != 30) return 12;
    if (run_cold(42) != 42) return 13;
    if (run_fbits(from_bits(0x0000000000000000ULL)) != 0x0000000000000000ULL) return 20;
    if (run_fbits(from_bits(0x8000000000000000ULL)) != 0x8000000000000000ULL) return 21;
    if (run_fbits(from_bits(0x7ff8000000000001ULL)) != 0x7ff8000000000001ULL) return 22;
    if (run_fbits(from_bits(0x7ff8000000000002ULL)) != 0x7ff8000000000002ULL) return 23;
    return 0;
}
"#;
    let tuned_bin = dir.join("tuned_bin");
    compile_native(&use_em.llvm_ir, &tuned_bin, &use_opts, Some(verify_harness))
        .expect("compile pgo-tuned binary");
    let v_status = Command::new(&tuned_bin).status().expect("run tuned binary");
    assert!(v_status.success(), "tuned binary verification failed: {v_status}");

    fs::remove_dir_all(&dir).expect("cleanup temp dir");
}
