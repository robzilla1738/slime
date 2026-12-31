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
    let hdr = format!(
        r#"{{"format_version":2,"target_triple":"{target_triple}","complete":true,"dropped_events":0}}"#
    );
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

    // Arbitrary checksummed JSON headers/payloads, incomplete recordings, and
    // dropped_events > 0 must all fail closed.
    let make_custom = |hdr: &str, kind: u16, body: &str| {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"SLMRUN02");
        buf.extend_from_slice(&(hdr.len() as u32).to_le_bytes());
        buf.extend_from_slice(&fnv1a64(hdr.as_bytes()).to_le_bytes());
        buf.extend_from_slice(hdr.as_bytes());
        let seq = 1u64;
        let mut cb = Vec::new();
        cb.extend_from_slice(&seq.to_le_bytes());
        cb.extend_from_slice(&kind.to_le_bytes());
        cb.extend_from_slice(body.as_bytes());
        buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
        buf.extend_from_slice(&seq.to_le_bytes());
        buf.extend_from_slice(&kind.to_le_bytes());
        buf.extend_from_slice(&fnv1a64(&cb).to_le_bytes());
        buf.extend_from_slice(body.as_bytes());
        buf
    };
    assert!(parse_profile_or_recording(&make_custom(r#"{"a":1}"#, 6, "{}"), "arm64-apple-darwin", "0.1.0").is_err());
    assert!(parse_profile_or_recording(&make_custom(r#"{"format_version":2,"complete":false}"#, 6, "{}"), "arm64-apple-darwin", "0.1.0").is_err());
    assert!(parse_profile_or_recording(&make_custom(r#"{"format_version":2,"complete":true,"dropped_events":1}"#, 6, "{}"), "arm64-apple-darwin", "0.1.0").is_err());
    assert!(parse_profile_or_recording(&make_custom(r#"{"format_version":2,"complete":true}"#, 6, "not-json-at-all"), "arm64-apple-darwin", "0.1.0").is_err());
    assert!(parse_profile_or_recording(&make_custom(r#"{"format_version":2,"complete":true}"#, 99, "{}"), "arm64-apple-darwin", "0.1.0").is_err());

    // Merging combines counts deterministically and rejects mismatched triples
    // even when bridged by "local".
    let mut other = ProfileData::new("arm64-apple-darwin", "0.1.0");
    other.record_func("execute_checkout", 5);
    let merged = merge_profiles(&[prof.clone(), other]).expect("merge compatible");
    assert_eq!(merged.func_count("execute_checkout"), 7);
    let local_prof = ProfileData::new("local", "0.1.0");
    let wrong = ProfileData::new("x86_64-pc-linux-gnu", "0.1.0");
    assert!(merge_profiles(&[prof.clone(), wrong.clone()]).is_err());
    assert!(merge_profiles(&[local_prof, prof, wrong]).is_err());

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
        .env("LLVM_PROFILE_FILE", dir.join("%p-%m.profraw"))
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
    // Hot function and its specialized clone must both be emitted before cold functions,
    // and the clone must inherit hot/function_entry_count metadata.
    let hot_pos = use_em.llvm_ir.find("define internal i64 @dispatch(").expect("dispatch defined");
    let spec_pos = use_em.llvm_ir.find("@dispatch__pgo_val_").expect("dispatch clone defined");
    let cold_pos = use_em.llvm_ir.find("define internal i64 @never_called(").expect("never_called defined");
    assert!(hot_pos < cold_pos, "hot function must be emitted before cold function");
    assert!(spec_pos < cold_pos, "hot specialized clone must be emitted before cold function");
    let spec_line = use_em
        .llvm_ir
        .lines()
        .find(|l| l.starts_with("define internal i64 @dispatch__pgo_val_"))
        .expect("dispatch clone header");
    assert!(spec_line.contains(" hot") && spec_line.contains("!prof !"), "clone header missing hot/prof: {spec_line}");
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

    assert!(!use_em.llvm_ir.contains("section \".text.hot\""), "must not split .text.hot ELF section");
    assert!(!use_em.llvm_ir.contains("section \".text.unlikely\""), "must not split .text.unlikely ELF section");

    fs::remove_dir_all(&dir).expect("cleanup temp dir");
}

#[test]
fn slmrun01_extracts_real_counts_and_slmrun02_target_triple() {
    let build_slmrun01 = |triple: &str, fidelity: u8, portable: u8, events: &[(u16, u32)]| {
        let mut body = Vec::new();
        body.extend_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&[0u8; 64]); // build_sha256 + iface_sha256
        body.extend_from_slice(&(triple.len() as u32).to_le_bytes());
        body.extend_from_slice(triple.as_bytes());
        body.extend_from_slice(&42u64.to_le_bytes()); // seed
        body.push(fidelity);
        body.push(portable);
        body.extend_from_slice(&4u32.to_le_bytes()); // ring_tasks
        body.extend_from_slice(&4096u32.to_le_bytes()); // ring_bytes_per_task
        body.extend_from_slice(&(events.len() as u32).to_le_bytes());
        for (idx, &(kind, target_id)) in events.iter().enumerate() {
            body.extend_from_slice(&1u32.to_le_bytes()); // task_id
            body.extend_from_slice(&kind.to_le_bytes());
            body.extend_from_slice(&target_id.to_le_bytes());
            body.extend_from_slice(&((idx as u64) + 1).to_le_bytes()); // seq
            body.extend_from_slice(&0u64.to_le_bytes()); // arg_hash
            body.extend_from_slice(&0u64.to_le_bytes()); // value
        }
        let csum = fnv1a64(&body);
        let mut out = Vec::with_capacity(8 + body.len() + 8);
        out.extend_from_slice(b"SLMRUN01");
        out.extend_from_slice(&body);
        out.extend_from_slice(&csum.to_le_bytes());
        out
    };

    let raw = build_slmrun01(
        "x86_64-unknown-linux-gnu",
        0,
        1,
        &[(1, 7), (1, 7), (2, 3), (16, 9)],
    );
    let prof = parse_profile_or_recording(&raw, "arm64-apple-darwin", "0.1.0")
        .expect("valid SLMRUN01 must extract real counts");
    assert_eq!(prof.target_triple, "x86_64-unknown-linux-gnu");
    assert_eq!(prof.func_count("slimerun.cap_call.7"), 2);
    assert_eq!(prof.func_count("slimerun.fs_meta_ref.3"), 1);
    assert_eq!(prof.func_count("slimerun.chan_send.9"), 1);

    // Negative controls: bad kind, bad fidelity, bad portable, truncation, checksum mismatch.
    assert!(parse_profile_or_recording(&build_slmrun01("x86_64-unknown-linux-gnu", 0, 1, &[(99, 1)]), "local", "0.1.0").is_err());
    assert!(parse_profile_or_recording(&build_slmrun01("x86_64-unknown-linux-gnu", 3, 1, &[]), "local", "0.1.0").is_err());
    assert!(parse_profile_or_recording(&build_slmrun01("x86_64-unknown-linux-gnu", 0, 2, &[]), "local", "0.1.0").is_err());
    assert!(parse_profile_or_recording(&raw[..raw.len() - 1], "local", "0.1.0").is_err());

    // SLMRUN02 explicit target_triple overrides default and rejects foreign targets.
    let s2 = make_slmrun02("x86_64-unknown-linux-gnu", &["handle_checkout"]);
    let p2 = parse_profile_or_recording(&s2, "arm64-apple-darwin", "0.1.0")
        .expect("valid SLMRUN02");
    assert_eq!(p2.target_triple, "x86_64-unknown-linux-gnu");
    assert_eq!(p2.func_count("handle_checkout"), 1);
    assert!(validate_profile_for_target(&p2, "x86_64-unknown-linux-gnu").is_ok());
    assert!(validate_profile_for_target(&p2, "arm64-apple-darwin").is_err());
    assert!(validate_profile_for_target(&p2, "aarch64-unknown-linux-gnu").is_err());

    // Defense-in-depth: driver refuses unsafe chars in SLIME_TARGET_TRIPLE macro.
    let dir = temp_dir("unsafe_triple");
    let bad_opts = CodegenOptions {
        target: Target::Native,
        native_triple: "x86_64\"-evil\\linux".to_owned(),
        ..CodegenOptions::default()
    };
    let err = slime_llvm::driver::compile_native_with_record(
        "declare void @slime_runtime_record_init(i32, ptr)\n\
         define i32 @main() { call void @slime_runtime_record_init(i32 0, ptr null) ret i32 0 }",
        &dir.join("evil"),
        &bad_opts,
        None,
        true,
    )
    .expect_err("unsafe triple must fail closed");
    assert!(err.to_string().contains("unsafe character"), "unexpected error: {err}");
    fs::remove_dir_all(&dir).expect("cleanup temp dir");
}

#[test]
fn r2_snan_f32_borrow_invalidation_and_entry_count_clamp() {
    let s = Span::synthetic();
    let mut m = Module::new("v04_r2_mod");

    // `borrow_mutate(flag: i32) -> i32`: copies `flag` into `x`, borrows `&mut x`,
    // mutates through `*r = 99`, and branches on `x == 0`.
    // Must NEVER fold `x == 0` using stale `flag == 0`.
    let mut bm = Function::new("borrow_mutate", Type::I32, s);
    bm.is_pub = false;
    bm.param_count = 1;
    bm.locals = vec![
        local(0, "flag", Type::I32, false, s),
        local(1, "x", Type::I32, true, s),
        local(2, "r", Type::Ref { inner: Box::new(Type::I32), mutable: true }, false, s),
        local(3, "eq0", Type::Bool, false, s),
        local(4, "out", Type::I32, true, s),
    ];
    bm.blocks = vec![
        BasicBlock {
            id: BlockId(0),
            stmts: vec![
                Statement::Assign {
                    place: Place::local(LocalId(1)),
                    rvalue: Rvalue::Use(Operand::Copy(Place::local(LocalId(0)))),
                    span: s,
                },
                Statement::Assign {
                    place: Place::local(LocalId(2)),
                    rvalue: Rvalue::Borrow { place: Place::local(LocalId(1)), mutable: true },
                    span: s,
                },
                Statement::Assign {
                    place: Place { local: LocalId(2), projections: vec![slime_mir::Projection::Deref] },
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(99))),
                    span: s,
                },
                Statement::Assign {
                    place: Place::local(LocalId(3)),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::Eq,
                        lhs: Operand::Copy(Place::local(LocalId(1))),
                        rhs: Operand::Const(ConstValue::I32(0)),
                    },
                    span: s,
                },
            ],
            terminator: Terminator::Branch {
                cond: Operand::Copy(Place::local(LocalId(3))),
                then_block: BlockId(1),
                else_block: BlockId(2),
                span: s,
            },
        },
        BasicBlock {
            id: BlockId(1),
            stmts: vec![Statement::Assign {
                place: Place::local(LocalId(4)),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(1))),
                span: s,
            }],
            terminator: Terminator::Return { value: Operand::Copy(Place::local(LocalId(4))), span: s },
        },
        BasicBlock {
            id: BlockId(2),
            stmts: vec![Statement::Assign {
                place: Place::local(LocalId(4)),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(2))),
                span: s,
            }],
            terminator: Terminator::Return { value: Operand::Copy(Place::local(LocalId(4))), span: s },
        },
    ];
    m.add_function(bm);

    // `snan_bits(v: f32) -> u32`: must preserve signaling NaN bit 22 (`0x7f800001`).
    let mut sn = Function::new("snan_bits", Type::U32, s);
    sn.is_pub = false;
    sn.param_count = 1;
    sn.locals = vec![
        local(0, "v", Type::F32, false, s),
        local(1, "b", Type::U32, false, s),
    ];
    sn.blocks = vec![BasicBlock {
        id: BlockId(0),
        stmts: vec![Statement::Assign {
            place: Place::local(LocalId(1)),
            rvalue: Rvalue::Cast {
                kind: CastKind::F32ToBits,
                operand: Operand::Copy(Place::local(LocalId(0))),
            },
            span: s,
        }],
        terminator: Terminator::Return { value: Operand::Copy(Place::local(LocalId(1))), span: s },
    }];
    m.add_function(sn);

    // `pure_use(v: i32) -> i32`: no binop/cast/branch to fold — must NOT be cloned.
    let mut pu = Function::new("pure_use", Type::I32, s);
    pu.is_pub = false;
    pu.param_count = 1;
    pu.locals = vec![local(0, "v", Type::I32, false, s)];
    pu.blocks = vec![BasicBlock {
        id: BlockId(0),
        stmts: Vec::new(),
        terminator: Terminator::Return { value: Operand::Copy(Place::local(LocalId(0))), span: s },
    }];
    m.add_function(pu);

    let mut pub_bm = Function::new("run_bm", Type::I32, s);
    pub_bm.is_pub = true;
    pub_bm.param_count = 1;
    pub_bm.locals = vec![local(0, "f", Type::I32, false, s), local(1, "r", Type::I32, true, s)];
    pub_bm.blocks = vec![
        BasicBlock {
            id: BlockId(0),
            stmts: Vec::new(),
            terminator: Terminator::Call {
                callee: Operand::FuncRef(FuncId(0)),
                args: vec![Operand::Copy(Place::local(LocalId(0)))],
                dst: Some(Place::local(LocalId(1))),
                next: BlockId(1),
                span: s,
            },
        },
        BasicBlock { id: BlockId(1), stmts: Vec::new(), terminator: Terminator::Return { value: Operand::Copy(Place::local(LocalId(1))), span: s } },
    ];
    m.add_function(pub_bm);

    let mut pub_sn = Function::new("run_snan", Type::U32, s);
    pub_sn.is_pub = true;
    pub_sn.param_count = 1;
    pub_sn.locals = vec![local(0, "v", Type::F32, false, s), local(1, "r", Type::U32, true, s)];
    pub_sn.blocks = vec![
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
        BasicBlock { id: BlockId(1), stmts: Vec::new(), terminator: Terminator::Return { value: Operand::Copy(Place::local(LocalId(1))), span: s } },
    ];
    m.add_function(pub_sn);

    m.entry_points = vec![FuncId(3), FuncId(4)];

    let mut prof = ProfileData::new(slime_llvm::emit::host_triple(), env!("CARGO_PKG_VERSION"));
    prof.record_func("borrow_mutate", u64::MAX);
    prof.record_const_arg("borrow_mutate", 0, "i32:0", 100);
    prof.record_func("snan_bits", 100);
    prof.record_const_arg("snan_bits", 0, "f32:0x7f800001", 100);
    prof.record_func("pure_use", 100);
    prof.record_const_arg("pure_use", 0, "i32:7", 100);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        profile: BuildProfile::Release,
        tree_shake: false,
        pgo: PgoMode::Use(prof),
        ..CodegenOptions::default()
    };
    let em = emit_module(&m, &opts).expect("emit r2 module");
    // Entry count must be clamped to i64::MAX, never negative/u64::MAX.
    assert!(em.llvm_ir.contains(&format!("function_entry_count\", i64 {}", i64::MAX)));
    assert!(!em.llvm_ir.contains(&format!("i64 {}", u64::MAX)));
    // Non-folding pure_use must not create a clone.
    assert!(!em.llvm_ir.contains("pure_use__pgo_val_"));

    let dir = temp_dir("r2_sound");
    let harness = r#"
#include <stdint.h>
#include <string.h>
extern int32_t run_bm(int32_t);
extern uint32_t run_snan(float);
int main(void) {
    if (run_bm(0) != 2) return 1;
    uint32_t snan_in = 0x7f800001u;
    float f;
    memcpy(&f, &snan_in, sizeof(f));
    if (run_snan(f) != 0x7f800001u) return 2;
    uint32_t qnan_in = 0x7fc00001u;
    memcpy(&f, &qnan_in, sizeof(f));
    if (run_snan(f) != 0x7fc00001u) return 3;
    return 0;
}
"#;
    let bin = dir.join("r2_bin");
    compile_native(&em.llvm_ir, &bin, &opts, Some(harness)).expect("compile r2_bin");
    let status = Command::new(&bin).status().expect("run r2_bin");
    assert!(status.success(), "r2 soundness check failed: {status}");
    fs::remove_dir_all(&dir).expect("cleanup r2 dir");
}

#[test]
fn worker_functions_receive_pgo_generate_and_use_metadata() {
    let s = Span::synthetic();
    let mut m = Module::new("v04_worker_pgo");

    let mut spawn = Function::new("spawn_wrapper", Type::I32, s);
    spawn.is_pub = true;
    spawn.intrinsic = Some(slime_mir::MirIntrinsic::TaskSpawn {
        task_fn: FuncId(1),
        on_cancel: None,
        discard: None,
    });
    let sb = spawn.add_block();
    spawn.entry_block = sb;
    spawn.block_mut(sb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: s,
    });

    let mut worker = Function::new("worker_hot", Type::I32, s);
    worker.param_count = 1;
    worker.locals = vec![local(0, "n", Type::I32, false, s), local(1, "cond", Type::Bool, false, s)];
    let wb0 = worker.add_block();
    let wb1 = worker.add_block();
    let wb2 = worker.add_block();
    worker.entry_block = wb0;
    worker.block_mut(wb0).stmts.push(Statement::Assign {
        place: Place::local(LocalId(1)),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs: Operand::Copy(Place::local(LocalId(0))),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: s,
    });
    worker.block_mut(wb0).set_term(Terminator::Branch {
        cond: Operand::Copy(Place::local(LocalId(1))),
        then_block: wb1,
        else_block: wb2,
        span: s,
    });
    worker.block_mut(wb1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(10)),
        span: s,
    });
    worker.block_mut(wb2).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(20)),
        span: s,
    });

    let f0 = m.add_function(spawn);
    m.add_function(worker);
    m.entry_points = vec![f0];

    let base_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        profile: BuildProfile::Release,
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let gen_em = emit_module(
        &m,
        &CodegenOptions {
            pgo: PgoMode::Generate,
            ..base_opts.clone()
        },
    )
    .expect("emit worker pgo-gen");
    let gen_start = gen_em
        .llvm_ir
        .find("define internal i32 @__slime.worker.1(")
        .expect("worker copy emitted in pgo-gen");
    let gen_body = &gen_em.llvm_ir[gen_start..];
    let gen_end = gen_body.find("\n}\n").expect("worker closing brace");
    let gen_fn = &gen_body[..gen_end];
    assert!(gen_fn.contains("@__slime_pgo_fn_counts"), "worker missing fn counter");
    assert!(gen_fn.contains("@__slime_pgo_bb_counts"), "worker missing bb counter");
    assert!(gen_fn.contains("@__slime_pgo_edge_counts"), "worker missing edge counter");

    let mut prof = ProfileData::new(slime_llvm::emit::host_triple(), env!("CARGO_PKG_VERSION"));
    prof.record_func("worker_hot", 200);
    prof.record_edge("worker_hot", 0, 1, 180);
    prof.record_edge("worker_hot", 0, 2, 20);
    let use_em = emit_module(
        &m,
        &CodegenOptions {
            pgo: PgoMode::Use(prof),
            ..base_opts
        },
    )
    .expect("emit worker pgo-use");
    let use_start = use_em
        .llvm_ir
        .find("define internal i32 @__slime.worker.1(")
        .expect("worker copy emitted in pgo-use");
    let use_body = &use_em.llvm_ir[use_start..];
    let use_end = use_body.find("\n}\n").expect("worker closing brace");
    let use_fn = &use_body[..use_end];
    let use_header = use_fn.lines().next().expect("worker header line");
    assert!(use_header.contains("!prof !"), "worker header missing entry prof: {use_header}");
    assert!(use_fn.contains(", !prof !"), "worker branch missing branch_weights");
}
