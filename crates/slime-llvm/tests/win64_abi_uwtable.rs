//! Regression tests for Win64 x86-64 aggregate ABI (`ptr` for sizes not in
//! `{1, 2, 4, 8}`), `uwtable(sync)` on Win64 `nounwind` functions, CodeView
//! module flags on `windows-msvc`, and unchanged SysV ABI on Linux/macOS.

use std::io::Write;
use std::process::{Command, Stdio};

use slime_diagnostics::SourceMap;
use slime_llvm::{compile_native, emit_module, emit_module_with_sources, CodegenOptions, OptLevel, Target};
use slime_mir::{
    BinOp, ConstValue, FieldDef, Function, MirIntrinsic, Module, Operand, Place, Projection,
    Rvalue, Span, Statement, StructDef, Terminator, Type,
};

fn sp() -> Span {
    Span::new(0, 0, 1)
}

fn def_line<'a>(ir: &'a str, name: &str) -> &'a str {
    let needle = format!("@{name}(");
    ir.lines()
        .find(|l| l.starts_with("define ") && l.contains(&needle))
        .unwrap_or_else(|| panic!("missing definition for @{name} in:\n{ir}"))
}

fn opt_verify(ir: &str, label: &str) {
    let Ok(mut child) = Command::new("opt")
        .args(["-passes=verify", "-disable-output"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return;
    };
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(ir.as_bytes()).expect("write ir");
    }
    let out = child.wait_with_output().expect("opt wait");
    assert!(
        out.status.success(),
        "opt -passes=verify failed ({label}):\n{}\nIR:\n{ir}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn add_struct(m: &mut Module, name: &str, field_tys: Vec<Type>) -> Type {
    let id = slime_mir::StructId(m.structs.len() as u32);
    let fields = field_tys
        .into_iter()
        .enumerate()
        .map(|(i, ty)| FieldDef {
            name: format!("f{i}"),
            ty,
            span: sp(),
            default_value: None,
        })
        .collect();
    m.add_struct(StructDef {
        id,
        name: name.to_owned(),
        fields,
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    Type::Struct(id)
}

fn add_take_fn(m: &mut Module, name: &str, ty: Type) -> slime_mir::FuncId {
    let mut f = Function::new(name, Type::Unit, sp());
    f.is_pub = true;
    f.add_param("out", Type::Ref { inner: Box::new(Type::I32), mutable: true }, false, sp());
    f.add_param("v", ty, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(f)
}

fn build_abi_module() -> Module {
    let mut m = Module::new("win64_abi_test");

    let s1 = add_struct(&mut m, "S1", vec![Type::Bool]);
    let s2 = add_struct(&mut m, "S2", vec![Type::Bool, Type::Bool]);
    let s3 = add_struct(&mut m, "S3", vec![Type::Bool; 3]);
    let s4 = add_struct(&mut m, "S4", vec![Type::I32]);
    let s5 = add_struct(&mut m, "S5", vec![Type::Array(Box::new(Type::Bool), 5)]);
    let s6 = add_struct(&mut m, "S6", vec![Type::Array(Box::new(Type::Bool), 6)]);
    let s7 = add_struct(&mut m, "S7", vec![Type::Array(Box::new(Type::Bool), 7)]);
    let s8 = add_struct(&mut m, "S8", vec![Type::I64]);
    let s12 = add_struct(&mut m, "S12", vec![Type::F32; 3]);
    let s16 = add_struct(&mut m, "S16", vec![Type::I64; 2]);
    let s24 = add_struct(&mut m, "S24", vec![Type::I64; 3]);
    let s4b = add_struct(&mut m, "S4b", vec![Type::Bool; 4]);
    let s4f = add_struct(&mut m, "S4f", vec![Type::F32]);
    let s8b = add_struct(&mut m, "S8b", vec![Type::I32, Type::I32]);

    let take_vec3 = add_take_fn(&mut m, "take_vec3", Type::Vec3);
    let _ = add_take_fn(&mut m, "take_vec4", Type::Vec4);
    let _ = add_take_fn(&mut m, "take_mat4", Type::Mat4);
    let _ = add_take_fn(&mut m, "take_s1", s1);
    let _ = add_take_fn(&mut m, "take_s2", s2);
    let _ = add_take_fn(&mut m, "take_s3", s3);
    let _ = add_take_fn(&mut m, "take_s4", s4);
    let _ = add_take_fn(&mut m, "take_s4b", s4b);
    let _ = add_take_fn(&mut m, "take_s4f", s4f);
    let _ = add_take_fn(&mut m, "take_s5", s5);
    let _ = add_take_fn(&mut m, "take_s6", s6);
    let _ = add_take_fn(&mut m, "take_s7", s7);
    let _ = add_take_fn(&mut m, "take_s8", s8);
    let _ = add_take_fn(&mut m, "take_s8b", s8b);
    let _ = add_take_fn(&mut m, "take_s12", s12);
    let _ = add_take_fn(&mut m, "take_s16", s16);
    let _ = add_take_fn(&mut m, "take_s24", s24);

    let _ = add_take_fn(&mut m, "take_tup2", Type::Tuple(vec![Type::Bool; 2]));
    let _ = add_take_fn(&mut m, "take_tup3", Type::Tuple(vec![Type::Bool; 3]));
    let _ = add_take_fn(&mut m, "take_tup8", Type::Tuple(vec![Type::I32; 2]));
    let _ = add_take_fn(&mut m, "take_tup12", Type::Tuple(vec![Type::F32; 3]));
    let _ = add_take_fn(&mut m, "take_tup16", Type::Tuple(vec![Type::I64; 2]));

    let _ = add_take_fn(&mut m, "take_arr2", Type::Array(Box::new(Type::Bool), 2));
    let _ = add_take_fn(&mut m, "take_arr3", Type::Array(Box::new(Type::Bool), 3));
    let _ = add_take_fn(&mut m, "take_arr4", Type::Array(Box::new(Type::Bool), 4));
    let _ = add_take_fn(&mut m, "take_arr5", Type::Array(Box::new(Type::Bool), 5));
    let _ = add_take_fn(&mut m, "take_arr6", Type::Array(Box::new(Type::Bool), 6));
    let _ = add_take_fn(&mut m, "take_arr7", Type::Array(Box::new(Type::Bool), 7));
    let _ = add_take_fn(&mut m, "take_arr8", Type::Array(Box::new(Type::I32), 2));
    let _ = add_take_fn(&mut m, "take_arr12", Type::Array(Box::new(Type::F32), 3));
    let _ = add_take_fn(&mut m, "take_arr16", Type::Array(Box::new(Type::I64), 2));
    let _ = add_take_fn(
        &mut m,
        "take_slice",
        Type::Slice {
            mutable: false,
            elem: Box::new(Type::I32),
        },
    );

    // SysV SSE exhaustion boundary: 7 floats leave 1 XMM, so Vec3 spills to byval stack.
    let mut after7 = Function::new("vec3_after7", Type::F32, sp());
    after7.is_pub = true;
    for i in 0..7 {
        after7.add_param(format!("f{i}"), Type::F32, false, sp());
    }
    let v7 = after7.add_param("v", Type::Vec3, false, sp());
    let y7 = after7.add_local("y", Type::F32, false, sp());
    let z7 = after7.add_local("z", Type::F32, false, sp());
    let sum7 = after7.add_local("sum", Type::F32, false, sp());
    let ab = after7.add_block();
    after7.entry_block = ab;
    after7.block_mut(ab).push(Statement::Assign {
        place: Place::local(y7),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: v7,
            projections: vec![Projection::Field(1)],
        })),
        span: sp(),
    });
    after7.block_mut(ab).push(Statement::Assign {
        place: Place::local(z7),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: v7,
            projections: vec![Projection::Field(2)],
        })),
        span: sp(),
    });
    after7.block_mut(ab).push(Statement::Assign {
        place: Place::local(sum7),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::Copy(Place::local(y7)),
            rhs: Operand::Copy(Place::local(z7)),
        },
        span: sp(),
    });
    after7.block_mut(ab).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(sum7)),
        span: sp(),
    });
    m.add_function(after7);

    // Caller passing a constant Vec3 and forwarding a local Vec3 copy.
    let mut caller = Function::new("call_vec3", Type::Unit, sp());
    caller.is_pub = true;
    let out = caller.add_param("out", Type::Ref { inner: Box::new(Type::I32), mutable: true }, false, sp());
    let local_v = caller.add_param("v", Type::Vec3, false, sp());
    let tmp = caller.add_local("tmp", Type::Vec3, false, sp());
    let b0 = caller.add_block();
    let b1 = caller.add_block();
    let b2 = caller.add_block();
    caller.entry_block = b0;
    caller.block_mut(b0).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(local_v))),
        span: sp(),
    });
    caller.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(take_vec3),
        args: vec![
            Operand::Copy(Place::local(out)),
            Operand::Const(ConstValue::Vec3([3.0, 4.0, 0.0])),
        ],
        dst: None,
        next: b1,
        span: sp(),
    });
    caller.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(take_vec3),
        args: vec![Operand::Copy(Place::local(out)), Operand::Copy(Place::local(tmp))],
        dst: None,
        next: b2,
        span: sp(),
    });
    caller.block_mut(b2).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(caller);

    // ParForReduce with Vec3 exercises indirect identity parameter handling.
    let mut map_leaf = Function::new("pf_map_v3", Type::Unit, sp());
    map_leaf.add_param("lo", Type::I64, false, sp());
    map_leaf.add_param("hi", Type::I64, false, sp());
    map_leaf.add_param("acc", Type::Ref { inner: Box::new(Type::Vec3), mutable: true }, false, sp());
    map_leaf.add_param("ctx", Type::I64, false, sp());
    let mlb = map_leaf.add_block();
    map_leaf.entry_block = mlb;
    map_leaf.block_mut(mlb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    let map_id = m.add_function(map_leaf);

    let mut merge = Function::new("pf_merge_v3", Type::Unit, sp());
    merge.add_param("a", Type::Ref { inner: Box::new(Type::Vec3), mutable: false }, false, sp());
    merge.add_param("b", Type::Ref { inner: Box::new(Type::Vec3), mutable: false }, false, sp());
    merge.add_param("o", Type::Ref { inner: Box::new(Type::Vec3), mutable: true }, false, sp());
    merge.add_param("ctx", Type::I64, false, sp());
    let mgb = merge.add_block();
    merge.entry_block = mgb;
    merge.block_mut(mgb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    let merge_id = m.add_function(merge);

    let mut pf = Function::new("pf_reduce_v3", Type::Vec3, sp());
    pf.is_pub = true;
    pf.add_param("threads", Type::U64, false, sp());
    pf.add_param("len", Type::U64, false, sp());
    pf.add_param("leaf", Type::U64, false, sp());
    pf.add_param("identity", Type::Vec3, false, sp());
    pf.add_param("ctx", Type::U64, false, sp());
    pf.intrinsic = Some(MirIntrinsic::ParForReduce {
        elem_ty: Type::Vec3,
        map_leaf: map_id,
        merge: merge_id,
    });
    let pfb = pf.add_block();
    pf.entry_block = pfb;
    pf.block_mut(pfb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Vec3([0.0, 0.0, 0.0])),
        span: sp(),
    });
    m.add_function(pf);

    m
}

