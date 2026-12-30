//! S07 tests for `par for` with proved separate writes across VM, JIT, native, and Wasm32.

#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

#[test]
fn disjoint_write_rejects_all_aliasing_and_non_index_patterns() {
    let bad_cases = [
        (
            "offset_index",
            "pub fn f(mut out: Vec<usize>, n: usize) { par for i in 0usize..n { out[i + 1usize] = i } }",
            "E0421",
        ),
        (
            "const_index",
            "pub fn f(mut out: Vec<usize>, n: usize) { par for i in 0usize..n { out[0usize] = i } }",
            "E0421",
        ),
        (
            "inner_index",
            "pub fn f(mut out: Vec<usize>, n: usize) { par for i in 0usize..n { for j in 0usize..2usize { out[j] = i } } }",
            "E0421",
        ),
        (
            "cross_index_read",
            "pub fn f(mut out: Vec<usize>, n: usize) { par for i in 1usize..n { out[i] = out[i - 1usize] } }",
            "E0421",
        ),
        (
            "mutating_method",
            "pub fn f(mut out: Vec<usize>, n: usize) { par for i in 0usize..n { out[i] = i\nout.push(i) } }",
            "E0421",
        ),
        (
            "shadowed_index",
            "pub fn f(mut out: Vec<usize>, n: usize) { par for i in 0usize..n { let i = 0usize\nout[i] = 1usize } }",
            "E0421",
        ),
        (
            "aliased_view_read",
            "pub fn f(mut out: Vec<usize>, n: usize) { let r = out[..]\npar for i in 0usize..n { out[i] = r[i] } }",
            "E0421",
        ),
        (
            "mixed_scalar_mut",
            "pub fn f(mut out: Vec<usize>, n: usize) { let mut acc = 0usize\npar for i in 0usize..n { acc += i\nout[i] = i } }",
            "E0421",
        ),
        (
            "non_unit_return",
            "pub fn f(mut out: Vec<usize>, n: usize) -> usize { par for i in 0usize..n { out[i] = i\ni } }",
            "E0301",
        ),
        (
            "non_sync_element",
            "pub fn f(mut out: Vec<File>, n: usize, f0: File) { par for i in 0usize..n { out[i] = f0 } }",
            "E0422",
        ),
        (
            "self_iter_and_write_same_vec",
            "pub fn f(mut out: Vec<u64>) { par for i, v in out { out[i] = v + 1u64 } }",
            "E0421",
        ),
        (
            "aliased_iter_slice_and_write",
            "pub fn f(mut out: Vec<u64>) { let r = out[..]\npar for i, v in r { out[i] = v + 1u64 } }",
            "E0421",
        ),
        (
            "self_iter_mut_param_slice",
            "pub fn f(mut out: [u64]) { par for i, v in out { out[i] = v + 1u64 } }",
            "E0421",
        ),
        (
            "self_iter_mut_array",
            "pub fn f() { let mut arr = [1i32; 8]\npar for i, v in arr { arr[i] = v + i.to_i32() } }",
            "E0421",
        ),
        (
            "vec_string_disjoint_write",
            "pub fn f(mut out: Vec<String>, n: usize) { par for i in 0usize..n { out[i] = \"updated\" } }",
            "E0422",
        ),
        (
            "mut_slice_string_disjoint_write",
            "pub fn f(mut out: [String], n: usize) { par for i in 0usize..n { out[i] = \"updated\" } }",
            "E0422",
        ),
        (
            "vec_vec_disjoint_write",
            "pub fn f(mut out: Vec<Vec<u64>>, n: usize) { let empty: Vec<u64> = Vec.new()\npar for i in 0usize..n { out[i] = empty } }",
            "E0422",
        ),
        (
            "vec_opt_string_disjoint_write",
            "pub fn f(mut out: Vec<Option<String>>, n: usize) { par for i in 0usize..n { out[i] = .None } }",
            "E0422",
        ),
    ];
    for (name, src, expected_code) in bad_cases {
        let diags = support::check_diags(src, slime_check::Edition::V05, None, false);
        let codes = support::diag_codes(&diags);
        assert!(
            codes.iter().any(|c| c == expected_code),
            "case `{name}` expected {expected_code}, got codes={codes:?} diags={diags:?}"
        );
    }
}

