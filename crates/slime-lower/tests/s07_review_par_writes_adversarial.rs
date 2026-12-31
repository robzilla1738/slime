//! Independent blind adversarial tests for S07 `par for` disjoint writes
//! across `slime-check`, `slime-lower`, `slime-mir`, VM, Cranelift JIT, LLVM,
//! and Wasm32.

#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

/// Attack 1: Mutating the loop index `i` via a `mut` helper call or mutating
/// method must be rejected — otherwise every worker writes `out[0]` (data race!).
#[test]
fn disjoint_write_rejects_mutating_loop_index_via_call_or_method() {
    let bad_cases = [
        (
            "mut_arg_clobbers_index",
            r#"
fn zero(mut x: usize) { x = 0usize }
pub fn f(mut out: Vec<u64>, n: usize) {
    par for i in 0usize..n {
        zero(mut i)
        out[i] = 1u64
    }
}
"#,
        ),
        (
            "mut_arg_in_enumerated_seq",
            r#"
fn zero(mut x: usize) { x = 0usize }
pub fn f(src: [u64; 8], mut out: Vec<u64>) {
    par for i, v in src {
        zero(mut i)
        out[i] = v
    }
}
"#,
        ),
        (
            "direct_reassign_index",
            r#"
pub fn f(mut out: Vec<u64>, n: usize) {
    par for i in 0usize..n {
        i = 0usize
        out[i] = 1u64
    }
}
"#,
        ),
        (
            "self_iter_and_write_same_vec",
            r#"
pub fn f(mut out: Vec<u64>) {
    par for i, v in out {
        out[i] = v + 1u64
    }
}
"#,
        ),
        (
            "transitive_alias_slice",
            r#"
pub fn f(mut out: Vec<u64>, n: usize) {
    let v1 = out[..]
    let v2 = v1
    par for i in 0usize..n {
        out[i] = v2[n - 1usize - i]
    }
}
"#,
        ),
        (
            "aliased_iter_slice_and_write",
            r#"
pub fn f(mut out: Vec<u64>) {
    let r = out[..]
    par for i, v in r {
        out[i] = v + 1u64
    }
}
"#,
        ),
        (
            "compound_assign_index_bypass",
            r#"
pub fn f(mut out: Vec<u64>, n: usize) {
    par for i in 0usize..n {
        out[0usize] += i.to_u64()
    }
}
"#,
        ),
    ];
    let mut failed = Vec::new();
    for (name, src) in bad_cases {
        let diags = support::check_diags(src, slime_check::Edition::V05, None, false);
        let errs: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == slime_diagnostics::Severity::Error)
            .collect();
        if errs.is_empty() {
            failed.push(format!("{name}: ACCEPTED with diags={diags:?}"));
        }
    }
    assert!(
        failed.is_empty(),
        "SOUNDNESS BUGS (accepted with zero errors):\n{}",
        failed.join("\n")
    );
}

/// Attack 2: Writing `out[i]` inside `assert(...)` / `format(...)` / `MapLit`
/// must either be rejected by `slime-check` OR lowered properly in `slime-lower`
/// (never silently copy an array or ICE in `collect_disjoint_write_targets_expr`!).
#[test]
fn disjoint_write_inside_assert_or_format_matches_check_and_lower() {
    let src = r#"
pub fn write_in_assert() -> i32 {
    let mut arr = [0i32; 16]
    par for i in 0usize..16usize {
        assert({
            arr[i] = i.to_i32() + 1
            true
        })
    }
    let mut sum = 0i32
    for i in 0usize..16usize {
        sum += arr[i]
    }
    sum
}
"#;
    let diags = support::check_diags(src, slime_check::Edition::V05, None, false);
    let errs: Vec<_> = diags
        .iter()
        .filter(|d| d.severity == slime_diagnostics::Severity::Error)
        .collect();
    if errs.is_empty() {
        // Accepted by checker => MUST actually write back to `arr` (1+..+16 = 136) on all 4 backends!
        support::run_4_backends_i32("s07_rev_assert", src, &[("write_in_assert", 136)], true);
    }
}