#[test]
fn win64_msvc_aggregates_uwtable_and_codeview_match_clang_abi() {
    let m = build_abi_module();
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        native_triple: "x86_64-pc-windows-msvc".to_owned(),
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&m, &opts).expect("emit win64 ir").llvm_ir;
    opt_verify(&ir, "x86_64-pc-windows-msvc");

    // Non-{1,2,4,8}-byte aggregates are passed indirectly via plain `ptr` (no `byval`).
    for name in [
        "take_vec3", "take_vec4", "take_mat4",
        "take_s3", "take_s5", "take_s6", "take_s7", "take_s12", "take_s16", "take_s24",
        "take_tup3", "take_tup12", "take_tup16",
        "take_arr3", "take_arr5", "take_arr6", "take_arr7", "take_arr12", "take_arr16",
        "take_slice",
    ] {
        let sig = def_line(&ir, name);
        assert!(
            sig.contains(", ptr %p1)"),
            "expected Win64 indirect ptr for {name}, got: {sig}"
        );
        assert!(!sig.contains("byval"), "Win64 must not emit byval for {name}: {sig}");
    }

    // {1,2,4,8}-byte aggregates coerce to single integer scalars matching Clang Win64.
    for (name, param_ty) in [
        ("take_s1", "i8"),
        ("take_s2", "i16"),
        ("take_s4", "i32"),
        ("take_s4b", "i32"),
        ("take_s4f", "i32"),
        ("take_s8", "i64"),
        ("take_s8b", "i64"),
        ("take_tup2", "i16"),
        ("take_tup8", "i64"),
        ("take_arr2", "i16"),
        ("take_arr4", "i32"),
        ("take_arr8", "i64"),
    ] {
        let sig = def_line(&ir, name);
        assert!(
            sig.contains(&format!(", {param_ty} %p1)")),
            "expected Win64 coerced {param_ty} for {name}, got: {sig}"
        );
    }

    let caller_sig = def_line(&ir, "call_vec3");
    assert!(caller_sig.contains(", ptr %p1)"), "caller sig: {caller_sig}");
    assert_eq!(
        ir.matches("call void @take_vec3(ptr ").count(),
        2,
        "expected both caller sites to pass Vec3 via ptr:\n{ir}"
    );

    let pf_sig = def_line(&ir, "pf_reduce_v3");
    assert!(
        pf_sig.contains("i64 %p2, ptr %p3, i64 %p4"),
        "expected ParForReduce Vec3 identity param as ptr: {pf_sig}"
    );

    let attr0 = ir
        .lines()
        .find(|l| l.starts_with("attributes #0 = "))
        .unwrap_or_else(|| panic!("missing attributes #0 in:\n{ir}"));
    assert!(
        attr0.contains("uwtable(sync)"),
        "attributes #0 must carry uwtable(sync) on Win64: {attr0}"
    );
    for line in ir.lines().filter(|l| l.starts_with("define ")) {
        assert!(
            line.contains("nounwind uwtable(sync)")
                || (line.contains("nounwind") && line.contains("#0")),
            "missing Win64 uwtable(sync) on: {line}"
        );
    }

    let mut sources = SourceMap::new();
    sources.add_file("abi.slime", "fn main() {}\n");
    let dbg_ir = emit_module_with_sources(&m, &opts, Some(&sources))
        .expect("emit win64 debug ir")
        .llvm_ir;
    opt_verify(&dbg_ir, "x86_64-pc-windows-msvc debug");
    assert!(dbg_ir.contains("!\"CodeView\", i32 1"), "expected CodeView module flag:\n{dbg_ir}");
    assert!(!dbg_ir.contains("!\"Dwarf Version\""), "unexpected DWARF flag on windows-msvc:\n{dbg_ir}");
}

