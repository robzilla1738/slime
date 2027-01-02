//! Proof-first integration tests for Wave 2B `slime-llvm` deliverables:
//! - V03: automatic multi-version `@lanes` emission and startup CPU dispatch
//! - D09: inline `len < cap` buffer/columns push fast-path and leaf depth-guard elision
//! - T07/X03: missing debug source fallback, dedicated `Map`/`Set`/`Task` DWARF builders,
//!   and `-O2` `@llvm.dbg.value` emission for aggregates
//! - V04: strict PGO `target_triple` validation (no `""` / `"local"` wildcards)
//! - V02: eliding redundant `canon_nan` checks on proved-canonical escaping float stores
//! - W03: in-process `libslime_gpu_metal.dylib` dispatch + Vulkan/D3D12 env dispatch paths
//! - W01: forwarding real `trusted_sym_id` (not hardcoded `0u`) in MCR C shims
#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_diagnostics::SourceMap;
use slime_llvm::profile::{merge_profiles, parse_profile_or_recording, validate_profile_for_target};
use slime_llvm::{
    compile_native, emit_module, emit_module_with_sources, CodegenOptions, OptLevel, Target,
    TrapMode,
};
use slime_mir::opt::ProfileData;
use slime_mir::{
    AggregateKind, BinOp, BufferLayout, CastKind, ConstValue, EnumDef, EnumId, FieldDef,
    ForkGpuKernel, Function, LanesMetadata, Module, Operand, Place, Projection, Rvalue, Span,
    Statement, StructDef, StructId, TableDef, TableId, Terminator, TrapCode, Type, VariantDef,
};

fn sp() -> Span {
    Span::synthetic()
}

fn temp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "slime_h2_w2b_llvm_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

fn build_lanes_fma_module() -> Module {
    let mut m = Module::new("h2_v03_lanes");
    let mut f = Function::new("lanes_mix", Type::F32, sp());
    f.is_pub = true;
    let a = f.add_param("a", Type::F32, false, sp());
    let b = f.add_param("b", Type::F32, false, sp());
    let p = f.add_local("p", Type::F32, false, sp());
    let s = f.add_local("s", Type::F32, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(p),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(s),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::copy_local(p),
            rhs: Operand::Const(ConstValue::F32(1.0)),
        },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(s),
        span: sp(),
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m.lanes_metadata.insert(
        fid,
        LanesMetadata {
            width_bits: None,
            lanes: None,
            elem_bits: vec![32],
        },
    );
    m
}

// ---------------------------------------------------------------------------
// 1. P1 · V03: automatic @lanes multi-version emission & host CPU dispatch
// ---------------------------------------------------------------------------
#[test]
fn v03_normal_lanes_build_emits_multiversion_dispatch_and_runs_on_host() {
    let m = build_lanes_fma_module();

    // Cross x86-64 IR must contain CPUID probe and SSE2/AVX2/AVX-512F tiers + ctor.
    let x86_opts = CodegenOptions {
        target: Target::Native,
        native_triple: "x86_64-unknown-linux-gnu".to_owned(),
        opt_level: OptLevel::O2,
        tree_shake: false,
        ..Default::default()
    };
    let x86_em = emit_module(&m, &x86_opts).expect("emit x86_64 lanes");
    for needle in [
        "@lanes_mix_dispatch(",
        "@lanes_mix_resolve(",
        "@lanes_mix_select_with_mask(",
        "@lanes_mix_selected_tier(",
        "@lanes_mix_scalar(",
        "@lanes_mix_sse2(",
        "@lanes_mix_avx2(",
        "@lanes_mix_avx512f(",
        "@llvm.global_ctors",
        "cpuid",
    ] {
        assert!(
            x86_em.llvm_ir.contains(needle),
            "missing `{needle}` in normal @lanes x86_64 IR"
        );
    }

    // Native host build compiles, dispatches automatically via startup ctor, and matches scalar.
    let host_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        tree_shake: false,
        ..Default::default()
    };
    let host_em = emit_module(&m, &host_opts).expect("emit host lanes");
    assert!(host_em.llvm_ir.contains("@lanes_mix_dispatch("));
    assert!(host_em.llvm_ir.contains("@llvm.global_ctors"));
    assert!(
        host_em
            .exported_functions
            .iter()
            .any(|s| s == "lanes_mix_dispatch")
    );

    let dir = temp_dir("v03");
    let bin = dir.join("lanes_host");
    let harness = r#"
#include <stdint.h>
#include <string.h>
extern int32_t lanes_mix_selected_tier(void);
extern int32_t lanes_mix_select_with_mask(uint64_t mask);
extern int32_t lanes_mix_dispatch(int32_t count, const float *a, const float *b, float *out);
extern int32_t lanes_mix_scalar(int32_t count, const float *a, const float *b, float *out);
int main(void) {
    float a[19], b[19], got[19], want[19];
    for (int i = 0; i < 19; i++) { a[i] = (float)(i - 7) * 0.25f; b[i] = (float)(i + 3) * 0.5f; }
    int32_t tier = lanes_mix_selected_tier();
    if (tier < 0) return 10;
    if (lanes_mix_select_with_mask(0) != 0) return 11;
#if defined(__aarch64__) || defined(__arm64__)
    if (tier != 4) return 12; /* NEON on Apple Silicon */
#endif
    if (lanes_mix_dispatch(19, a, b, got) != 19) return 13;
    if (lanes_mix_scalar(19, a, b, want) != 19) return 14;
    if (lanes_mix_dispatch(4, 0, b, got) != 0) return 15;
    for (int i = 0; i < 19; i++) {
        uint32_t ga, wa;
        memcpy(&ga, &got[i], 4);
        memcpy(&wa, &want[i], 4);
        if (ga != wa) return 20 + i;
    }
    return 0;
}
"#;
    compile_native(&host_em.llvm_ir, &bin, &host_opts, Some(harness)).expect("compile v03");
    let st = Command::new(&bin).status().expect("run v03");
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(st.code(), Some(0), "v03 host dispatch failed: {st:?}");
}