/// Attack 3: Narrow integer arrays (`u8`, `i8`, `u16`, `i16`), empty buffer,
/// inclusive range, two disjoint output buffers, and `Vec<String>` across backends.
#[test]
fn disjoint_write_narrow_arrays_two_buffers_and_empty() {
    let src = r#"
pub fn run_narrow_arrays() -> i32 {
    let mut b8 = [0u8; 32]
    par for i in 0usize..32usize {
        b8[i] = (i * 3usize + 1usize).to_u8()
    }
    let mut s8 = 0i32
    for i in 0usize..32usize {
        s8 += b8[i].to_i32()
    }
    let mut b16 = [0u16; 32]
    par for i in 0usize..=31usize {
        b16[i] = (i * 7usize + 2usize).to_u16()
    }
    let mut s16 = 0i32
    for i in 0usize..32usize {
        s16 += b16[i].to_i32()
    }
    // Two separate output buffers in the same `par for`.
    let mut x: Vec<u64> = Vec.with_capacity(32usize)
    let mut y: Vec<u64> = Vec.with_capacity(32usize)
    for _ in 0usize..32usize {
        x.push(0u64)
        y.push(0u64)
    }
    par for i in 0usize..32usize {
        x[i] = i.to_u64() + 1u64
        y[i] = (i.to_u64() + 1u64) * 2u64
    }
    let mut sxy = 0i32
    for i in 0usize..32usize {
        sxy += (x[i] + y[i]).to_i32()
    }
    // Empty loop.
    let mut empty: Vec<u64> = Vec.new()
    par for i in 0usize..empty.len() {
        empty[i] = i.to_u64()
    }
    // Expected: s8 = sum_{0..32}(3i+1) = 1520; s16 = sum_{0..32}(7i+2) = 3536; sxy = 3*528 = 1584
    if s8 != 1520 { return 1 }
    if s16 != 3536 { return 2 }
    if sxy != 1584 { return 3 }
    42
}
"#;
    support::run_4_backends_i32(
        "s07_rev_narrow",
        src,
        &[("run_narrow_arrays", 42)],
        true,
    );
}