#[test]
fn sysv_linux_abi_and_dwarf_remain_unchanged() {
    let m = build_abi_module();
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        native_triple: "x86_64-unknown-linux-gnu".to_owned(),
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&m, &opts).expect("emit linux ir").llvm_ir;
    opt_verify(&ir, "x86_64-unknown-linux-gnu");

    assert!(def_line(&ir, "take_vec3").contains(", { <2 x float>, float } %p1)"));
    assert!(def_line(&ir, "vec3_after7").contains("ptr byval([3 x float]) align 8 %p7)"));
    assert!(def_line(&ir, "take_slice").contains(", %slime.Slice %p1)"));
    assert!(def_line(&ir, "take_vec4").contains(", [4 x float] %p1)"));
    assert!(def_line(&ir, "take_s3").contains(", %struct.S2 %p1)"));
    assert!(def_line(&ir, "take_s12").contains(", %struct.S8 %p1)"));
    assert!(def_line(&ir, "take_s16").contains(", %struct.S9 %p1)"));
    assert!(def_line(&ir, "take_s24").contains("ptr byval(%struct.S10) align(8) %p1"));
    assert!(!ir.contains("uwtable(sync)"), "SysV Linux must not emit Win64 uwtable(sync)");

    let mut sources = SourceMap::new();
    sources.add_file("abi.slime", "fn main() {}\n");
    let dbg_ir = emit_module_with_sources(&m, &opts, Some(&sources))
        .expect("emit linux debug ir")
        .llvm_ir;
    opt_verify(&dbg_ir, "x86_64-unknown-linux-gnu debug");
    assert!(dbg_ir.contains("!\"Dwarf Version\", i32 4"));
    assert!(!dbg_ir.contains("!\"CodeView\""));
}

