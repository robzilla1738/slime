//! Regression tests for Win64 x86-64 aggregate ABI (`ptr` for sizes not in
//! `{1, 2, 4, 8}`), `uwtable(sync)` on Win64 `nounwind` functions, CodeView
//! module flags on `windows-msvc`, and unchanged SysV ABI on Linux/macOS.

use std::io::Write;
use std::process::{Command, Stdio};

use slime_diagnostics::SourceMap;
use slime_llvm::{
    compile_native, emit_module, emit_module_with_sources, AppAdapterObserver, AppAdapterSpec,
    CodegenOptions, OptLevel, Target,
};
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

    let _ = add_take_fn(&mut m, "take_vec2", Type::Vec2);
    let take_vec3 = add_take_fn(&mut m, "take_vec3", Type::Vec3);
    let _ = add_take_fn(&mut m, "take_vec4", Type::Vec4);
    let _ = add_take_fn(&mut m, "take_mat4", Type::Mat4);
    let _ = add_take_fn(&mut m, "take_s1", s1);
    let _ = add_take_fn(&mut m, "take_s2", s2.clone());
    let _ = add_take_fn(&mut m, "take_s3", s3.clone());
    let _ = add_take_fn(&mut m, "take_s4", s4);
    let _ = add_take_fn(&mut m, "take_s4b", s4b);
    let _ = add_take_fn(&mut m, "take_s4f", s4f);
    let _ = add_take_fn(&mut m, "take_s5", s5);
    let _ = add_take_fn(&mut m, "take_s6", s6);
    let _ = add_take_fn(&mut m, "take_s7", s7);
    let _ = add_take_fn(&mut m, "take_s8", s8);
    let _ = add_take_fn(&mut m, "take_s8b", s8b);
    let _ = add_take_fn(&mut m, "take_s12", s12);
    let _ = add_take_fn(&mut m, "take_s16", s16.clone());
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
    let slice_ty = Type::Slice {
        mutable: false,
        elem: Box::new(Type::I32),
    };
    let slice_ref_ty = Type::Ref {
        inner: Box::new(slice_ty.clone()),
        mutable: false,
    };
    let _ = add_take_fn(&mut m, "take_slice", slice_ty.clone());
    let take_slice_ref = add_take_fn(&mut m, "take_slice_ref", slice_ref_ty.clone());

    let add_ret_fn = |m: &mut Module, name: &str, ty: Type| {
        let mut f = Function::new(name, ty.clone(), sp());
        f.is_pub = true;
        let v = f.add_param("v", ty, false, sp());
        let bb = f.add_block();
        f.entry_block = bb;
        f.block_mut(bb).set_term(Terminator::Return {
            value: Operand::Copy(Place::local(v)),
            span: sp(),
        });
        m.add_function(f)
    };
    let ret_vec2 = add_ret_fn(&mut m, "ret_vec2", Type::Vec2);
    let ret_vec3 = add_ret_fn(&mut m, "ret_vec3", Type::Vec3);
    let _ = add_ret_fn(&mut m, "ret_vec4", Type::Vec4);
    let _ = add_ret_fn(&mut m, "ret_mat4", Type::Mat4);
    let _ = add_ret_fn(&mut m, "ret_s2", s2);
    let _ = add_ret_fn(&mut m, "ret_s3", s3);
    let _ = add_ret_fn(&mut m, "ret_s16", s16);
    let _ = add_ret_fn(&mut m, "ret_slice", slice_ty);

    let mut call_ret = Function::new("call_ret_and_slice_ref", Type::Vec3, sp());
    call_ret.is_pub = true;
    let cr_out = call_ret.add_param("out", Type::Ref { inner: Box::new(Type::I32), mutable: true }, false, sp());
    let cr_v2 = call_ret.add_param("v2", Type::Vec2, false, sp());
    let cr_v3 = call_ret.add_param("v3", Type::Vec3, false, sp());
    let cr_sr = call_ret.add_param("sr", slice_ref_ty, false, sp());
    let cr_r2 = call_ret.add_local("r2", Type::Vec2, false, sp());
    let cr_r3 = call_ret.add_local("r3", Type::Vec3, false, sp());
    let cb0 = call_ret.add_block();
    let cb1 = call_ret.add_block();
    let cb2 = call_ret.add_block();
    let cb3 = call_ret.add_block();
    call_ret.entry_block = cb0;
    call_ret.block_mut(cb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(take_slice_ref),
        args: vec![Operand::Copy(Place::local(cr_out)), Operand::Copy(Place::local(cr_sr))],
        dst: None,
        next: cb1,
        span: sp(),
    });
    call_ret.block_mut(cb1).set_term(Terminator::Call {
        callee: Operand::FuncRef(ret_vec2),
        args: vec![Operand::Copy(Place::local(cr_v2))],
        dst: Some(Place::local(cr_r2)),
        next: cb2,
        span: sp(),
    });
    call_ret.block_mut(cb2).set_term(Terminator::Call {
        callee: Operand::FuncRef(ret_vec3),
        args: vec![Operand::Copy(Place::local(cr_v3))],
        dst: Some(Place::local(cr_r3)),
        next: cb3,
        span: sp(),
    });
    call_ret.block_mut(cb3).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(cr_r3)),
        span: sp(),
    });
    m.add_function(call_ret);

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
        disjoint_writes: None,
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
        "take_slice", "take_slice_ref",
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
        ("take_vec2", "i64"),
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

    // Return ABI matches Clang Win64 (`i8|i16|i32|i64` for {1,2,4,8}B, `sret` otherwise).
    assert!(def_line(&ir, "ret_vec2").starts_with("define i64 @ret_vec2(i64 %p0)"), "{}", def_line(&ir, "ret_vec2"));
    assert!(def_line(&ir, "ret_s2").starts_with("define i16 @ret_s2(i16 %p0)"), "{}", def_line(&ir, "ret_s2"));
    for (name, sret) in [
        ("ret_vec3", "ptr sret([3 x float]) align 4 %__sret"),
        ("ret_vec4", "ptr sret([4 x float]) align 4 %__sret"),
        ("ret_mat4", "ptr sret([16 x float]) align 4 %__sret"),
        ("ret_s3", "ptr sret(%struct.S2) align 1 %__sret"),
        ("ret_s16", "ptr sret(%struct.S9) align 8 %__sret"),
        ("ret_slice", "ptr sret(%slime.Slice) align 8 %__sret"),
    ] {
        let sig = def_line(&ir, name);
        assert!(
            sig.starts_with(&format!("define void @{name}({sret}, ptr %p0)")),
            "expected Win64 sret for {name}, got: {sig}"
        );
    }
    let cr_sig = def_line(&ir, "call_ret_and_slice_ref");
    assert!(
        cr_sig.contains("ptr sret([3 x float]) align 4 %__sret, ") && cr_sig.contains("i64 %p1, ptr %p2, ptr %p3)"),
        "unexpected call_ret_and_slice_ref sig: {cr_sig}"
    );
    assert!(ir.contains("call i64 @ret_vec2(i64 "), "expected coerced ret_vec2 call:\n{ir}");
    assert!(ir.contains("call void @ret_vec3(ptr sret([3 x float]) align 4 "), "expected sret ret_vec3 call:\n{ir}");

    let pf_sig = def_line(&ir, "pf_reduce_v3");
    assert!(
        pf_sig.contains("ptr sret([3 x float]) align 4 %__sret, i64 %p0, i64 %p1, i64 %p2, ptr %p3, i64 %p4"),
        "expected ParForReduce Vec3 sret + indirect identity param: {pf_sig}"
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

    assert!(def_line(&ir, "take_vec2").contains(", [2 x float] %p1)"));
    assert!(def_line(&ir, "take_vec3").contains(", { <2 x float>, float } %p1)"));
    assert!(def_line(&ir, "ret_vec2").starts_with("define [2 x float] @ret_vec2([2 x float] %p0)"));
    assert!(def_line(&ir, "ret_vec3").starts_with("define [3 x float] @ret_vec3({ <2 x float>, float } %p0)"));
    assert!(def_line(&ir, "vec3_after7").contains("ptr byval([3 x float]) align 8 %p7)"));
    assert!(def_line(&ir, "take_slice").contains(", %slime.Slice %p1)"));
    assert!(def_line(&ir, "take_slice_ref").contains(", %slime.Slice %p1)"));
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

    let eid_sr = slime_mir::ExternFnId(1);
    let s2 = add_struct(&mut m, "S2", vec![Type::Bool, Type::Bool]);
    let slice_ref = Type::Ref {
        inner: Box::new(Type::Slice {
            mutable: false,
            elem: Box::new(Type::I32),
        }),
        mutable: false,
    };
    m.extern_fns.push(slime_mir::ExternFnDef {
        id: eid_sr,
        symbol: "ext_roundtrip".to_owned(),
        library: None,
        params: vec![Type::Vec3, Type::Vec2, s2.clone(), slice_ref.clone()],
        param_is_mut_ptr: vec![false, false, false, false],
        ret: Type::Vec3,
    });
    let mut wrap = Function::new("wrap_roundtrip", Type::Vec3, sp());
    wrap.is_pub = true;
    wrap.add_param("v3", Type::Vec3, false, sp());
    wrap.add_param("v2", Type::Vec2, false, sp());
    wrap.add_param("s2", s2, false, sp());
    wrap.add_param("sr", slice_ref, false, sp());
    wrap.extern_c = Some(eid_sr);
    let wb = wrap.add_block();
    wrap.entry_block = wb;
    wrap.block_mut(wb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Vec3([0.0, 0.0, 0.0])),
        span: sp(),
    });
    m.add_function(wrap);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        native_triple: "x86_64-pc-windows-msvc".to_owned(),
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&m, &opts).expect("emit win64 extern ir").llvm_ir;
    opt_verify(&ir, "win64 extern_c");
    assert!(
        ir.contains("declare void @ext_take_vec3(ptr)"),
        "ops/module.rs must emit ABI-lowered extern_fn declare:\n{ir}"
    );
    assert!(
        ir.contains("declare void @ext_roundtrip(ptr sret([3 x float]) align 4, ptr, i64, i16, ptr)"),
        "ops/module.rs must emit sret/coerced/indirect extern_fn declare:\n{ir}"
    );
    assert!(
        ir.contains("call void @ext_roundtrip(ptr sret([3 x float]) align 4 %__sret, ptr %p0, i64 %p1, i16 %p2, ptr %p3)"),
        "extern_c wrapper must forward ABI-lowered args:\n{ir}"
    );
    let ext_call = ir
        .lines()
        .find(|l| l.contains("call void @ext_take_vec3("))
        .unwrap_or_else(|| panic!("missing call to @ext_take_vec3 in:\n{ir}"));
    assert!(
        ext_call.contains("call void @ext_take_vec3(ptr ") && !ext_call.contains("ptr %l0"),
        "Win64 extern_c caller must pass a fresh temp copy, not %l0: {ext_call}"
    );
}