/// Attack 4: Verifier anti-spoofing — storing a `view_struct` containing a
/// mutable slice inside `module.globals` (or passing it via `WriteGlobal`) must
/// be rejected with `E_BORROW_ESCAPE`.
#[test]
fn spoofed_disjoint_env_via_global_is_rejected() {
    use slime_mir::{
        verify_module, FieldDef, Function, GlobalDef, MirIntrinsic, Module, Operand, Place,
        Rvalue, Span, Statement, StructDef, StructId, Terminator, Type,
    };
    let sp = Span::synthetic();
    let mut m = Module::new("spoof_global");
    let env_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "FakeEnv".into(),
        fields: vec![FieldDef {
            name: "s".into(),
            ty: Type::Slice {
                mutable: true,
                elem: Box::new(Type::U64),
            },
            span: sp,
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span: sp,
    });
    m.view_structs.insert(env_sid);
    let sh_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "FakeSh".into(),
        fields: vec![FieldDef {
            name: "p".into(),
            ty: Type::U64,
            span: sp,
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span: sp,
    });
    m.shared_structs.insert(sh_sid, Type::Struct(env_sid));
    let mut f_new = Function::new("snew", Type::Struct(sh_sid), sp);
    f_new.add_param("v", Type::Struct(env_sid), false, sp);
    f_new.intrinsic = Some(MirIntrinsic::SharedNew {
        inner_ty: Type::Struct(env_sid),
        shared_struct: sh_sid,
    });
    m.add_function(f_new);
    let mut f_get = Function::new("sget", Type::Struct(env_sid), sp);
    f_get.add_param("s", Type::Struct(sh_sid), false, sp);
    f_get.intrinsic = Some(MirIntrinsic::SharedGet {
        inner_ty: Type::Struct(env_sid),
        shared_struct: sh_sid,
    });
    let _get_fid = m.add_function(f_get);
    let mut leaf = Function::new("leaf", Type::Unit, sp);
    let lb = leaf.add_block();
    leaf.entry_block = lb;
    leaf.block_mut(lb).set_term(Terminator::Return {
        value: Operand::Const(slime_mir::ConstValue::Unit),
        span: sp,
    });
    let leaf_fid = m.add_function(leaf);
    let mut merge = Function::new("merge", Type::Unit, sp);
    let mb = merge.add_block();
    merge.entry_block = mb;
    merge.block_mut(mb).set_term(Terminator::Return {
        value: Operand::Const(slime_mir::ConstValue::Unit),
        span: sp,
    });
    let merge_fid = m.add_function(merge);
    let mut par = Function::new("par", Type::U32, sp);
    par.intrinsic = Some(MirIntrinsic::ParForReduce {
        elem_ty: Type::U32,
        map_leaf: leaf_fid,
        merge: merge_fid,
        disjoint_writes: None,
    });
    m.add_function(par);

    // Put `FakeEnv` into a module global!
    let gid = m.add_global(GlobalDef {
        id: slime_mir::GlobalId(0),
        name: "leaked_env".into(),
        ty: Type::Struct(env_sid),
        is_param: false,
        is_mut: true,
        init: slime_mir::ConstValue::Unit,
        span: sp,
    });
    let mut writer = Function::new("writer", Type::Unit, sp);
    let wb = writer.add_block();
    writer.entry_block = wb;
    let loc = writer.add_local("e", Type::Struct(env_sid), false, sp);
    writer.block_mut(wb).stmts.push(Statement::WriteGlobal {
        global: gid,
        value: Operand::Copy(Place::local(loc)),
        span: sp,
    });
    writer.block_mut(wb).set_term(Terminator::Return {
        value: Operand::Const(slime_mir::ConstValue::Unit),
        span: sp,
    });
    let _ = Rvalue::Use(Operand::Const(slime_mir::ConstValue::Unit));
    m.add_function(writer);

    // Test Vec<String> disjoint write (heap elements dropped on overwrite) on all 4 backends
    // and check `spoofed_disjoint_env_via_global_is_rejected` error code explicitly.
    let err = verify_module(&m).expect_err(
        "SOUNDNESS BUG: mutable-slice view_struct stored in module.globals bypassed is_par_disjoint_env!",
    );
    assert!(
        err.iter().any(|d| d.code == "E_BORROW_ESCAPE"),
        "expected E_BORROW_ESCAPE (got unrelated error — check if is_par_disjoint_env bypassed!), got {err:?}"
    );
}

#[test]
fn disjoint_write_vec_string_and_assert_format_map_enum() {
    let cases = [
        (
            "format_string",
            r#"
pub fn run() -> i32 {
    let mut arr = [0i32; 16]
    par for i in 0usize..16usize {
        let _s = "{ { arr[i] = i.to_i32() + 1; 0 } }"
    }
    let mut sum = 0i32
    for i in 0usize..16usize { sum += arr[i] }
    sum
}
"#,
        ),
        (
            "vec_string",
            r#"
pub fn run() -> i32 {
    let mut out: Vec<String> = Vec.with_capacity(16usize)
    for _ in 0usize..16usize { out.push("init") }
    par for i in 0usize..16usize {
        out[i] = "updated"
    }
    let mut total = 0i32
    for i in 0usize..16usize { total += out[i].len().to_i32() }
    total
}
"#,
        ),
    ];
    for (name, src) in cases {
        let diags = support::check_diags(src, slime_check::Edition::V05, None, false);
        let errs: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == slime_diagnostics::Severity::Error)
            .collect();
        if errs.is_empty() {
            let expected = if name == "vec_string" { 112 } else { 136 };
            support::run_4_backends_i32(&format!("s07_rev_{name}"), src, &[("run", expected)], true);
        } else {
            eprintln!("case `{name}` rejected cleanly: {errs:?}");
        }
    }
}