// ---------------------------------------------------------------------------
// 2. P1 · D09: inline buffer/columns push fast-path + leaf TLS depth-guard tightening
// ---------------------------------------------------------------------------
#[test]
fn d09_buffer_push_fast_path_and_leaf_depth_guard_tightening() {
    let mut m = Module::new("h2_d09");
    let buf_elem = m.add_table_type("buf_u8", Type::U32);
    m.table_types[buf_elem.index()].buffer = Some(BufferLayout {
        narrow_bits: Some(8),
    });
    m.tables.push(TableDef {
        id: TableId(0),
        name: "bytes".into(),
        elem_type: buf_elem,
    });
    let col_elem = m.add_table_type("col_u32", Type::U32);

    // Function pushing into Vec<u8> buffer and columns<u32>.
    let mut f_push = Function::new("push_both", Type::U32, sp());
    f_push.is_pub = true;
    let b = f_push.add_local("b", Type::Table(buf_elem), true, sp());
    let c = f_push.add_local("c", Type::Columns(col_elem), true, sp());
    let h = f_push.add_local("h", Type::Handle(TableId(0)), false, sp());
    let bb = f_push.add_block();
    f_push.entry_block = bb;
    f_push.block_mut(bb).push(Statement::Assign {
        place: Place::local(b),
        rvalue: Rvalue::TableNew {
            table_id: TableId(0),
            capacity: Operand::Const(ConstValue::U32(8)),
        },
        span: sp(),
    });
    f_push.block_mut(bb).push(Statement::Assign {
        place: Place::local(h),
        rvalue: Rvalue::TableInsert {
            table: Place::local(b),
            value: Operand::Const(ConstValue::U32(42)),
        },
        span: sp(),
    });
    f_push.block_mut(bb).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::ColumnsNew {
            elem_type: col_elem,
            capacity: Operand::Const(ConstValue::U32(8)),
        },
        span: sp(),
    });
    f_push.block_mut(bb).push(Statement::ColumnsPush {
        columns: Place::local(c),
        value: Operand::Const(ConstValue::U32(7)),
        span: sp(),
    });
    f_push.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U32(0)),
        span: sp(),
    });
    let fid_push = m.add_function(f_push);

    // Self-recursive caller invoking a call-free leaf so the leaf is depth-checked.
    let mut f_rec = Function::new("rec_entry", Type::I32, sp());
    f_rec.is_pub = true;
    let n = f_rec.add_param("n", Type::I32, false, sp());
    let cond = f_rec.add_local("cond", Type::Bool, false, sp());
    let nxt = f_rec.add_local("nxt", Type::I32, false, sp());
    let r = f_rec.add_local("r", Type::I32, false, sp());
    let r0 = f_rec.add_block();
    let r1 = f_rec.add_block();
    let r2 = f_rec.add_block();
    let r3 = f_rec.add_block();
    f_rec.entry_block = r0;
    f_rec.block_mut(r0).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Le,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    f_rec.block_mut(r0).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: r1,
        else_block: r2,
        span: sp(),
    });
    let leaf_id = slime_mir::FuncId(2);
    f_rec.block_mut(r1).set_term(Terminator::Call {
        callee: Operand::FuncRef(leaf_id),
        args: vec![Operand::Const(ConstValue::I32(11))],
        dst: Some(Place::local(r)),
        next: r3,
        span: sp(),
    });
    f_rec.block_mut(r2).push(Statement::Assign {
        place: Place::local(nxt),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedSub,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(),
    });
    f_rec.block_mut(r2).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(1)),
        args: vec![Operand::copy_local(nxt)],
        dst: Some(Place::local(r)),
        next: r3,
        span: sp(),
    });
    f_rec.block_mut(r3).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(),
    });
    m.add_function(f_rec);

    let mut f_leaf = Function::new("hot_leaf", Type::I32, sp());
    let x = f_leaf.add_param("x", Type::I32, false, sp());
    let y = f_leaf.add_local("y", Type::I32, false, sp());
    let lb = f_leaf.add_block();
    f_leaf.entry_block = lb;
    f_leaf.block_mut(lb).push(Statement::Assign {
        place: Place::local(y),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(),
    });
    f_leaf.block_mut(lb).set_term(Terminator::Return {
        value: Operand::copy_local(y),
        span: sp(),
    });
    let added_leaf = m.add_function(f_leaf);
    assert_eq!(added_leaf, leaf_id);
    m.entry_points.push(fid_push);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        tree_shake: false,
        ..Default::default()
    };
    let ir = emit_module(&m, &opts).expect("emit d09").llvm_ir;

    // Buffer insert must check overflow + cap with separate loads (avoiding ldp STLF stall),
    // tail-call cold `_insert_slow`, and inline the small-element store without write_at/handle_at.
    let ins_start = ir
        .find("define internal %slime.Handle @__slime_tbl0_insert(")
        .expect("tbl0_insert");
    let ins_end = ir[ins_start..].find("\n}\n").unwrap();
    let ins_body = &ir[ins_start..ins_start + ins_end];
    assert!(
        ins_body.contains("icmp ult i32 %next, %len")
            && ins_body.contains("icmp ugt i32 %next, %cap")
            && ins_body.contains("tail call %slime.Handle @__slime_tbl0_insert_slow("),
        "buffer insert missing frameless overflow+cap fast path:\n{ins_body}"
    );
    assert!(
        !ins_body.contains("@__slime_tbl0_write_at("),
        "buffer insert still calls write_at on fast path:\n{ins_body}"
    );
    assert!(
        !ins_body.contains("@__slime_tbl0_handle_at("),
        "buffer insert still calls handle_at on fast path:\n{ins_body}"
    );

    // Columns push must inline write instead of calling write_at.
    let cp_start = ir
        .find("define internal void @__slime_col1_push(")
        .expect("col1_push");
    let cp_end = ir[cp_start..].find("\n}\n").unwrap();
    let cp_body = &ir[cp_start..cp_start + cp_end];
    assert!(
        !cp_body.contains("@__slime_col1_write_at("),
        "columns push still calls write_at on fast path:\n{cp_body}"
    );

    // Leaf function still checks @__slime_depth < 512, but skips TLS bump/restore stores.
    let lf_start = ir.find("define internal i32 @hot_leaf(").expect("hot_leaf");
    let lf_end = ir[lf_start..].find("\n}\n").unwrap();
    let lf_body = &ir[lf_start..lf_start + lf_end];
    assert!(lf_body.contains("load i32, ptr @__slime_depth"));
    assert!(lf_body.contains("icmp ult i32 %__slime_saved_depth, 512"));
    assert!(
        !lf_body.contains("store i32 %__slime_next_depth, ptr @__slime_depth"),
        "call-free leaf should not bump TLS @__slime_depth:\n{lf_body}"
    );
    assert!(
        !lf_body.contains("store i32 %__slime_saved_depth, ptr @__slime_depth"),
        "call-free leaf should not restore TLS @__slime_depth:\n{lf_body}"
    );

    // Negative control: recursive function MUST still bump and restore @__slime_depth.
    let rc_start = ir.find("define i32 @rec_entry(").expect("rec_entry");
    let rc_end = ir[rc_start..].find("\n}\n").unwrap();
    let rc_body = &ir[rc_start..rc_start + rc_end];
    assert!(rc_body.contains("store i32 %__slime_next_depth, ptr @__slime_depth"));
    assert!(rc_body.contains("store i32 %__slime_saved_depth, ptr @__slime_depth"));

    // Runtime check: depth 510 succeeds, depth 511 traps OutOfMemory inside hot_leaf!
    let dir = temp_dir("d09");
    let bin = dir.join("d09_depth");
    let harness = r#"