fn build_vec3_world_app_module() -> (Module, AppAdapterSpec) {
    let mut m = Module::new("vec3_world_app");

    let mut init = Function::new("w_init", Type::Vec3, sp());
    let ib = init.add_block();
    init.entry_block = ib;
    init.block_mut(ib).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Vec3([3.0, 4.0, 12.0])),
        span: sp(),
    });
    m.add_function(init);

    let mut step = Function::new("w_step", Type::Vec3, sp());
    let sw = step.add_param("w", Type::Vec3, false, sp());
    step.add_param("input_bits", Type::I32, false, sp());
    step.add_param("dt", Type::F32, false, sp());
    let sb = step.add_block();
    step.entry_block = sb;
    step.block_mut(sb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(sw)),
        span: sp(),
    });
    m.add_function(step);

    let mut dispose = Function::new("w_dispose", Type::Unit, sp());
    dispose.add_param("w", Type::Vec3, false, sp());
    let db = dispose.add_block();
    dispose.entry_block = db;
    dispose.block_mut(db).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(dispose);

    let mut pack = Function::new("w_pack", Type::I32, sp());
    pack.add_param("w", Type::Vec3, false, sp());
    pack.add_param(
        "out",
        Type::Slice {
            mutable: true,
            elem: Box::new(Type::I32),
        },
        false,
        sp(),
    );
    let pb = pack.add_block();
    pack.entry_block = pb;
    pack.block_mut(pb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(1)),
        span: sp(),
    });
    m.add_function(pack);

    let mut obs = Function::new("w_yz_sum", Type::F32, sp());
    let ow = obs.add_param("w", Type::Vec3, false, sp());
    let oy = obs.add_local("y", Type::F32, false, sp());
    let oz = obs.add_local("z", Type::F32, false, sp());
    let os = obs.add_local("s", Type::F32, false, sp());
    let ob = obs.add_block();
    obs.entry_block = ob;
    obs.block_mut(ob).push(Statement::Assign {
        place: Place::local(oy),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: ow,
            projections: vec![Projection::Field(1)],
        })),
        span: sp(),
    });
    obs.block_mut(ob).push(Statement::Assign {
        place: Place::local(oz),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: ow,
            projections: vec![Projection::Field(2)],
        })),
        span: sp(),
    });
    obs.block_mut(ob).push(Statement::Assign {
        place: Place::local(os),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::Copy(Place::local(oy)),
            rhs: Operand::Copy(Place::local(oz)),
        },
        span: sp(),
    });
    obs.block_mut(ob).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(os)),
        span: sp(),
    });
    m.add_function(obs);

    let spec = AppAdapterSpec {
        init_fn: "w_init".to_owned(),
        step_fn: "w_step".to_owned(),
        dispose_fn: Some("w_dispose".to_owned()),
        render_pack_fn: Some("w_pack".to_owned()),
        render_elem_bytes: 4,
        render_capacity: 4,
        observers: vec![AppAdapterObserver {
            mir_fn: "w_yz_sum".to_owned(),
            export_name: "slime_app_yz_sum".to_owned(),
        }],
    };
    (m, spec)
}