#[test]
fn disjoint_write_executes_identically_on_all_4_backends() {
    let src = r#"
fn scale_slice(mut s: [u64], k: u64) {
    let n = s.len()
    par for i in 0usize..n {
        s[i] = s[i] * k + 1u64
    }
}

pub fn run_disjoint_vec_and_slice() -> i32 {
    let mut out: Vec<u64> = Vec.with_capacity(128usize)
    for i in 0u64..128u64 {
        out.push(i)
    }
    let scale = 3u64
    par for i in 0usize..128usize {
        out[i] = out[i] * scale + i.to_u64()
    }
    let mut total = 0u64
    let mut expected = 0u64
    for i in 0usize..128usize {
        total += out[i]
        expected += i.to_u64() * 4u64
    }
    if total != expected {
        return 1
    }
    scale_slice(mut out[..], 2u64)
    let mut total2 = 0u64
    for i in 0usize..128usize {
        total2 += out[i]
    }
    if total2 != expected * 2u64 + 128u64 {
        return 2
    }
    42
}

pub fn run_disjoint_array_and_enum_seq() -> i32 {
    let mut arr = [0i32; 64]
    par for i in 0usize..64usize {
        if i % 2usize == 0usize {
            arr[i] = i.to_i32() * 2
        } else {
            arr[i] = i.to_i32() * 3
        }
    }
    let mut asum = 0i32
    let mut aexp = 0i32
    for i in 0usize..64usize {
        asum += arr[i]
        aexp += if i % 2usize == 0usize { i.to_i32() * 2 } else { i.to_i32() * 3 }
    }
    if asum != aexp {
        return 1
    }
    let mut dst: Vec<i32> = Vec.with_capacity(64usize)
    for _ in 0usize..64usize {
        dst.push(0i32)
    }
    par for i, v in arr {
        dst[i] = v + 1
    }
    let mut dsum = 0i32
    for i in 0usize..64usize {
        dsum += dst[i]
    }
    if dsum != aexp + 64 {
        return 2
    }
    42
}

enum Wrap { Val(i32) }

@copy
struct Pair { a: u64, b: u64 }

pub fn run_disjoint_copy_struct_vec() -> i32 {
    let mut ps: Vec<Pair> = Vec.with_capacity(16usize)
    for i in 0usize..16usize {
        ps.push(Pair { a: i.to_u64(), b: 0u64 })
    }
    par for i in 0usize..16usize {
        ps[i] = Pair { a: i.to_u64(), b: i.to_u64() * 3u64 }
    }
    let mut sum = 0u64
    for i in 0usize..16usize {
        sum += ps[i].a + ps[i].b
    }
    // sum_{i=0..15} 4i = 4 * 120 = 480
    if sum != 480u64 {
        return 1
    }
    42
}

pub fn run_disjoint_nested_expr_writes() -> i32 {
    let mut a = [0i32; 16]
    let mut b = [0i32; 16]
    let mut c = [0i32; 8]
    par for i in 0usize..16usize {
        let v = i.to_i32() + 1
        assert({ a[i] = v; true })
        let _s = "{ { b[i] = v; v } }"
    }
    par for i in 0usize..8usize {
        let v = i.to_i32() + 1
        let _w: Wrap = .Val({ c[i] = v; v })
    }
    let mut sa = 0i32
    let mut sb = 0i32
    let mut sc = 0i32
    for i in 0usize..16usize {
        sa += a[i]
        sb += b[i]
    }
    for i in 0usize..8usize {
        sc += c[i]
    }
    if sa != 136 || sb != 136 || sc != 36 {
        return 1
    }
    42
}
"#;
    support::run_4_backends_i32(
        "s07_par_disjoint",
        src,
        &[
            ("run_disjoint_vec_and_slice", 42),
            ("run_disjoint_array_and_enum_seq", 42),
            ("run_disjoint_copy_struct_vec", 42),
            ("run_disjoint_nested_expr_writes", 42),
        ],
        true,
    );
}

