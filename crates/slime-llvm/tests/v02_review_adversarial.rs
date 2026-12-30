//! Blind adversarial tests for V02 LLVM proved facts, alias scopes,
//! parameter range/capture attributes, alignment, and NaN canonicalization deferral.
#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::process::Command;

use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::{
    AggregateKind, BinOp, BuildProfile, ConstValue, FieldDef, Function, Module, Operand, Place,
    Projection, Rvalue, Span, Statement, StructDef, StructId, Terminator, Type, UnOp, VtableDef,
    VtableId,
};

fn sp() -> Span {
    Span::synthetic()
}

fn fn_header<'a>(ir: &'a str, name: &str) -> &'a str {
    ir.lines()
        .find(|l| l.starts_with("define ") && l.contains(&format!("@{name}(")))
        .unwrap_or_else(|| panic!("missing definition for @{name} in IR:\n{ir}"))
}

fn fn_attr_group<'a>(ir: &'a str, name: &str) -> &'a str {
    let hdr = fn_header(ir, name);
    let gid = hdr
        .rsplit('#')
        .next()
        .and_then(|s| s.split_whitespace().next())
        .unwrap_or_else(|| panic!("missing attr group on @{name}: {hdr}"));
    let prefix = format!("attributes #{gid} =");
    ir.lines()
        .find(|l| l.starts_with(&prefix))
        .unwrap_or_else(|| panic!("missing {prefix} in IR"))
}

fn fn_body<'a>(ir: &'a str, name: &str) -> &'a str {
    ir.split("define ")
        .find(|s| s.contains(&format!("@{name}(")))
        .and_then(|s| s.split("\n}\n").next())
        .unwrap_or_else(|| panic!("missing body for @{name} in IR:\n{ir}"))
}

#[test]
fn mutual_recursion_and_caller_of_recursive_omit_willreturn_and_speculatable() {
    let mut m = Module::new("v02_adv_recursion");

    // Mutually recursive pair with acyclic CFGs: rec_a() -> rec_b() -> rec_a().
    let mut rec_a = Function::new("rec_a", Type::I32, sp());
    rec_a.is_pub = true;
    let a_b0 = rec_a.add_block();
    let a_b1 = rec_a.add_block();
    rec_a.entry_block = a_b0;
    let ra_ret = rec_a.add_local("r", Type::I32, false, sp());
    let aid = m.add_function(rec_a);

    let mut rec_b = Function::new("rec_b", Type::I32, sp());
    rec_b.is_pub = true;
    let b_b0 = rec_b.add_block();
    let b_b1 = rec_b.add_block();
    rec_b.entry_block = b_b0;
    let rb_ret = rec_b.add_local("r", Type::I32, false, sp());
    let bid = m.add_function(rec_b);

    m.functions[aid.index()]
        .block_mut(a_b0)
        .set_term(Terminator::Call {
            callee: Operand::FuncRef(bid),
            args: vec![],
            dst: Some(Place::local(ra_ret)),
            next: a_b1,
            span: sp(),
        });
    m.functions[aid.index()]
        .block_mut(a_b1)
        .set_term(Terminator::Return {
            value: Operand::copy_local(ra_ret),
            span: sp(),
        });
    m.functions[bid.index()]
        .block_mut(b_b0)
        .set_term(Terminator::Call {
            callee: Operand::FuncRef(aid),
            args: vec![],
            dst: Some(Place::local(rb_ret)),
            next: b_b1,
            span: sp(),
        });
    m.functions[bid.index()]
        .block_mut(b_b1)
        .set_term(Terminator::Return {
            value: Operand::copy_local(rb_ret),
            span: sp(),
        });

    // Direct self-recursion + pure wrapper calling it.
    let mut self_rec = Function::new("self_rec", Type::I32, sp());
    self_rec.is_pub = true;
    let sr_r = self_rec.add_local("r", Type::I32, false, sp());
    let sr_b0 = self_rec.add_block();
    let sr_b1 = self_rec.add_block();
    self_rec.entry_block = sr_b0;
    let srid = m.add_function(self_rec);
    m.functions[srid.index()]
        .block_mut(sr_b0)
        .set_term(Terminator::Call {
            callee: Operand::FuncRef(srid),
            args: vec![],
            dst: Some(Place::local(sr_r)),
            next: sr_b1,
            span: sp(),
        });
    m.functions[srid.index()]
        .block_mut(sr_b1)
        .set_term(Terminator::Return {
            value: Operand::copy_local(sr_r),
            span: sp(),
        });

    let mut calls_self_rec = Function::new("calls_self_rec", Type::I32, sp());
    calls_self_rec.is_pub = true;
    let csr_r = calls_self_rec.add_local("r", Type::I32, false, sp());
    let csr_b0 = calls_self_rec.add_block();
    let csr_b1 = calls_self_rec.add_block();
    calls_self_rec.entry_block = csr_b0;
    calls_self_rec.block_mut(csr_b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(srid),
        args: vec![],
        dst: Some(Place::local(csr_r)),
        next: csr_b1,
        span: sp(),
    });
    calls_self_rec
        .block_mut(csr_b1)
        .set_term(Terminator::Return {
            value: Operand::copy_local(csr_r),
            span: sp(),
        });
    m.add_function(calls_self_rec);

    let ir = emit_module(
        &m,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O0,
            tree_shake: false,
            ..CodegenOptions::default()
        },
    )
    .expect("emit IR")
    .llvm_ir;

    for name in ["rec_a", "rec_b", "self_rec", "calls_self_rec"] {
        let grp = fn_attr_group(&ir, name);
        for forbidden in ["willreturn", "mustprogress", "speculatable", "memory(none)"] {
            assert!(
                !grp.contains(forbidden),
                "@{name} must not carry `{forbidden}` (attr group: {grp})"
            );
        }
    }
}