#[test]
fn app_adapter_win64_slice_and_sysv_vec3_world_safe() {
    let (m, spec) = build_vec3_world_app_module();

    // Win64: render_pack_fn by-value Slice must be passed as indirect `ptr %sl`.
    let win_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        native_triple: "x86_64-pc-windows-msvc".to_owned(),
        tree_shake: false,
        app_adapter: Some(spec.clone()),
        ..CodegenOptions::default()
    };
    let win_ir = emit_module(&m, &win_opts).expect("emit win64 app_adapter ir").llvm_ir;
    opt_verify(&win_ir, "win64 app_adapter");
    assert!(
        def_line(&win_ir, "w_pack").contains(", ptr %p1)"),
        "Win64 w_pack must receive Slice indirectly:\n{}",
        def_line(&win_ir, "w_pack")
    );
    assert!(
        win_ir.contains("call i32 @w_pack(ptr @__slime_app_world, ptr %sl)"),
        "Win64 __slime_app_pack_now must pass Slice as ptr %sl:\n{win_ir}"
    );
    assert!(
        !win_ir.contains("load { ptr, i64 }, ptr %sl"),
        "Win64 __slime_app_pack_now must not pass Slice by value:\n{win_ir}"
    );
    for name in [
        "__slime_app_pack_now",
        "slime_app_dispose",
        "slime_app_init",
        "slime_app_step",
        "slime_app_render_ptr",
        "slime_app_render_count",
        "slime_app_yz_sum",
    ] {
        let sig = def_line(&win_ir, name);
        assert!(
            sig.contains("nounwind uwtable(sync)"),
            "Win64 app_adapter fn {name} missing uwtable(sync): {sig}"
        );
    }
    assert!(
        !def_line(&win_ir, "__slime_app_pack_now").contains("#0"),
        "__slime_app_pack_now must not carry #0 (memory(none) hazard)"
    );
    assert!(
        win_ir.contains("call void @w_init(ptr sret([3 x float]) align 4 %wtmp)"),
        "Win64 slime_app_init must use sret for Vec3 world:\n{win_ir}"
    );
    assert!(
        win_ir.contains("call void @w_step(ptr sret([3 x float]) align 4 %nwtmp, ptr @__slime_app_world"),
        "Win64 slime_app_step must use non-aliasing sret %nwtmp for Vec3 world:\n{win_ir}"
    );

    // SysV x86-64: Vec3 World must stage through a zero-init slot instead of a 16B load from 12B global.
    let sysv_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        native_triple: "x86_64-unknown-linux-gnu".to_owned(),
        tree_shake: false,
        app_adapter: Some(spec.clone()),
        ..CodegenOptions::default()
    };
    let sysv_ir = emit_module(&m, &sysv_opts).expect("emit sysv app_adapter ir").llvm_ir;
    opt_verify(&sysv_ir, "sysv app_adapter");
    assert!(
        !sysv_ir.contains("load { <2 x float>, float }, ptr @__slime_app_world"),
        "SysV app_adapter must not over-read 12B @__slime_app_world as 16B:\n{sysv_ir}"
    );
    assert_eq!(
        sysv_ir
            .matches("load [3 x float], ptr @__slime_app_world, align 4")
            .count(),
        4,
        "expected all 4 adapter call sites to load [3 x float]:\n{sysv_ir}"
    );
    assert_eq!(
        sysv_ir
            .matches("store { <2 x float>, float } zeroinitializer, ptr %wslot, align 8")
            .count(),
        4,
        "expected all 4 adapter call sites to zero-init %wslot:\n{sysv_ir}"
    );

    // Live native execution: verify y+z = 16.0 across init, step, observer, and dispose.
    let live_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        tree_shake: false,
        app_adapter: Some(spec),
        ..CodegenOptions::default()
    };
    let live_ir = emit_module(&m, &live_opts).expect("emit native app_adapter ir").llvm_ir;
    let harness = r#"