#[test]
fn spoofed_view_struct_with_mut_slice_is_rejected_by_verifier() {
    use slime_mir::{
        verify_module, FieldDef, Function, MirIntrinsic, Module, Operand, Place, Rvalue, Span,
        Statement, StructDef, StructId, Terminator, Type,
    };
    let sp = Span::synthetic();
    let mut m = Module::new("spoof");
    let env_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "FakeEnv".into(),
        fields: vec![FieldDef {
            name: "s".into(),
            ty: Type::Slice { mutable: true, elem: Box::new(Type::U64) },
            span: sp,
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span: sp,
    });
    m.view_structs.insert(env_sid);
    let err = verify_module(&m).expect_err("bare mutable-slice view struct must fail");
    assert!(err.iter().any(|d| d.code == "E_BORROW_ESCAPE"), "got {err:?}");

    // Even with ParForReduce + SharedNew/SharedGet present, smuggling `get_fid` as a FuncRef
    // from an ordinary function must still be rejected.
    let sh_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "FakeSh".into(),
        fields: vec![FieldDef { name: "p".into(), ty: Type::U64, span: sp, default_value: None }],
        is_copy: false,
        is_world: false,
        span: sp,
    });
    m.shared_structs.insert(sh_sid, Type::Struct(env_sid));
    let mut f_new = Function::new("snew", Type::Struct(sh_sid), sp);
    f_new.add_param("v", Type::Struct(env_sid), false, sp);
    f_new.intrinsic = Some(MirIntrinsic::SharedNew { inner_ty: Type::Struct(env_sid), shared_struct: sh_sid });
    m.add_function(f_new);
    let mut f_get = Function::new("sget", Type::Struct(env_sid), sp);
    f_get.add_param("s", Type::Struct(sh_sid), false, sp);
    f_get.intrinsic = Some(MirIntrinsic::SharedGet { inner_ty: Type::Struct(env_sid), shared_struct: sh_sid });
    let get_fid = m.add_function(f_get);
    let mut leaf = Function::new("leaf", Type::Unit, sp);
    let lb = leaf.add_block();
    leaf.entry_block = lb;
    leaf.block_mut(lb).set_term(Terminator::Return { value: Operand::Const(slime_mir::ConstValue::Unit), span: sp });
    let leaf_fid = m.add_function(leaf);
    let mut merge = Function::new("merge", Type::Unit, sp);
    let mb = merge.add_block();
    merge.entry_block = mb;
    merge.block_mut(mb).set_term(Terminator::Return { value: Operand::Const(slime_mir::ConstValue::Unit), span: sp });
    let merge_fid = m.add_function(merge);
    let mut par = Function::new("par", Type::U32, sp);
    par.intrinsic = Some(MirIntrinsic::ParForReduce { elem_ty: Type::U32, map_leaf: leaf_fid, merge: merge_fid });
    m.add_function(par);

    let sig_id = m.intern_sig(slime_mir::FuncSig {
        params: vec![Type::Struct(sh_sid)],
        ret: Type::Struct(env_sid),
    });
    let mut smuggle = Function::new("smuggle", Type::Unit, sp);
    let sb = smuggle.add_block();
    smuggle.entry_block = sb;
    let slot = smuggle.add_local("fnptr", Type::Func(sig_id), false, sp);
    smuggle.block_mut(sb).stmts.push(Statement::Assign {
        place: Place::local(slot),
        rvalue: Rvalue::Use(Operand::FuncRef(get_fid)),
        span: sp,
    });
    smuggle.block_mut(sb).set_term(Terminator::Return { value: Operand::Const(slime_mir::ConstValue::Unit), span: sp });
    m.add_function(smuggle);

    let err2 = verify_module(&m).expect_err("indirect FuncRef to SharedGet must fail");
    assert!(err2.iter().any(|d| d.code == "E_BORROW_ESCAPE"), "got {err2:?}");
}