/// Attack 5: What about `bump(mut i)` in `par for` when `out` is a `Vec<u64>`,
/// and what about `par for i in 0usize..n { out[i] = ... }` where `n` uses `out`
/// or `EnumShorthand` / `MapLit` holds `out[i] = ...`?
#[test]
fn disjoint_write_extra_aliasing_and_expr_holes() {
    let extra = [
        (
            "map_lit_silent_drop",
            r#"
pub fn run() -> i32 {
    let mut arr = [0i32; 8]
    par for i in 0usize..8usize {
        let _m = { 1: { arr[i] = i.to_i32() + 1; 2 } }
    }
    let mut sum = 0i32
    for i in 0usize..8usize { sum += arr[i] }
    sum
}
"#,
        ),
        (
            "enum_shorthand_silent_drop",
            r#"
enum Boxed { Val(i32) }
pub fn run() -> i32 {
    let mut arr = [0i32; 8]
    par for i in 0usize..8usize {
        let _b: Boxed = .Val({ arr[i] = i.to_i32() + 1; 1 })
    }
    let mut sum = 0i32
    for i in 0usize..8usize { sum += arr[i] }
    sum
}
"#,
        ),
    ];
    for (name, src) in extra {
        let diags = support::check_diags(src, slime_check::Edition::V05, None, false);
        let errs: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == slime_diagnostics::Severity::Error)
            .collect();
        if errs.is_empty() {
            support::run_4_backends_i32(&format!("s07_rev_{name}"), src, &[("run", 36)], true);
        } else {
            eprintln!("case `{name}` rejected: {errs:?}");
        }
    }
}

/// Attack 6: Check `mut_arg_clobbers_index` at runtime if syntax allows `mut i`!
#[test]
fn disjoint_write_mut_arg_alias_two_slices() {
    let bad = [
        (
            "aliased_two_mut_params_call",
            r#"
fn write_both(mut a: [u64], mut b: [u64], n: usize) {
    par for i in 0usize..n {
        a[i] = b[i] + 1u64
        b[i] = a[i] + 1u64
    }
}
pub fn caller() {
    let mut buf = [0u64; 16]
    write_both(mut buf[..], mut buf[..], 16usize)
}
"#,
        ),
        (
            "self_iter_mut_param_slice",
            r#"
pub fn f(mut out: [u64]) {
    par for i, v in out {
        out[i] = v + 1u64
    }
}
"#,
        ),
        (
            "self_iter_mut_array",
            r#"
pub fn f() -> i32 {
    let mut arr = [1i32; 16]
    par for i, v in arr {
        arr[i] = v + i.to_i32()
    }
    arr[15]
}
"#,
        ),
        (
            "shadowed_outer_via_let_alias",
            r#"
pub fn f(mut out: Vec<u64>, n: usize) {
    let mut i = 999usize
    par for i in 0usize..n {
        out[i] = i.to_u64()
    }
}
"#,
        ),
    ];
    let mut accepted = Vec::new();
    for (name, src) in bad {
        let diags = support::check_diags(src, slime_check::Edition::V05, None, false);
        let errs: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == slime_diagnostics::Severity::Error)
            .collect();
        if errs.is_empty() {
            accepted.push(name);
        }
    }
    eprintln!("extra alias check accepted: {accepted:?}");
    // Wait: `shadowed_outer_via_let_alias` is benign; fail only on real alias bugs.
    for name in ["aliased_two_mut_params_call", "self_iter_mut_param_slice", "self_iter_mut_array"] {
        assert!(!accepted.contains(&name), "SOUNDNESS BUG: `{name}` accepted with zero errors!");
    }
}