#[test]
fn non_pub_exported_or_vtable_method_must_not_get_narrow_range_attr() {
    let mut m = Module::new("v02_adv_range");

    let mk_identity = |name: &str| {
        let mut f = Function::new(name, Type::I32, sp());
        let p = f.add_param("x", Type::I32, false, sp());
        let bb = f.add_block();
        f.entry_block = bb;
        f.block_mut(bb).set_term(Terminator::Return {
            value: Operand::copy_local(p),
            span: sp(),
        });
        f
    };

    let alias_id = m.add_function(mk_identity("aliased_export"));
    let wasm_id = m.add_function(mk_identity("wasm_export_fn"));
    let vtbl_id = m.add_function(mk_identity("vtable_method"));

    m.add_vtable(VtableDef {
        id: VtableId(0),
        concrete_ty: Type::I32,
        drop_fn: None,
        methods: vec![vtbl_id],
    });

    // Single internal caller passes constant 7 to all three.
    let mut caller = Function::new("driver", Type::I32, sp());
    caller.is_pub = true;
    let r = caller.add_local("r", Type::I32, false, sp());
    let b0 = caller.add_block();
    let b1 = caller.add_block();
    let b2 = caller.add_block();
    let b3 = caller.add_block();
    caller.entry_block = b0;
    caller.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(alias_id),
        args: vec![Operand::Const(ConstValue::I32(7))],
        dst: Some(Place::local(r)),
        next: b1,
        span: sp(),
    });
    caller.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(wasm_id),
        args: vec![Operand::Const(ConstValue::I32(7))],
        dst: Some(Place::local(r)),
        next: b2,
        span: sp(),
    });
    caller.block_mut(b2).set_term(Terminator::Call {
        callee: Operand::FuncRef(vtbl_id),
        args: vec![Operand::Const(ConstValue::I32(7))],
        dst: Some(Place::local(r)),
        next: b3,
        span: sp(),
    });
    caller.block_mut(b3).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(),
    });
    m.add_function(caller);

    let ir = emit_module(
        &m,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O0,
            tree_shake: false,
            wasm_exports: vec!["wasm_export_fn".into()],
            export_aliases: vec![("aliased_export".into(), "pub_aliased".into())],
            ..CodegenOptions::default()
        },
    )
    .expect("emit IR")
    .llvm_ir;

    for name in ["aliased_export", "wasm_export_fn", "vtable_method"] {
        let hdr = fn_header(&ir, name);
        assert!(
            !hdr.contains("range("),
            "@{name} is externally or indirectly callable and must not emit range(...): {hdr}"
        );
    }
}