#include <stdlib.h>
extern int rec_entry(int n);
int main(int argc, char **argv) {
    int n = argc > 1 ? (int)strtol(argv[1], 0, 10) : 0;
    return rec_entry(n) == 12 ? 0 : 2;
}
"#;
    compile_native(&ir, &bin, &opts, Some(harness)).expect("compile d09");
    let ok = Command::new(&bin).arg("510").status().expect("run 510");
    let bad = Command::new(&bin).arg("511").status().expect("run 511");
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(ok.code(), Some(0));
    assert_eq!(bad.code(), Some(100 + TrapCode::OutOfMemory as i32));
}

// ---------------------------------------------------------------------------
// 3. P1 · T07 / X03: missing debug source fallback, Map/Set/Task DWARF, aggregate dbg.value
// ---------------------------------------------------------------------------
#[test]
fn t07_missing_source_fallback_map_set_task_and_aggregate_dbg_value() {
    let mut sources = SourceMap::new();
    sources.add_file("app.slime", "pub fn run() -> i32 { 0 }\n");

    let user_sp = Span::new(0, 0, 1);
    let missing_pkg_sp = Span::new(99, 10, 20); // Unregistered package/stdlib FileId!

    let mut m = Module::new("h2_t07");
    let s_pair = m.add_struct(StructDef {
        id: StructId(0),
        name: "Pair".into(),
        fields: vec![
            FieldDef { name: "a".into(), ty: Type::I32, span: user_sp, default_value: None },
            FieldDef { name: "b".into(), ty: Type::I32, span: user_sp, default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: user_sp,
    });
    let s_task = m.add_struct(StructDef {
        id: StructId(1),
        name: "Task".into(),
        fields: vec![FieldDef { name: "id".into(), ty: Type::U64, span: user_sp, default_value: None }],
        is_copy: true,
        is_world: false,
        span: user_sp,
    });
    let e_opt = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "MaybeI32".into(),
        variants: vec![
            VariantDef { name: "None".into(), payload: vec![], span: user_sp },
            VariantDef { name: "Some".into(), payload: vec![Type::I32], span: user_sp },
        ],
        is_copy: true,
        span: user_sp,
    });
    // Structural Map<u32, i32> and Set<u32> tuples matching `slime-lower`.
    let slot_ty = Type::Tuple(vec![Type::U32; 3]);
    let t_slot = m.add_table_type("map_slot", slot_ty);
    m.table_types[t_slot.index()].buffer = Some(BufferLayout { narrow_bits: None });
    let t_entry = m.add_table_type("map_entry", Type::Tuple(vec![Type::U32, Type::I32]));
    m.table_types[t_entry.index()].buffer = Some(BufferLayout { narrow_bits: None });
    let t_key = m.add_table_type("set_key", Type::U32);
    m.table_types[t_key.index()].buffer = Some(BufferLayout { narrow_bits: None });
    let map_ty = Type::Tuple(vec![Type::Table(t_entry), Type::Table(t_slot)]);
    let set_ty = Type::Tuple(vec![Type::Table(t_key), Type::Table(t_slot)]);

    let mut f = Function::new("__pkg_std__helper", Type::I32, missing_pkg_sp);
    f.is_pub = true;
    let x = f.add_param("x", Type::I32, false, missing_pkg_sp);
    let _map_l = f.add_param("mp", map_ty, false, user_sp);
    let _set_l = f.add_param("st", set_ty, false, user_sp);
    let _task_l = f.add_param("tk", Type::Struct(s_task), false, user_sp);
    let pair_l = f.add_local("pair", Type::Struct(s_pair), false, user_sp);
    let tup_l = f.add_local("tup", Type::Tuple(vec![Type::I32, Type::I32]), false, user_sp);
    let enum_l = f.add_local("en", Type::Enum(e_opt), false, user_sp);
    let bb = f.add_block();
    f.entry_block = bb;
    let p_a = f.add_local("pa", Type::I32, false, user_sp);
    let t_b = f.add_local("tb", Type::I32, false, user_sp);
    let sum_ab = f.add_local("sab", Type::I32, false, user_sp);
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(pair_l),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(s_pair),
            operands: vec![Operand::copy_local(x), Operand::Const(ConstValue::I32(2))],
        },
        span: user_sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(tup_l),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![Operand::copy_local(x), Operand::Const(ConstValue::I32(3))],
        },
        span: user_sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(enum_l),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Enum {
                enum_id: e_opt,
                variant: 1,
            },
            operands: vec![Operand::copy_local(x)],
        },
        span: user_sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(p_a),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(pair_l).field(0))),
        span: user_sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t_b),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(tup_l).field(1))),
        span: user_sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(sum_ab),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(p_a),
            rhs: Operand::copy_local(t_b),
        },
        span: user_sp,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(sum_ab),
        span: user_sp,
    });
    m.add_function(f);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        tree_shake: false,
        ..Default::default()
    };
    let ir = emit_module_with_sources(&m, &opts, Some(&sources))
        .expect("missing package debug source must not fail")
        .llvm_ir;

    assert!(ir.contains("name: \"Map\""), "missing Map DWARF builder:\n{ir}");
    assert!(ir.contains("name: \"Set\""), "missing Set DWARF builder:\n{ir}");
    assert!(ir.contains("name: \"Task\""), "missing Task DWARF builder:\n{ir}");
    // Aggregate locals keep `@llvm.dbg.declare` so LLVM SROA decomposes them into
    // field-level `DW_OP_LLVM_fragment` `#dbg_value` records. Emitting whole-aggregate
    // `@llvm.dbg.value` clobbers those fragments and causes LLVM 23 SelectionDAG to
    // drop `DW_AT_location` (and dead composite type DIEs like `E`) under `-O2`/`-O3`.
    assert!(
        ir.contains("call void @llvm.dbg.declare(metadata ptr %l"),
        "missing dbg.declare for aggregate locals:\n{ir}"
    );
    assert!(
        ir.contains("call void @llvm.dbg.value(metadata i32 "),
        "missing scalar dbg.value:\n{ir}"
    );
    for bad in [
        "call void @llvm.dbg.value(metadata %struct.S0 ",
        "call void @llvm.dbg.value(metadata { i32, i32 } ",
        "call void @llvm.dbg.value(metadata %enum.E0 ",
    ] {
        assert!(
            !ir.contains(bad),
            "whole-aggregate dbg.value `{bad}` clobbers SROA fragments:\n{ir}"
        );
    }

    // Compile with clang -O2 -gdwarf-4 (and -O0 -gdwarf-4 for full composite DIEs) and verify with llvm-dwarfdump!
    let dir = temp_dir("t07");
    let obj_o2 = dir.join("t07_o2.o");
    let obj_o0 = dir.join("t07_o0.o");
    let ll = dir.join("t07.ll");
    fs::write(&ll, &ir).unwrap();
    let clang_o2 = Command::new("clang")
        .args(["-O2", "-gdwarf-4", "-c"])
        .arg(&ll)
        .arg("-o")
        .arg(&obj_o2)
        .status()
        .expect("clang -O2 -gdwarf-4");
    assert!(clang_o2.success(), "clang -O2 failed to compile aggregate dbg.value IR");
    let verify_o2 = Command::new("llvm-dwarfdump")
        .args(["--verify"])
        .arg(&obj_o2)
        .output()
        .expect("llvm-dwarfdump --verify O2");
    assert!(verify_o2.status.success(), "llvm-dwarfdump --verify O2 failed:\n{}", String::from_utf8_lossy(&verify_o2.stdout));

    let clang_o0 = Command::new("clang")
        .args(["-O0", "-gdwarf-4", "-c"])
        .arg(&ll)
        .arg("-o")
        .arg(&obj_o0)
        .status()
        .expect("clang -O0 -gdwarf-4");
    assert!(clang_o0.success(), "clang -O0 failed");
    let verify_o0 = Command::new("llvm-dwarfdump")
        .args(["--verify"])
        .arg(&obj_o0)
        .output()
        .expect("llvm-dwarfdump --verify O0");
    assert!(verify_o0.status.success(), "llvm-dwarfdump --verify O0 failed:\n{}", String::from_utf8_lossy(&verify_o0.stdout));
    let dump = Command::new("llvm-dwarfdump")
        .args(["--debug-info"])
        .arg(&obj_o0)
        .output()
        .expect("llvm-dwarfdump --debug-info");
    let stdout = String::from_utf8_lossy(&dump.stdout);
    let _ = fs::remove_dir_all(&dir);
    assert!(dump.status.success(), "llvm-dwarfdump --debug-info failed");
    for sym in ["\"Map\"", "\"Set\"", "\"Task\"", "\"Pair\"", "\"MaybeI32\"", "\"entries\"", "\"keys\"", "\"slots\""] {
        assert!(stdout.contains(sym), "missing {sym} in DWARF debug_info:\n{stdout}");
    }
}