#include <stdio.h>
extern int slime_app_init(int);
extern int slime_app_step(int, float);
extern float slime_app_yz_sum(void);
extern int slime_app_render_count(void);
extern void slime_app_dispose(void);
int main(void) {
    if (slime_app_init(0) != 0) return 1;
    if (slime_app_step(0, 0.016f) != 0) return 2;
    float s = slime_app_yz_sum();
    if (s != 16.0f) {
        fprintf(stderr, "FAIL yz_sum: got=%f exp=16.0\n", s);
        return 3;
    }
    if (slime_app_render_count() != 1) return 4;
    slime_app_dispose();
    return 0;
}
"#;
    let dir = std::env::temp_dir().join(format!("slime_app_vec3_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let exe = dir.join("app_vec3_live");
    compile_native(&live_ir, &exe, &live_opts, Some(harness)).expect("compile native app_adapter");
    let out = Command::new(&exe).output().expect("run");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "vec3 app_adapter failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn win64_small_struct_call_verifies_zero_init() {
    let mut m = Module::new("win64_small_call");
    let s2 = add_struct(&mut m, "S2", vec![Type::Bool, Type::Bool]);
    let take_s2 = add_take_fn(&mut m, "take_s2", s2.clone());
    let mut caller = Function::new("call_s2", Type::Unit, sp());
    caller.is_pub = true;
    let out = caller.add_param("out", Type::Ref { inner: Box::new(Type::I32), mutable: true }, false, sp());
    let v = caller.add_param("v", s2, false, sp());
    let b0 = caller.add_block();
    let b1 = caller.add_block();
    caller.entry_block = b0;
    caller.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(take_s2),
        args: vec![Operand::Copy(Place::local(out)), Operand::Copy(Place::local(v))],
        dst: None,
        next: b1,
        span: sp(),
    });
    caller.block_mut(b1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(caller);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        native_triple: "x86_64-pc-windows-msvc".to_owned(),
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&m, &opts).expect("emit win64 s2 ir").llvm_ir;
    opt_verify(&ir, "win64 small struct call");
    assert!(
        ir.contains("call void @take_s2(ptr ") && ir.contains(", i16 "),
        "Win64 call_s2 must coerce S2 to i16:\n{ir}"
    );
}