#[test]
fn callee_returning_borrow_inside_tuple_and_cap_call_prevent_nocapture() {
    let mut m = Module::new("v02_adv_escape");
    let ref_mut_i32 = Type::Ref {
        inner: Box::new(Type::I32),
        mutable: true,
    };

    // Internal callee returning `(p, 1)` where `p` is `&mut i32` inside a tuple
    // (NOT a top-level `is_scoped_borrow()`).
    let mut wrap_tuple = Function::new("wrap_ref_tuple", Type::Tuple(vec![ref_mut_i32.clone(), Type::I32]), sp());
    let wp = wrap_tuple.add_param("p", ref_mut_i32.clone(), false, sp());
    let wt = wrap_tuple.add_local("t", Type::Tuple(vec![ref_mut_i32.clone(), Type::I32]), false, sp());
    let wb = wrap_tuple.add_block();
    wrap_tuple.entry_block = wb;
    wrap_tuple.block_mut(wb).push(Statement::Assign {
        place: Place::local(wt),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![Operand::copy_local(wp), Operand::Const(ConstValue::I32(1))],
        },
        span: sp(),
    });
    wrap_tuple.block_mut(wb).set_term(Terminator::Return {
        value: Operand::copy_local(wt),
        span: sp(),
    });
    let wid = m.add_function(wrap_tuple);

    let mut caller_tuple = Function::new("caller_tuple", Type::I32, sp());
    caller_tuple.is_pub = true;
    let cp = caller_tuple.add_param("p", ref_mut_i32.clone(), false, sp());
    let ct = caller_tuple.add_local("t", Type::Tuple(vec![ref_mut_i32.clone(), Type::I32]), false, sp());
    let cv = caller_tuple.add_local("v", Type::I32, false, sp());
    let cb0 = caller_tuple.add_block();
    let cb1 = caller_tuple.add_block();
    caller_tuple.entry_block = cb0;
    caller_tuple.block_mut(cb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(wid),
        args: vec![Operand::copy_local(cp)],
        dst: Some(Place::local(ct)),
        next: cb1,
        span: sp(),
    });
    caller_tuple.block_mut(cb1).push(Statement::Assign {
        place: Place::local(cv),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: ct,
            projections: vec![Projection::Field(0), Projection::Deref],
        })),
        span: sp(),
    });
    caller_tuple.block_mut(cb1).set_term(Terminator::Return {
        value: Operand::copy_local(cv),
        span: sp(),
    });
    m.add_function(caller_tuple);

    // Internal callee passing `&mut i32` into CapabilityCall (must prevent `nocapture` on caller!).
    let mut cap_helper = Function::new("cap_helper", Type::Unit, sp());
    let chp = cap_helper.add_param("p", ref_mut_i32.clone(), false, sp());
    let chb = cap_helper.add_block();
    cap_helper.entry_block = chb;
    cap_helper.block_mut(chb).push(Statement::CapabilityCall {
        cap: "Host".into(),
        method: "stash".into(),
        args: vec![Operand::copy_local(chp)],
        dst: None,
        span: sp(),
    });
    cap_helper.block_mut(chb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    let chid = m.add_function(cap_helper);

    let mut caller_cap = Function::new("caller_cap", Type::Unit, sp());
    caller_cap.is_pub = true;
    let ccp = caller_cap.add_param("p", ref_mut_i32, false, sp());
    let ccb0 = caller_cap.add_block();
    let ccb1 = caller_cap.add_block();
    caller_cap.entry_block = ccb0;
    caller_cap.block_mut(ccb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(chid),
        args: vec![Operand::copy_local(ccp)],
        dst: None,
        next: ccb1,
        span: sp(),
    });
    caller_cap.block_mut(ccb1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(caller_cap);

    let ir = emit_module(
        &m,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O0,
            tree_shake: false,
            ..CodegenOptions::default()
        },
    )
    .expect("emit IR")
    .llvm_ir;

    let tup_hdr = fn_header(&ir, "caller_tuple");
    assert!(
        !tup_hdr.contains("nocapture") && !tup_hdr.contains("noalias"),
        "param returned inside tuple must not be nocapture/noalias: {tup_hdr}"
    );
    let cap_hdr = fn_header(&ir, "caller_cap");
    assert!(
        !cap_hdr.contains("nocapture"),
        "param passed transitively to CapabilityCall must not be nocapture: {cap_hdr}"
    );
}

#[test]
fn alias_scope_must_not_tag_indirect_field_deref_against_shared_ref() {
    let mut m = Module::new("v02_adv_indirect_alias");
    let ref_i32 = Type::Ref {
        inner: Box::new(Type::I32),
        mutable: false,
    };
    let view_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "ViewBox".into(),
        fields: vec![FieldDef {
            name: "r".into(),
            ty: ref_i32.clone(),
            span: sp(),
            default_value: None,
        }],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    m.view_structs.insert(view_sid);

    let mut f = Function::new("read_view_and_ref", Type::I32, sp());
    f.is_pub = true;
    let out = f.add_param(
        "out",
        Type::Ref {
            inner: Box::new(Type::Struct(view_sid)),
            mutable: true,
        },
        false,
        sp(),
    );
    let b = f.add_param("b", ref_i32, false, sp());
    let va = f.add_local("va", Type::I32, false, sp());
    let vb = f.add_local("vb", Type::I32, false, sp());
    let sum = f.add_local("sum", Type::I32, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    // `va = *((*out).r)` loads through an indirect `&i32` inside `out`, which MAY alias `b: &i32`!
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(va),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: out,
            projections: vec![Projection::Deref, Projection::Field(0), Projection::Deref],
        })),
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(vb),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: b,
            projections: vec![Projection::Deref],
        })),
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(sum),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(va),
            rhs: Operand::copy_local(vb),
        },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(sum),
        span: sp(),
    });
    m.add_function(f);

    let ir = emit_module(
        &m,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O3,
            tree_shake: false,
            profile: BuildProfile::Release,
            ..CodegenOptions::default()
        },
    )
    .expect("emit IR")
    .llvm_ir;

    let body = fn_body(&ir, "read_view_and_ref");
    // Filter to the two dereference loads (exclude `%l*` local alloca reloads).
    let i32_loads: Vec<&str> = body
        .lines()
        .filter(|l| l.contains("= load i32,") && !l.contains(", ptr %l"))
        .collect();
    assert_eq!(i32_loads.len(), 2, "expected two deref i32 loads in:\n{body}");
    // First load is `*((*out).r)` (indirect `&i32` field inside `&mut ViewBox`):
    // it may alias `b: &i32`, so it must NOT carry `!noalias` against `b`.
    // (The second load directly from `*b` legitimately claims `!noalias` against `out`.)
    assert!(
        !i32_loads[0].contains("!noalias"),
        "indirect load through nested `&i32` field of `&mut ViewBox` must not carry !noalias:\n{body}"
    );
}