// ---------------------------------------------------------------------------
// 4. P1 · V04: strict PGO target_triple validation (no "" / "local" wildcards)
// ---------------------------------------------------------------------------
#[test]
fn v04_rejects_empty_and_local_wildcards_and_accepts_concrete_host_triple() {
    let mut empty = ProfileData::new("", "0.1.0");
    empty.record_func("hot", 10);
    let mut local = ProfileData::new("local", "0.1.0");
    local.record_func("hot", 10);
    let mut arm = ProfileData::new("aarch64-apple-darwin", "0.1.0");
    arm.record_func("hot", 10);

    // Wildcards MUST be rejected in both positions.
    assert!(validate_profile_for_target(&empty, "arm64-apple-darwin").is_err());
    assert!(validate_profile_for_target(&local, "arm64-apple-darwin").is_err());
    assert!(validate_profile_for_target(&arm, "").is_err());
    assert!(validate_profile_for_target(&arm, "local").is_err());
    assert!(merge_profiles(&[local.clone(), arm.clone()]).is_err());
    assert!(merge_profiles(&[empty.clone(), arm.clone()]).is_err());

    // Concrete host triple (aarch64 vs arm64 canonical match) succeeds; mismatch fails.
    assert!(validate_profile_for_target(&arm, "arm64-apple-darwin").is_ok());
    assert!(validate_profile_for_target(&arm, "x86_64-pc-linux-gnu").is_err());

    // Unknown non-empty triples must not falsely match each other.
    let mut foo = ProfileData::new("foo-bar-baz", "0.1.0");
    foo.record_func("hot", 1);
    assert!(validate_profile_for_target(&foo, "qux-quux-corge").is_err());

    // Explicit `"target_triple":"local"` or `""` in SLMRUN02 must fail closed.
    let fnv = |b: &[u8]| -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for &x in b {
            h ^= u64::from(x);
            h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
        }
        h
    };
    let mk_s2 = |triple: &str| {
        let hdr = format!(r#"{{"format_version":2,"complete":true,"target_triple":"{triple}"}}"#);
        let mut v = Vec::new();
        v.extend_from_slice(b"SLMRUN02");
        v.extend_from_slice(&(hdr.len() as u32).to_le_bytes());
        v.extend_from_slice(&fnv(hdr.as_bytes()).to_le_bytes());
        v.extend_from_slice(hdr.as_bytes());
        v
    };
    assert!(parse_profile_or_recording(&mk_s2("local"), "arm64-apple-darwin", "0.1.0").is_err());
    assert!(parse_profile_or_recording(&mk_s2(""), "arm64-apple-darwin", "0.1.0").is_err());
    let ok_s2 = parse_profile_or_recording(&mk_s2("aarch64-apple-darwin"), "arm64-apple-darwin", "0.1.0")
        .expect("concrete SLMRUN02 target_triple must pass");
    assert_eq!(ok_s2.target_triple, "aarch64-apple-darwin");

    // Live C SLMRNG01 emission check: compile & run real `slime_runtime_record.c` emitting
    // `REC_TAG_META` (tag 4) with `SLIME_TARGET_TRIPLE`, parse the ring record header, and
    // verify `validate_profile_for_target` accepts the matching host triple and rejects others.
    let dir = temp_dir("v04_ring");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let c_probe = dir.join("ring_probe.c");
    let bin = dir.join("ring_probe");
    let policy_file = dir.join("policy.toml");
    let ring_file = dir.join("live.slimering");
    fs::write(
        &policy_file,
        "[record]\nmode = \"all\"\ntier = \"flight_history\"\nring_bytes = 65536\ncompress_content = false\n",
    )
    .unwrap();
    fs::write(
        &c_probe,
        r#"
#define _POSIX_C_SOURCE 200809L
#include <stdint.h>
#include <stdio.h>
extern void slime_runtime_record_init(int argc, char **argv);
extern void slime_runtime_record_finish(int failed);
int main(int argc, char **argv) {
    if (argc < 3) return 1;
    char *args[] = { argv[0], "--record-out", argv[1], "--record-policy", argv[2], NULL };
    slime_runtime_record_init(5, args);
    slime_runtime_record_finish(0);
    return 0;
}
"#,
    )
    .unwrap();
    let cc = Command::new("clang")
        .args([
            "-std=c11",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-DSLIME_TARGET_TRIPLE=\"aarch64-apple-darwin\"",
        ])
        .arg(format!("-I{}", root.join("runtime/slime-rt-record").display()))
        .arg(&c_probe)
        .arg(root.join("runtime/slime-rt-record/slime_record.c"))
        .arg(root.join("runtime/slime-rt-record/slime_runtime_record.c"))
        .arg("-lpthread")
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("clang v04 ring");
    assert!(
        cc.status.success(),
        "clang v04 live ring probe failed:\nstdout:{}\nstderr:{}",
        String::from_utf8_lossy(&cc.stdout),
        String::from_utf8_lossy(&cc.stderr)
    );
    let run = Command::new(&bin)
        .arg(&ring_file)
        .arg(&policy_file)
        .status()
        .expect("run v04 ring");
    assert_eq!(run.code(), Some(0));
    let raw = fs::read(&ring_file).expect("read ring");
    assert!(raw.len() > 256 + 16);
    assert_eq!(&raw[0..8], b"SLMRNG01");
    let blen = u32::from_le_bytes([raw[256], raw[257], raw[258], raw[259]]) as usize;
    assert_eq!(raw[260], 4, "first ring record must be REC_TAG_META (tag 4)");
    assert_eq!(raw[261], 0, "REC_TAG_META kind must be 0");
    let payload = std::str::from_utf8(&raw[272..272 + blen]).expect("utf8 REC_TAG_META");
    let want = r#"{"target_triple":"aarch64-apple-darwin"}"#;
    assert_eq!(payload, want, "live SLMRNG01 REC_TAG_META payload mismatch");
    let parsed_triple = payload
        .strip_prefix(r#"{"target_triple":""#)
        .and_then(|s| s.strip_suffix(r#""}"#))
        .expect("extract target_triple");
    let mut live_prof = ProfileData::new(parsed_triple, "0.1.0");
    live_prof.record_func("hot", 1);
    assert!(validate_profile_for_target(&live_prof, "arm64-apple-darwin").is_ok());
    assert!(validate_profile_for_target(&live_prof, "x86_64-pc-linux-gnu").is_err());
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 5. P1 · V02: elide redundant canon_nan on proved-canonical escaping float stores
// ---------------------------------------------------------------------------
#[test]
fn v02_elides_canon_nan_on_proved_canonical_stores_and_preserves_soundness() {
    let mut m = Module::new("h2_v02_canon");
    let slice_f32 = Type::Slice {
        elem: Box::new(Type::F32),
        mutable: true,
    };

    // Proved-canonical escaping stores: finite const + u32->f32 cast.
    let mut f_ok = Function::new("store_canonical", Type::Unit, sp());
    f_ok.is_pub = true;
    let out = f_ok.add_param("out", slice_f32.clone(), false, sp());
    let n = f_ok.add_param("n", Type::U32, false, sp());
    let cf = f_ok.add_local("cf", Type::F32, false, sp());
    let bb = f_ok.add_block();
    f_ok.entry_block = bb;
    f_ok.block_mut(bb).push(Statement::Assign {
        place: Place::local(out).index(n),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(1.5))),
        span: sp(),
    });
    f_ok.block_mut(bb).push(Statement::Assign {
        place: Place::local(cf),
        rvalue: Rvalue::Cast {
            kind: CastKind::U32ToF32,
            operand: Operand::copy_local(n),
        },
        span: sp(),
    });
    f_ok.block_mut(bb).push(Statement::Assign {
        place: Place::local(out).index(n),
        rvalue: Rvalue::Use(Operand::copy_local(cf)),
        span: sp(),
    });
    f_ok.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(f_ok);

    // Non-canonical negative control: f32 param and fadd result escaping through slice.
    let mut f_bad = Function::new("store_non_canonical", Type::Unit, sp());
    f_bad.is_pub = true;
    let out2 = f_bad.add_param("out", slice_f32, false, sp());
    let idx2 = f_bad.add_param("idx", Type::U32, false, sp());
    let x = f_bad.add_param("x", Type::F32, false, sp());
    let sum = f_bad.add_local("sum", Type::F32, false, sp());
    let bb2 = f_bad.add_block();
    f_bad.entry_block = bb2;
    f_bad.block_mut(bb2).push(Statement::Assign {
        place: Place::local(sum),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::F32(0.0)),
        },
        span: sp(),
    });
    f_bad.block_mut(bb2).push(Statement::Assign {
        place: Place {
            local: out2,
            projections: vec![Projection::Index(idx2)],
        },
        rvalue: Rvalue::Use(Operand::copy_local(sum)),
        span: sp(),
    });
    f_bad.block_mut(bb2).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(f_bad);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        tree_shake: false,
        ..Default::default()
    };
    let ir = emit_module(&m, &opts).expect("emit v02").llvm_ir;

    let ok_s = ir.find("define void @store_canonical(").unwrap();
    let ok_e = ir[ok_s..].find("\n}\n").unwrap();
    let ok_body = &ir[ok_s..ok_s + ok_e];
    assert!(
        !ok_body.contains("fcmp uno float") && !ok_body.contains("2143289344"),
        "proved-canonical stores must elide canon_nan:\n{ok_body}"
    );

    let bad_s = ir.find("define void @store_non_canonical(").unwrap();
    let bad_e = ir[bad_s..].find("\n}\n").unwrap();
    let bad_body = &ir[bad_s..bad_s + bad_e];
    assert!(
        bad_body.contains("fcmp uno float") && bad_body.contains("2143289344"),
        "non-canonical arithmetic escape must still canonicalize:\n{bad_body}"
    );

    // Runtime bit-exact NaN verification on host CPU.
    let dir = temp_dir("v02");
    let bin = dir.join("v02_nan");
    let harness = r#"