#[test]
fn win64_shared_weak_and_fat_ptr_intrinsics_verify_and_write_sret() {
    let mut m = Module::new("win64_intrinsics");
    let shared_ty = add_struct(&mut m, "SharedV3", vec![Type::I64]);
    let weak_ty = add_struct(&mut m, "WeakV3", vec![Type::I64]);
    let fat_ty = add_struct(&mut m, "FatV3", vec![Type::I64, Type::I64]);
    let (shared_sid, fat_sid, weak_sid) = match (&shared_ty, &fat_ty, &weak_ty) {
        (Type::Struct(ss), Type::Struct(fs), Type::Struct(ws)) => (*ss, *fs, *ws),
        _ => unreachable!(),
    };
    m.fat_ptr_structs.insert(fat_sid, slime_mir::FatPtrDef { owned: true });

    let mut impl_get = Function::new("impl_get_v3", Type::Vec3, sp());
    let ig_self = impl_get.add_param("self", Type::Vec3, false, sp());
    let igb = impl_get.add_block();
    impl_get.entry_block = igb;
    impl_get.block_mut(igb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(ig_self)),
        span: sp(),
    });
    let impl_get_id = m.add_function(impl_get);
    let mut impl_drop = Function::new("impl_drop_v3", Type::Unit, sp());
    impl_drop.add_param("self", Type::Vec3, false, sp());
    let idb = impl_drop.add_block();
    impl_drop.entry_block = idb;
    impl_drop.block_mut(idb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    let impl_drop_id = m.add_function(impl_drop);
    let vid = slime_mir::VtableId(0);
    m.vtables.push(slime_mir::VtableDef {
        id: vid,
        concrete_ty: Type::Vec3,
        drop_fn: Some(impl_drop_id),
        methods: vec![impl_get_id],
    });

    let add_intr = |m: &mut Module, name: &str, params: Vec<Type>, ret: Type, intr: MirIntrinsic| {
        let mut f = Function::new(name, ret, sp());
        f.is_pub = true;
        for (i, pty) in params.into_iter().enumerate() {
            f.add_param(format!("a{i}"), pty, false, sp());
        }
        f.intrinsic = Some(intr);
        let bb = f.add_block();
        f.entry_block = bb;
        f.block_mut(bb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(),
        });
        m.add_function(f)
    };

    let _ = add_intr(
        &mut m,
        "sh_new_v3",
        vec![Type::Vec3],
        shared_ty.clone(),
        MirIntrinsic::SharedNew { inner_ty: Type::Vec3, shared_struct: shared_sid },
    );
    let _ = add_intr(
        &mut m,
        "sh_clone",
        vec![shared_ty.clone()],
        shared_ty.clone(),
        MirIntrinsic::SharedClone { shared_struct: shared_sid },
    );
    let _ = add_intr(
        &mut m,
        "sh_get_v2",
        vec![shared_ty.clone()],
        Type::Vec2,
        MirIntrinsic::SharedGet { inner_ty: Type::Vec2, shared_struct: shared_sid },
    );
    let _ = add_intr(
        &mut m,
        "sh_get_v3",
        vec![shared_ty.clone()],
        Type::Vec3,
        MirIntrinsic::SharedGet { inner_ty: Type::Vec3, shared_struct: shared_sid },
    );
    let _ = add_intr(
        &mut m,
        "sh_get_unit",
        vec![shared_ty.clone()],
        Type::Unit,
        MirIntrinsic::SharedGet { inner_ty: Type::Unit, shared_struct: shared_sid },
    );
    let _ = add_intr(
        &mut m,
        "sh_rc",
        vec![shared_ty.clone()],
        Type::I64,
        MirIntrinsic::SharedRefCount { shared_struct: shared_sid },
    );
    let _ = add_intr(
        &mut m,
        "sh_drop",
        vec![shared_ty.clone()],
        Type::Unit,
        MirIntrinsic::SharedDrop {
            inner_ty: Type::Vec3,
            shared_struct: shared_sid,
            drop_fn: Some(impl_drop_id),
        },
    );
    let _ = add_intr(
        &mut m,
        "wk_down",
        vec![shared_ty],
        weak_ty.clone(),
        MirIntrinsic::WeakDowngrade {
            shared_struct: shared_sid,
            weak_struct: weak_sid,
        },
    );
    let _ = add_intr(
        &mut m,
        "wk_clone",
        vec![weak_ty.clone()],
        weak_ty.clone(),
        MirIntrinsic::WeakClone { weak_struct: weak_sid },
    );
    let _ = add_intr(
        &mut m,
        "wk_up",
        vec![weak_ty.clone()],
        Type::I64,
        MirIntrinsic::WeakUpgrade { weak_struct: weak_sid },
    );
    let _ = add_intr(
        &mut m,
        "wk_sc",
        vec![weak_ty.clone()],
        Type::I64,
        MirIntrinsic::WeakStrongCount { weak_struct: weak_sid },
    );
    let _ = add_intr(
        &mut m,
        "wk_wc",
        vec![weak_ty.clone()],
        Type::I64,
        MirIntrinsic::WeakWeakCount { weak_struct: weak_sid },
    );
    let _ = add_intr(
        &mut m,
        "wk_drop",
        vec![weak_ty],
        Type::Unit,
        MirIntrinsic::WeakDrop { weak_struct: weak_sid },
    );
    let _ = add_intr(
        &mut m,
        "fp_make",
        vec![Type::Vec3],
        fat_ty.clone(),
        MirIntrinsic::FatPtrMake {
            fat_struct: fat_sid,
            vtable: vid,
            data_ty: Type::Vec3,
            owned: true,
        },
    );
    let _ = add_intr(
        &mut m,
        "fp_call",
        vec![fat_ty.clone()],
        Type::Vec3,
        MirIntrinsic::FatPtrCall {
            fat_struct: fat_sid,
            method_index: 0,
            consumes: true,
        },
    );
    let _ = add_intr(
        &mut m,
        "fp_drop",
        vec![fat_ty],
        Type::Unit,
        MirIntrinsic::FatPtrDrop { fat_struct: fat_sid },
    );

    let win_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        native_triple: "x86_64-pc-windows-msvc".to_owned(),
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let win_ir = emit_module(&m, &win_opts).expect("emit win64 intrinsics ir").llvm_ir;
    opt_verify(&win_ir, "win64 shared/weak/fatptr intrinsics");
    let sh_v3 = win_ir.split("define internal void @sh_get_v3").nth(1).expect("sh_get_v3");
    let sh_v3_body = sh_v3.split('}').next().expect("sh_get_v3 body");
    assert!(
        sh_v3_body.contains("store [3 x float] %val, ptr %__sret, align 4"),
        "Win64 SharedGet<Vec3> must store into %__sret:\n{sh_v3_body}"
    );
    let fp_make = win_ir.split("define internal void @fp_make").nth(1).expect("fp_make");
    let fp_make_body = fp_make.split('}').next().expect("fp_make body");
    assert!(
        fp_make_body.contains("store i64 %dw, ptr %__sret, align 8")
            && fp_make_body.contains("store i64 0, ptr %fvp, align 8"),
        "Win64 FatPtrMake must write both words to %__sret:\n{fp_make_body}"
    );

    let sysv_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        native_triple: "x86_64-unknown-linux-gnu".to_owned(),
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let sysv_ir = emit_module(&m, &sysv_opts).expect("emit sysv intrinsics ir").llvm_ir;
    opt_verify(&sysv_ir, "sysv shared/weak/fatptr intrinsics");
}