#[test]
fn defer_canon_nan_emits_zero_fast_math_and_matches_ieee754_edge_bits() {
    let mut m = Module::new("v02_adv_fp");
    let mut f = Function::new("fp_boundary_ops", Type::Unit, sp());
    f.is_pub = true;
    let out = f.add_param(
        "out",
        Type::Ref {
            inner: Box::new(Type::F32),
            mutable: true,
        },
        false,
        sp(),
    );
    let out_s = f.add_param(
        "out_s",
        Type::Ref {
            inner: Box::new(Type::F32),
            mutable: true,
        },
        false,
        sp(),
    );
    let a = f.add_param("a", Type::F32, false, sp());
    let b = f.add_param("b", Type::F32, false, sp());
    let q = f.add_local("q", Type::F32, false, sp());
    let s = f.add_local("s", Type::F32, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(q),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FDiv,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(s),
        rvalue: Rvalue::UnaryOp {
            op: UnOp::FSqrt,
            operand: Operand::copy_local(a),
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place {
            local: out,
            projections: vec![Projection::Deref],
        },
        rvalue: Rvalue::Use(Operand::copy_local(q)),
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place {
            local: out_s,
            projections: vec![Projection::Deref],
        },
        rvalue: Rvalue::Use(Operand::copy_local(s)),
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(f);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        tree_shake: false,
        profile: BuildProfile::Release,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&m, &opts).expect("emit IR").llvm_ir;
    let body = fn_body(&ir, "fp_boundary_ops");
    for flag in [" fast ", " nnan ", " ninf ", " nsz ", " reassoc ", " contract ", " arcp ", " afn "] {
        assert!(!body.contains(flag), "unexpected fast-math flag `{flag}` in:\n{body}");
    }

    let harness = r#"
#include <stdint.h>
#include <string.h>
extern void fp_boundary_ops(float *out, float *out_s, float a, float b);
static uint32_t bits(float x) { uint32_t u; memcpy(&u, &x, 4); return u; }
static float from_bits(uint32_t u) { float x; memcpy(&x, &u, 4); return x; }
int main(void) {
    float o = 0.0f, os = 0.0f;
    // 0.0 / 0.0 and sqrt(-1.0) must store exact canonical positive qNaN 0x7fc00000.
    fp_boundary_ops(&o, &os, 0.0f, 0.0f);
    if (bits(o) != 0x7fc00000U) return 1;
    fp_boundary_ops(&o, &os, -1.0f, 1.0f);
    if (bits(os) != 0x7fc00000U) return 2;
    // Negative zero preserved through sqrt(-0.0) and -0.0 / 1.0.
    fp_boundary_ops(&o, &os, from_bits(0x80000000U), 1.0f);
    if (bits(o) != 0x80000000U || bits(os) != 0x80000000U) return 3;
    // +Inf and subnormal preserved bit-exactly.
    fp_boundary_ops(&o, &os, 1.0f, 0.0f);
    if (bits(o) != 0x7f800000U) return 4;
    fp_boundary_ops(&o, &os, from_bits(0x00000001U), 1.0f);
    if (bits(o) != 0x00000001U) return 5;
    // Negative payload NaN canonicalized to 0x7fc00000.
    fp_boundary_ops(&o, &os, from_bits(0xffc01234U), 1.0f);
    if (bits(o) != 0x7fc00000U || bits(os) != 0x7fc00000U) return 6;
    return 0;
}
"#;
    let out_dir = std::env::temp_dir().join(format!("v02_adv_fp_{}", std::process::id()));
    fs::create_dir_all(&out_dir).expect("mkdir");
    let exe = out_dir.join("v02_adv_fp");
    compile_native(&ir, &exe, &opts, Some(harness)).expect("compile native");
    let st = Command::new(&exe).status().expect("run");
    let _ = fs::remove_dir_all(&out_dir);
    assert!(st.success(), "IEEE-754 edge bit check failed: {st}");
}