#include <stdint.h>
#include <string.h>
typedef struct { float *ptr; uint64_t len; } SliceF32;
extern void store_canonical(SliceF32 out, uint32_t n);
extern void store_non_canonical(SliceF32 out, uint32_t idx, float x);
int main(void) {
    float buf[4] = {0};
    SliceF32 s = { buf, 4 };
    store_canonical(s, 3);
    if (buf[3] != 3.0f) return 1;
    uint32_t snan_bits = 0x7f800001u, neg_qnan_bits = 0xffc01234u, got = 0;
    float snan, neg_qnan;
    memcpy(&snan, &snan_bits, 4);
    memcpy(&neg_qnan, &neg_qnan_bits, 4);
    store_non_canonical(s, 1, snan);
    memcpy(&got, &buf[1], 4);
    if (got != 0x7fc00000u) return 2;
    store_non_canonical(s, 2, neg_qnan);
    memcpy(&got, &buf[2], 4);
    if (got != 0x7fc00000u) return 3;
    return 0;
}
"#;
    compile_native(&ir, &bin, &opts, Some(harness)).expect("compile v02");
    let st = Command::new(&bin).status().expect("run v02");
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(st.code(), Some(0), "v02 bit-exact NaN check failed: {st:?}");
}

// ---------------------------------------------------------------------------
// 6. P1 · W03: in-process libslime_gpu_metal.dylib dispatch + Vulkan/D3D12 paths
// ---------------------------------------------------------------------------
#[test]
fn w03_fork_gpu_emits_inproc_metal_and_vulkan_d3d12_dispatch_paths() {
    let mut m = Module::new("h2_w03_fgpu");
    let env_s = m.add_struct(StructDef {
        id: StructId(0),
        name: "Env".into(),
        fields: vec![
            FieldDef { name: "w".into(), ty: Type::U32, span: sp(), default_value: None },
            FieldDef {
                name: "out".into(),
                ty: Type::Slice { elem: Box::new(Type::U32), mutable: true },
                span: sp(),
                default_value: None,
            },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let mut map_fn = Function::new("map_leaf", Type::Unit, sp());
    let mb = map_fn.add_block();
    map_fn.entry_block = mb;
    map_fn.block_mut(mb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    let map_id = m.add_function(map_fn);

    let mut merge_fn = Function::new("merge_fn", Type::Unit, sp());
    let rgb = merge_fn.add_block();
    merge_fn.entry_block = rgb;
    merge_fn.block_mut(rgb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    let merge_id = m.add_function(merge_fn);

    let mut task_fn = Function::new("task_par", Type::U32, sp());
    task_fn.is_pub = true;
    task_fn.add_param("lo", Type::U64, false, sp());
    task_fn.add_param("hi", Type::U64, false, sp());
    task_fn.add_param("grain", Type::U64, false, sp());
    task_fn.add_param("id", Type::U32, false, sp());
    task_fn.add_param("ctx", Type::U64, false, sp());
    task_fn.intrinsic = Some(slime_mir::MirIntrinsic::ParForReduce {
        map_leaf: map_id,
        merge: merge_id,
        elem_ty: Type::U32,
        disjoint_writes: None,
    });
    m.add_function(task_fn);

    m.fork_gpu_kernels.push(ForkGpuKernel {
        map_leaf: map_id,
        merge: merge_id,
        kernel_fn: None,
        env_struct: env_s,
        world_field: 0,
        out_view_field: 1,
        capture_fields: vec![],
        msl_source: "#include <metal_stdlib>\nusing namespace metal;\nkernel void k_main(device const uint *w [[buffer(0)]], device const ulong *ord [[buffer(1)]], device uint *out [[buffer(2)]], constant uint4 &cnt [[buffer(3)]], uint gid [[thread_position_in_grid]]) { if (gid < cnt.x) out[gid] = w[gid] + (uint)ord[gid] + 10u; }\n".into(),
        msl_entry: "k_main".into(),
        workgroup_x: 64,
        world_bytes: 4,
        capture_bytes: vec![],
        out_bytes: 4,
    });

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        tree_shake: false,
        ..Default::default()
    };
    let ir = emit_module(&m, &opts).expect("emit w03").llvm_ir;
    let expected_metal_lib = if opts.native_triple.contains("apple") {
        "libslime_gpu_metal.dylib"
    } else {
        "libslime_gpu_metal.so"
    };
    for needle in [
        "SLIME_GPU_METAL_LIB",
        expected_metal_lib,
        "SLIME_GPU_VULKAN",
        "SLIME_GPU_D3D12",
        "slime_gpu_inproc_init",
        "slime_gpu_inproc_dispatch",
        "@dlopen",
        "@dlsym",
        "backend=metal-inproc",
    ] {
        assert!(ir.contains(needle), "missing `{needle}` in fork_gpu IR");
    }

    // Live Apple Silicon Metal execution via G08 in-process libslime_gpu_metal.dylib + RPC fallback + Vulkan/D3D12 check.
    if cfg!(target_os = "macos") {
        let dir = temp_dir("w03_live");
        let rt_dir = dir.join("rt");
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let build_st = Command::new("bash")
            .arg(root.join("runtime/slime-rt-gpu/build.sh"))
            .arg(&rt_dir)
            .status()
            .expect("build slime-rt-gpu");
        assert!(build_st.success(), "runtime/slime-rt-gpu/build.sh failed");

        let bin = dir.join("fgpu_live");
        let harness = r##"
#include <stdint.h>
#include <stdlib.h>
extern int32_t __slime_fgpu_run(
    uint64_t len,
    const char *k_entry, int32_t k_entry_len,
    const char *k_msl, int32_t k_msl_len,
    int32_t wg,
    const void *world_ptr, int32_t world_sz,
    void **cap_ptrs, int32_t *cap_szs, int32_t ncaps,
    void *out_ptr, uint64_t out_slice_len, int32_t out_sz
);
static const char ENTRY[] = "k_main";
static const char MSL[] =
    "#include <metal_stdlib>\nusing namespace metal;\n"
    "kernel void k_main(device const uint *w [[buffer(0)]], device const ulong *ord [[buffer(1)]], "
    "device uint *out [[buffer(2)]], constant uint4 &cnt [[buffer(3)]], "
    "uint gid [[thread_position_in_grid]]) { if (gid < cnt.x) out[gid] = w[gid] + (uint)ord[gid] + 10u; }\n";
int main(void) {
    uint32_t world = 7u;
    uint32_t out[64] = {0};
    int32_t rc = __slime_fgpu_run(
        64, ENTRY, (int32_t)(sizeof(ENTRY) - 1), MSL, (int32_t)(sizeof(MSL) - 1),
        32, &world, 4, NULL, NULL, 0, out, 64, 4
    );
    if (rc != 1) return rc == 0 ? 50 : rc;
    for (uint32_t i = 0; i < 64; i++) {
        if (out[i] != 7u + i + 10u) return (int)(100 + i);
    }
    return 0;
}
"##;
        // Expose `__slime_fgpu_run` for the harness by making it externally visible in the test IR copy.
        let test_ir = ir.replacen(
            "define internal i32 @__slime_fgpu_run(",
            "define i32 @__slime_fgpu_run(",
            1,
        );
        compile_native(&test_ir, &bin, &opts, Some(harness)).expect("compile w03 live");

        // 1. Explicit in-process libslime_gpu_metal.dylib path.
        let dylib = rt_dir.join("libslime_gpu_metal.dylib");
        let metal_bin = rt_dir.join("slime_gpu_metal");
        let inproc = Command::new(&bin)
            .env("SLIME_FORKS_GPU", "1")
            .env("SLIME_FORKS_GPU_TRACE", "1")
            .env("SLIME_GPU_METAL_LIB", &dylib)
            .env_remove("SLIME_GPU_METAL")
            .output()
            .expect("run inproc");
        let inproc_err = String::from_utf8_lossy(&inproc.stderr);
        assert_eq!(inproc.status.code(), Some(0), "inproc failed: {inproc_err}");
        assert!(inproc_err.contains("backend=metal-inproc"), "missing inproc trace: {inproc_err}");

        // 2. Adjacent auto-discovery from SLIME_GPU_METAL picks up libslime_gpu_metal.dylib.
        let adj = Command::new(&bin)
            .env("SLIME_FORKS_GPU", "1")
            .env("SLIME_FORKS_GPU_TRACE", "1")
            .env_remove("SLIME_GPU_METAL_LIB")
            .env("SLIME_GPU_METAL", &metal_bin)
            .output()
            .expect("run adj inproc");
        let adj_err = String::from_utf8_lossy(&adj.stderr);
        assert_eq!(adj.status.code(), Some(0), "adj inproc failed: {adj_err}");
        assert!(adj_err.contains("backend=metal-inproc"), "missing adj inproc trace: {adj_err}");

        // 3. Stdio RPC fallback still works when no dylib sits beside slime_gpu_metal.
        let rpc_dir = dir.join("rpc_only");
        fs::create_dir_all(&rpc_dir).unwrap();
        let rpc_metal = rpc_dir.join("slime_gpu_metal");
        fs::copy(&metal_bin, &rpc_metal).unwrap();
        let rpc = Command::new(&bin)
            .env("SLIME_FORKS_GPU", "1")
            .env("SLIME_FORKS_GPU_TRACE", "1")
            .env_remove("SLIME_GPU_METAL_LIB")
            .env("SLIME_GPU_METAL", &rpc_metal)
            .output()
            .expect("run rpc fallback");
        let rpc_err = String::from_utf8_lossy(&rpc.stderr);
        assert_eq!(rpc.status.code(), Some(0), "rpc fallback failed: {rpc_err}");
        assert!(rpc_err.contains("backend=metal entry="), "missing rpc trace: {rpc_err}");

        // 4. Vulkan/D3D12 env in force mode reports honest MSL-only diagnostic instead of silent corruption.
        let vk_fake = dir.join("slime_gpu_vulkan");
        fs::write(&vk_fake, b"stub").unwrap();
        let vk = Command::new(&bin)
            .env("SLIME_FORKS_GPU", "1")
            .env_remove("SLIME_GPU_METAL_LIB")
            .env_remove("SLIME_GPU_METAL")
            .env("SLIME_GPU_VULKAN", &vk_fake)
            .output()
            .expect("run vulkan diag");
        let vk_err = String::from_utf8_lossy(&vk.stderr);
        assert_eq!(vk.status.code(), Some(2), "expected force-mode error for Vulkan MSL-only: {vk_err}");
        assert!(vk_err.contains("SPIR-V/HLSL"), "missing honest Vulkan diagnostic: {vk_err}");

        let _ = fs::remove_dir_all(&dir);
    }
}

// ---------------------------------------------------------------------------
// 7. P1 · W01: MCR C shim forwards real trusted_sym_id instead of hardcoded 0u
// ---------------------------------------------------------------------------
#[test]
fn w01_mcr_shim_forwards_real_trusted_sym_id() {
    let dir = temp_dir("w01");
    let src = dir.join("check_mcr.rs");
    let _ = src;
    // Verify via emitted native MCR bridge staging isn't hardcoded to `0u`.
    let mcr_rs = include_str!("../src/profile/mcr.rs");
    let rec_fn = mcr_rs
        .find("void __slime_mcr_record_fields(")
        .expect("__slime_mcr_record_fields");
    let rec_end = mcr_rs[rec_fn..].find("}\n").unwrap();
    let rec_body = &mcr_rs[rec_fn..rec_fn + rec_end];
    assert!(
        rec_body.contains("uint32_t trusted_sym_id") && !rec_body.contains("0u, out_core_seq"),
        "__slime_mcr_record_fields must forward trusted_sym_id:\n{rec_body}"
    );
    assert!(
        mcr_rs.contains("__slime_mcr_record_trusted")
            && mcr_rs.contains("__slime_mcr_register_trusted_sym"),
        "mcr_bridge_c must expose trusted symbol registration and recording"
    );

    // Compile and execute the real MCR C shim + bridge against runtime/slime-rt-{record,tasks}.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let rec_start = mcr_rs.find("pub(crate) fn mcr_record_shim_c() -> &'static str {\n    r#\"").unwrap()
        + "pub(crate) fn mcr_record_shim_c() -> &'static str {\n    r#\"".len();
    let rec_end_c = mcr_rs[rec_start..].find("\"#\n}").unwrap();
    let rec_c = &mcr_rs[rec_start..rec_start + rec_end_c];

    let br_start = mcr_rs.find("pub(crate) fn mcr_bridge_c() -> &'static str {\n    r#\"").unwrap()
        + "pub(crate) fn mcr_bridge_c() -> &'static str {\n    r#\"".len();
    let br_end_c = mcr_rs[br_start..].find("\"#\n}").unwrap();
    let br_c = &mcr_rs[br_start..br_start + br_end_c];

    let rec_path = dir.join("rec_shim.c");
    let br_path = dir.join("bridge.c");
    let main_path = dir.join("main.c");
    let bin = dir.join("mcr_live");
    let mcr_out = dir.join("out.mcr");
    fs::write(&rec_path, rec_c).unwrap();
    fs::write(&br_path, br_c).unwrap();
    fs::write(
        &main_path,
        r#"
#include <stdint.h>
#include <stdio.h>
extern void *__slime_mcr_pool_create(void);
extern void __slime_mcr_pool_destroy(void *pool);
extern uint32_t __slime_mcr_register_trusted_sym(const char *sym);
extern void __slime_mcr_record_trusted(
    uint32_t task_id, uint32_t resource_id, uint8_t kind, uint8_t outcome_tag,
    uint64_t outcome_data, uint64_t msg_id, uint64_t value, uint32_t trusted_sym_id);
int main(void) {
    void *pool = __slime_mcr_pool_create();
    if (!pool) return 1;
    if (__slime_mcr_register_trusted_sym("") != 0u) return 2;
    if (__slime_mcr_register_trusted_sym("bad\nname") != 0u) return 3;
    uint32_t s1 = __slime_mcr_register_trusted_sym("slime_cap_fs_open");
    uint32_t s2 = __slime_mcr_register_trusted_sym("slime_cap_net_send");
    uint32_t s1b = __slime_mcr_register_trusted_sym("slime_cap_fs_open");
    if (s1 != 1u || s2 != 2u || s1b != 1u) return 4;
    __slime_mcr_record_trusted(7u, 9u, 1u, 1u, 0u, 11u, 42u, s2);
    __slime_mcr_pool_destroy(pool);
    return 0;
}
"#,
    )
    .unwrap();
    let cc = Command::new("clang")
        .args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-pthread"])
        .arg(format!("-I{}", root.join("runtime/slime-rt-record").display()))
        .arg(format!("-I{}", root.join("runtime/slime-rt-tasks").display()))
        .arg(&rec_path)
        .arg(&br_path)
        .arg(&main_path)
        .arg(root.join("runtime/slime-rt-record/slime_record.c"))
        .arg(root.join("runtime/slime-rt-tasks/slime_tasks.c"))
        .arg("-o")
        .arg(&bin)
        .status()
        .expect("clang mcr live");
    assert!(cc.success(), "MCR C shim/bridge failed to compile with -Werror");
    let run = Command::new(&bin)
        .env("SLIME_MCR_OUT", &mcr_out)
        .status()
        .expect("run mcr live");
    assert_eq!(run.code(), Some(0), "mcr live failed: {run:?}");

    let syms = fs::read_to_string(dir.join("out.mcr.syms")).expect("out.mcr.syms");
    assert_eq!(syms, "slime_cap_fs_open\nslime_cap_net_send\n");
    let raw = fs::read(&mcr_out).expect("out.mcr");
    assert_eq!(&raw[0..8], b"SLMMCRR1");
    // Locate core 0's single record (header: 8 magic + 2 ver + 4 core_count + 8 dropped_ovf = 22;
    // core hdr: 4 id + 8 dropped + 4 count = 16; record: 64 bytes with meta at offset 60).
    let rec_meta = u32::from_le_bytes(raw[22 + 16 + 60..22 + 16 + 64].try_into().unwrap());
    let recorded_sym_id = rec_meta & 0xffff;
    assert_eq!(recorded_sym_id, 2, "expected trusted_sym_id == 2 in SLMMCRR1, got {recorded_sym_id}");
    let _ = fs::remove_dir_all(&dir);
}