#[test]
fn win64_sret_and_indirect_relax_proved_memory_effects() {
    let mut m = Module::new("win64_sret_facts");

    // 1. Pure sret-only function: `make_vec3(x: f32) -> Vec3`
    let mut mk = Function::new("make_vec3", Type::Vec3, sp());
    mk.is_pub = true;
    mk.add_param("x", Type::F32, false, sp());
    let b = mk.add_block();
    mk.entry_block = b;
    let out = mk.add_local("out", Type::Vec3, false, sp());
    mk.blocks[b.index()].push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Aggregate {
            kind: slime_mir::AggregateKind::Vec3,
            operands: vec![
                Operand::copy_local(slime_mir::LocalId(0)),
                Operand::Const(ConstValue::F32(2.0)),
                Operand::Const(ConstValue::F32(3.0)),
            ],
        },
        span: sp(),
    });
    mk.blocks[b.index()].set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(),
    });
    m.add_function(mk);

    // 2. Pure sret + indirect param: `bump_vec3(v: Vec3) -> Vec3`
    let mut bump = Function::new("bump_vec3", Type::Vec3, sp());
    bump.is_pub = true;
    bump.add_param("v", Type::Vec3, false, sp());
    let bb = bump.add_block();
    bump.entry_block = bb;
    bump.blocks[bb.index()].set_term(Terminator::Return {
        value: Operand::copy_local(slime_mir::LocalId(0)),
        span: sp(),
    });
    m.add_function(bump);

    // 3. Pure indirect param with scalar return: `read_vec3_x(v: Vec3) -> f32`
    let mut rx = Function::new("read_vec3_x", Type::F32, sp());
    rx.is_pub = true;
    rx.add_param("v", Type::Vec3, false, sp());
    let rb = rx.add_block();
    rx.entry_block = rb;
    let vx = rx.add_local("vx", Type::F32, false, sp());
    rx.blocks[rb.index()].push(Statement::Assign {
        place: Place::local(vx),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(slime_mir::LocalId(0)).field(0))),
        span: sp(),
    });
    rx.blocks[rb.index()].set_term(Terminator::Return {
        value: Operand::copy_local(vx),
        span: sp(),
    });
    m.add_function(rx);

    // 4. SysV byval param with scalar return: `read_big_x(s: Big24) -> i64`
    let big_ty = add_struct(&mut m, "Big24", vec![Type::I64, Type::I64, Type::I64]);
    let mut rbx = Function::new("read_big_x", Type::I64, sp());
    rbx.is_pub = true;
    rbx.add_param("s", big_ty, false, sp());
    let rbb = rbx.add_block();
    rbx.entry_block = rbb;
    let sx = rbx.add_local("sx", Type::I64, false, sp());
    rbx.blocks[rbb.index()].push(Statement::Assign {
        place: Place::local(sx),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(slime_mir::LocalId(0)).field(0))),
        span: sp(),
    });
    rbx.blocks[rbb.index()].set_term(Terminator::Return {
        value: Operand::copy_local(sx),
        span: sp(),
    });
    m.add_function(rbx);

    let attr_body = |ir: &str, name: &str| -> String {
        let def = def_line(ir, name);
        let gid = def
            .rsplit('#')
            .next()
            .expect("attr group")
            .trim()
            .trim_end_matches('{')
            .trim();
        let needle = format!("attributes #{gid} = {{");
        ir.lines()
            .find(|l| l.starts_with(&needle))
            .unwrap_or_else(|| panic!("missing {needle} in:\n{ir}"))
            .to_owned()
    };

    let win_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        native_triple: "x86_64-pc-windows-msvc".to_owned(),
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let win_ir = emit_module(&m, &win_opts).expect("emit win64").llvm_ir;
    opt_verify(&win_ir, "win64 sret/indirect facts");
    for name in ["make_vec3", "bump_vec3"] {
        let body = attr_body(&win_ir, name);
        assert!(
            body.contains("memory(argmem: readwrite)") && !body.contains("speculatable"),
            "{name} must relax to memory(argmem: readwrite) without speculatable: {body}"
        );
    }
    let rx_body = attr_body(&win_ir, "read_vec3_x");
    assert!(
        rx_body.contains("memory(argmem: read)") && !rx_body.contains("speculatable"),
        "read_vec3_x must relax to memory(argmem: read) without speculatable: {rx_body}"
    );

    if let Ok(mut child) = Command::new("opt")
        .args(["-passes=default<O3>", "-S"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(win_ir.as_bytes()).expect("write win_ir");
        }
        let out = child.wait_with_output().expect("opt wait");
        assert!(out.status.success(), "opt -O3 failed:\n{}", String::from_utf8_lossy(&out.stderr));
        let opt_ir = String::from_utf8_lossy(&out.stdout);
        let mk_sec = opt_ir.split("define void @make_vec3").nth(1).expect("opt make_vec3");
        let mk_fn = mk_sec.split('}').next().expect("opt make_vec3 body");
        assert!(
            mk_fn.contains("store ") && mk_fn.contains("%__sret"),
            "opt -O3 must preserve sret store in @make_vec3:\n{mk_fn}"
        );
    }

    let sysv_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        native_triple: "x86_64-unknown-linux-gnu".to_owned(),
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let sysv_ir = emit_module(&m, &sysv_opts).expect("emit sysv").llvm_ir;
    opt_verify(&sysv_ir, "sysv byval facts");
    let rbx_body = attr_body(&sysv_ir, "read_big_x");
    assert!(
        rbx_body.contains("memory(argmem: read)") && !rbx_body.contains("speculatable"),
        "SysV byval read_big_x must not carry memory(none): {rbx_body}"
    );
}