#[test]
fn native_c_calls_vec3_after7_live() {
    let m = build_abi_module();
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&m, &opts).expect("emit native ir").llvm_ir;
    let harness = r#"
#include <stdio.h>
typedef struct { float x, y, z; } vec3_t;
extern float vec3_after7(float, float, float, float, float, float, float, vec3_t);
int main(void) {
    vec3_t v = {3.0f, 4.0f, 12.0f};
    float r = vec3_after7(1.0f, 2.0f, 3.0f, 4.0f, 5.0f, 6.0f, 7.0f, v);
    if (r != 16.0f) {
        fprintf(stderr, "FAIL vec3_after7: got=%f exp=16.0\n", r);
        return 1;
    }
    return 0;
}
"#;
    let dir = std::env::temp_dir().join(format!("slime_abi_pr2_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let exe = dir.join("abi_pr2_live");
    compile_native(&ir, &exe, &opts, Some(harness)).expect("compile native");
    let out = Command::new(&exe).output().expect("run");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "vec3_after7 failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn win64_extern_c_caller_allocates_temp_copy() {
    let mut m = Module::new("win64_extern_copy");
    let eid = slime_mir::ExternFnId(0);
    m.extern_fns.push(slime_mir::ExternFnDef {
        id: eid,
        symbol: "ext_take_vec3".to_owned(),
        library: None,
        params: vec![Type::Vec3],
        param_is_mut_ptr: vec![false],
        ret: Type::Unit,
    });
    let mut ext_stub = Function::new("ext_take_vec3", Type::Unit, sp());
    ext_stub.add_param("v", Type::Vec3, false, sp());
    ext_stub.extern_c = Some(eid);
    let eb = ext_stub.add_block();
    ext_stub.entry_block = eb;
    ext_stub.block_mut(eb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    let ext_fid = m.add_function(ext_stub);

    let mut ext_caller = Function::new("call_ext_vec3", Type::Unit, sp());
    ext_caller.is_pub = true;
    let ev = ext_caller.add_param("v", Type::Vec3, false, sp());
    let eb0 = ext_caller.add_block();
    let eb1 = ext_caller.add_block();
    ext_caller.entry_block = eb0;
    ext_caller.block_mut(eb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(ext_fid),
        args: vec![Operand::Copy(Place::local(ev))],
        dst: None,
        next: eb1,
        span: sp(),
    });
    ext_caller.block_mut(eb1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(ext_caller);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        native_triple: "x86_64-pc-windows-msvc".to_owned(),
        tree_shake: false,
        ..CodegenOptions::default()
    };
    // Note: `ops/module.rs:276-281` still declares `extern_fns` with raw `llvm_type`
    // (untouched here due to PR #230); this test verifies the caller-side temp copy
    // emitted by `ops/term.rs` so Win64 `dead_on_return` C callees cannot overwrite `%l0`.
    let ir = emit_module(&m, &opts).expect("emit win64 extern ir").llvm_ir;
    let ext_call = ir
        .lines()
        .find(|l| l.contains("call void @ext_take_vec3("))
        .unwrap_or_else(|| panic!("missing call to @ext_take_vec3 in:\n{ir}"));
    assert!(
        ext_call.contains("call void @ext_take_vec3(ptr ") && !ext_call.contains("ptr %l0"),
        "Win64 extern_c caller must pass a fresh temp copy, not %l0: {ext_call}"
    );
}