#[test]
fn win64_worker_failure_respects_sret_and_coerced_return_abi() {
    let mut m = Module::new("win64_worker_abi");
    let add_trapping_fn = |m: &mut Module, name: &str, ret_ty: Type| {
        let mut f = Function::new(name, ret_ty.clone(), sp());
        f.is_pub = true;
        let cond = f.add_param("cond", Type::Bool, false, sp());
        let val = f.add_param("val", ret_ty, false, sp());
        let entry = f.add_block();
        let ok = f.add_block();
        let fail = f.add_block();
        f.entry_block = entry;
        f.block_mut(entry).set_term(Terminator::Branch {
            cond: Operand::Copy(Place::local(cond)),
            then_block: fail,
            else_block: ok,
            span: sp(),
        });
        f.block_mut(ok).set_term(Terminator::Return {
            value: Operand::Copy(Place::local(val)),
            span: sp(),
        });
        f.block_mut(fail).set_term(Terminator::Trap {
            code: slime_mir::TrapCode::Panic,
            span: sp(),
        });
        m.add_function(f)
    };
    let sret_id = add_trapping_fn(&mut m, "sret_helper", Type::Vec3);
    let coerced_id = add_trapping_fn(&mut m, "coerced_helper", Type::Vec2);

    let mut worker = Function::new("task_entry", Type::I32, sp());
    let _ctx = worker.add_param("ctx", Type::U64, false, sp());
    let wcond = worker.add_local("cond", Type::Bool, false, sp());
    let wv3 = worker.add_local("v3", Type::Vec3, false, sp());
    let wv2 = worker.add_local("v2", Type::Vec2, false, sp());
    let wr3 = worker.add_local("r3", Type::Vec3, false, sp());
    let wr2 = worker.add_local("r2", Type::Vec2, false, sp());
    let wb0 = worker.add_block();
    let wb1 = worker.add_block();
    let wb2 = worker.add_block();
    worker.entry_block = wb0;
    worker.block_mut(wb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(sret_id),
        args: vec![Operand::Copy(Place::local(wcond)), Operand::Copy(Place::local(wv3))],
        dst: Some(Place::local(wr3)),
        next: wb1,
        span: sp(),
    });
    worker.block_mut(wb1).set_term(Terminator::Call {
        callee: Operand::FuncRef(coerced_id),
        args: vec![Operand::Copy(Place::local(wcond)), Operand::Copy(Place::local(wv2))],
        dst: Some(Place::local(wr2)),
        next: wb2,
        span: sp(),
    });
    worker.block_mut(wb2).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(),
    });
    let worker_id = m.add_function(worker);

    let mut spawn = Function::new("spawn_worker", Type::U64, sp());
    spawn.is_pub = true;
    spawn.add_param("scope", Type::U64, false, sp());
    spawn.add_param("ctx", Type::U64, false, sp());
    spawn.intrinsic = Some(MirIntrinsic::TaskSpawn {
        task_fn: worker_id,
        on_cancel: None,
        discard: None,
    });
    let sb = spawn.add_block();
    spawn.entry_block = sb;
    spawn.block_mut(sb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U64(0)),
        span: sp(),
    });
    m.add_function(spawn);

    let win_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        native_triple: "x86_64-pc-windows-msvc".to_owned(),
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let win_ir = emit_module(&m, &win_opts).expect("emit win64 worker abi").llvm_ir;
    opt_verify(&win_ir, "win64 worker failure abi");

    let sret_worker = format!("__slime.worker.{sret_id}");
    let sret_def = def_line(&win_ir, &sret_worker);
    assert!(sret_def.starts_with("define internal void @"), "expected void sret worker: {sret_def}");
    let sret_body = win_ir.split(sret_def).nth(1).and_then(|s| s.split("\n}").next()).expect("sret body");
    assert!(sret_body.contains("  ret void"), "sret worker must return void:\n{sret_body}");
    assert!(!sret_body.contains("zeroinitializer"), "sret worker must not emit aggregate ret:\n{sret_body}");

    let coerced_worker = format!("__slime.worker.{coerced_id}");
    let coerced_def = def_line(&win_ir, &coerced_worker);
    assert!(coerced_def.starts_with("define internal i64 @"), "expected i64 coerced worker: {coerced_def}");
    let coerced_body = win_ir.split(coerced_def).nth(1).and_then(|s| s.split("\n}").next()).expect("coerced body");
    assert!(coerced_body.contains("  ret i64 zeroinitializer"), "coerced worker must return i64 zeroinitializer:\n{coerced_body}");
}
