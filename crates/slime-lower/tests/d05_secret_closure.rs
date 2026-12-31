//! D05 closure regressions:
//! - `Secret<T>` (direct and wrapped in structs like `Key32`) stays rejected at C/Wasm ABI
//!   boundaries with `E0611` so secret bytes cannot leak into foreign/JS linear memory.
//! - Owned locals holding or transitively containing `Secret<T>` are recorded in
//!   `Function::secret_locals`, emit `StorageDead` on scope exit, wildcard drop, early return,
//!   and function exit, and lower to non-elidable volatile `@llvm.memset(..., i1 true)` on
//!   native and Wasm32 while keeping `@no_alloc` and preserving moved/returned values.
#![allow(missing_docs)]

use std::fs;
use std::process::Command;

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{
    compile_source_for_target_with_edition, lower_exports_to_interop, lower_to_interop,
    lower_to_mir,
};
use slime_mir::{Statement, Terminator};
use slime_syntax::Edition;
use slime_vm::{Value, Vm};

#[test]
fn secret_refused_at_public_abi_boundary_with_e0611() {
    let cases = [
        (
            "direct_param",
            false,
            "pub fn bad(k: Secret<[u8; 32]>) -> u8 { k.expose_secret()[0usize] }",
        ),
        (
            "wrapped_struct_param",
            false,
            "pub struct Key32 { raw: Secret<[u8; 32]> }\npub fn bad(k: Key32) -> u8 { k.raw.expose_secret()[0usize] }",
        ),
        (
            "explicit_export_param",
            true,
            "@export\npub fn bad(k: Secret<[u8; 32]>) -> u8 { k.expose_secret()[0usize] }",
        ),
    ];
    for (label, explicit, src) in cases {
        let (hir, check) =
            compile_source_for_target_with_edition(src, PointerWidth::W64, Edition::V05)
                .expect("source must type-check");
        let err = if explicit {
            lower_exports_to_interop("d05_abi", &hir, &check)
        } else {
            lower_to_interop("d05_abi", &hir, &check)
        }
        .expect_err(&format!("{label}: Secret must be refused at ABI boundary"));
        assert!(
            err.iter().any(|d| {
                d.code.map(|c| c.as_str()) == Some("E0611")
                    && d.message.contains("cannot cross the public ABI boundary")
            }),
            "{label}: expected E0611 secret-boundary diagnostic, got {err:#?}"
        );
    }
}

#[test]
fn secret_locals_emit_volatile_zero_and_preserve_values_and_no_alloc() {
    let src = r#"
pub struct Key32 {
    raw: Secret<[u8; 32]>,
}

@no_alloc
fn id_key(k: Secret<[u8; 32]>) -> Secret<[u8; 32]> {
    k
}

@no_alloc
fn early_exit(flag: bool, b: u8) -> u8 {
    let mut arr: [u8; 32] = [b; 32]
    let k = Key32 { raw: Secret.new(arr) }
    let _ = Secret.new(arr)
    if flag {
        return k.raw.expose_secret()[0usize]
    }
    arr[0usize] = b ^ 1u8
    arr[0usize]
}

@no_alloc
fn borrow_key(k: Key32) -> u8 {
    k.raw.expose_secret()[0usize]
}

@no_alloc
pub fn roundtrip_key(b: u8) -> u8 {
    let arr: [u8; 32] = [b; 32]
    let kept = id_key(Secret.new(arr))
    let w = Key32 { raw: kept }
    let from_borrow = borrow_key(w)
    from_borrow
}

@no_alloc
pub fn early_true(b: u8) -> u8 {
    early_exit(true, b)
}

@no_alloc
pub fn early_false(b: u8) -> u8 {
    early_exit(false, b)
}
"#;
    let (hir, check) =
        compile_source_for_target_with_edition(src, PointerWidth::W64, Edition::V05)
            .expect("source must type-check");
    let mir = lower_to_mir("d05_zero", &hir, &check).expect("MIR lowering must succeed");

    for name in ["id_key", "early_exit", "roundtrip_key"] {
        let f = mir.func_by_name(name).expect("function present");
        assert!(
            !f.secret_locals.is_empty(),
            "{name}: expected non-empty secret_locals"
        );
        let dead_secrets = f
            .blocks
            .iter()
            .flat_map(|b| &b.stmts)
            .filter(|s| matches!(s, Statement::StorageDead { local, .. } if f.secret_locals.contains(local)))
            .count();
        assert!(
            dead_secrets >= f.secret_locals.len(),
            "{name}: expected StorageDead for every secret local ({:?}), got {dead_secrets}",
            f.secret_locals
        );
    }

    // Parameter in `id_key` must be scrubbed after moving out to a return temp.
    let id_fn = mir.func_by_name("id_key").expect("id_key");
    let ret_blk = id_fn
        .blocks
        .iter()
        .find(|b| matches!(b.terminator, Terminator::Return { .. }))
        .expect("return block");
    assert!(
        ret_blk
            .stmts
            .iter()
            .any(|s| matches!(s, Statement::StorageDead { local, .. } if local.0 == 0)),
        "id_key must emit StorageDead for secret param %l0 before return"
    );

    // Borrowed ref param in `borrow_key` must not be marked for zeroing.
    let borrow_fn = mir.func_by_name("borrow_key").expect("borrow_key");
    assert!(
        !borrow_fn
            .secret_locals
            .iter()
            .any(|l| matches!(borrow_fn.locals[l.index()].ty, slime_mir::Type::Ref { .. })),
        "borrow_key must not zero a borrowed Type::Ref parameter: {:?}",
        borrow_fn.secret_locals
    );

    // Verify LLVM IR for both Native (-O3) and Wasm32 (-O3) emits volatile memset and no allocator.
    for target in [Target::Native, Target::Wasm32] {
        let opts = CodegenOptions {
            target,
            opt_level: OptLevel::O3,
            ..CodegenOptions::default()
        };
        let emitted = emit_module(&mir, &opts).expect("LLVM IR emission");
        assert!(
            !emitted.uses_allocator,
            "{target:?}: @no_alloc secret zeroing must not pull in allocator"
        );
        let volatile_memsets = emitted
            .llvm_ir
            .matches("call void @llvm.memset.p0.p0.i64(")
            .count();
        let volatile_true = emitted.llvm_ir.matches(", i8 0, i64 ").count();
        assert!(
            emitted.llvm_ir.contains(", i1 true)"),
            "{target:?}: expected volatile llvm.memset (i1 true) in IR"
        );
        assert!(
            volatile_memsets > 0 && volatile_true > 0,
            "{target:?}: expected memset calls for secret zeroing"
        );
    }

    // Execution parity across VM, Cranelift JIT, and Native -O3.
    let mut vm = Vm::new(&mir);
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit init");
    for (name, arg, want) in [
        ("roundtrip_key", 0x5au8, 0x5au8),
        ("early_true", 0x3cu8, 0x3cu8),
        ("early_false", 0x3cu8, 0x3du8),
    ] {
        let vm_out = vm
            .call_by_name(name, vec![Value::U32(u32::from(arg))])
            .expect("vm call");
        assert_eq!(vm_out, Value::U32(u32::from(want)), "vm {name}");
        let jit_out = jit
            .call_by_name(name, vec![Value::U32(u32::from(arg))])
            .expect("jit call");
        assert_eq!(jit_out, Value::U32(u32::from(want)), "jit {name}");
    }

    let n_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let n_ir = emit_module(&mir, &n_opts).expect("native IR");
    let c_harness = r#"
#include <stdint.h>
extern uint8_t roundtrip_key(uint8_t);
extern uint8_t early_true(uint8_t);
extern uint8_t early_false(uint8_t);
int main(void) {
    if (roundtrip_key(0x5a) != 0x5a) return 1;
    if (early_true(0x3c) != 0x3c) return 2;
    if (early_false(0x3c) != 0x3d) return 3;
    return 0;
}
"#;
    let out_bin = std::env::temp_dir().join(format!("slime_d05_zero_{}", std::process::id()));
    let bin = compile_native(&n_ir.llvm_ir, &out_bin, &n_opts, Some(c_harness))
        .expect("native compile");
    let status = Command::new(&bin.path).status().expect("run native binary");
    let _ = fs::remove_file(&bin.path);
    assert!(status.success(), "native d05 zeroing binary failed: {status:?}");

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let w_ir = emit_module(&mir, &w_opts).expect("wasm IR");
    let w_dir = std::env::temp_dir().join(format!("slime_d05_wasm_{}", std::process::id()));
    let _ = fs::remove_dir_all(&w_dir);
    fs::create_dir_all(&w_dir).expect("mkdir wasm");
    let wasm = compile_wasm(&w_ir.llvm_ir, &w_dir.join("d05.wasm"), &w_opts)
        .expect("wasm compile with volatile memset");
    assert!(wasm.path.exists());
    let _ = fs::remove_dir_all(&w_dir);
}

#[test]
fn secret_try_pattern_let_else_guard_and_generic_mono_zero_on_exit() {
    let src = r#"
pub struct KeyWrap {
    raw: Secret<[u8; 32]>,
    tag: u8,
}

@no_alloc
fn maybe_fail(flag: bool) -> Result<u8, u8> {
    if flag { Err(7u8) } else { Ok(1u8) }
}

@no_alloc
pub fn try_early_return(k: Secret<[u8; 32]>, flag: bool) -> Result<u8, u8> {
    let local_k = Secret.new([9u8; 32])
    let _ = maybe_fail(flag)?
    let out = k.expose_secret()[0usize] ^ local_k.expose_secret()[0usize]
    Ok(out)
}

@no_alloc
pub fn destructure_tuple(b: u8) -> u8 {
    let pair = (Secret.new([b; 32]), 1u8)
    let (k, _) = pair
    k.expose_secret()[0usize]
}

@no_alloc
pub fn destructure_struct(b: u8) -> u8 {
    let w = KeyWrap { raw: Secret.new([b; 32]), tag: 2u8 }
    let KeyWrap { raw, tag } = w
    raw.expose_secret()[0usize] ^ tag
}

@no_alloc
pub fn match_option_secret(b: u8) -> u8 {
    let opt: Option<Secret<[u8; 32]>> = Some(Secret.new([b; 32]))
    match opt {
        Some(k) => k.expose_secret()[0usize],
        None => 0u8,
    }
}

@no_alloc
pub fn match_guard_secret(b: u8) -> u8 {
    let w = KeyWrap { raw: Secret.new([b; 32]), tag: 1u8 }
    match w {
        KeyWrap { raw, tag } if tag == 99u8 => raw.expose_secret()[0usize],
        KeyWrap { raw, tag } => raw.expose_secret()[0usize] ^ tag,
    }
}

@no_alloc
pub fn let_else_secret(b: u8, present: bool) -> u8 {
    let opt: Option<Secret<[u8; 32]>> = if present { Some(Secret.new([b; 32])) } else { None }
    let Some(k) = opt else { return 0u8 }
    k.expose_secret()[0usize]
}

@no_alloc
fn id_generic<T>(x: T) -> T { x }

@no_alloc
fn consume_generic<T>(x: T) -> u8 {
    let _ = x
    3u8
}

@no_alloc
pub fn call_generics(b: u8) -> u8 {
    let a = id_generic(Secret.new([b; 32]))
    let _ = consume_generic(Secret.new([b; 32]))
    a.expose_secret()[0usize]
}
"#;
    let (hir, check) =
        compile_source_for_target_with_edition(src, PointerWidth::W64, Edition::V05)
            .expect("source must type-check");
    let mir = lower_to_mir("d05_r2", &hir, &check).expect("MIR lowering must succeed");

    // 1. Both normal and `?` Err return blocks must zero owned param `k` and local `local_k`.
    let try_fn = mir.func_by_name("try_early_return").expect("try_early_return");
    assert!(try_fn.secret_locals.contains(&slime_mir::LocalId(0)));
    assert!(try_fn.secret_locals.len() >= 2, "expected param0 and local_k in {:?}", try_fn.secret_locals);
    let ret_blocks: Vec<_> = try_fn
        .blocks
        .iter()
        .filter(|b| matches!(b.terminator, Terminator::Return { .. }))
        .collect();
    assert!(ret_blocks.len() >= 2, "expected Ok and `?` Err return blocks, got {}", ret_blocks.len());
    for rb in ret_blocks {
        assert!(
            try_fn
                .secret_locals
                .iter()
                .all(|sl| rb.stmts.iter().any(|s| matches!(s, Statement::StorageDead { local, .. } if local == sl))),
            "try_early_return return block bb{} must zero every secret local ({:?}): {:?}",
            rb.id.0,
            try_fn.secret_locals,
            rb.stmts
        );
    }

    // 2. Pattern-bound locals (`k`, `raw`) must be tracked and receive StorageDead.
    for (fn_name, local_name) in [
        ("destructure_tuple", "k"),
        ("destructure_struct", "raw"),
        ("match_option_secret", "k"),
        ("let_else_secret", "k"),
    ] {
        let f = mir.func_by_name(fn_name).expect(fn_name);
        let lid = f
            .locals
            .iter()
            .find(|l| l.name == local_name)
            .unwrap_or_else(|| panic!("{fn_name}: missing local `{local_name}`"))
            .id;
        assert!(
            f.secret_locals.contains(&lid),
            "{fn_name}::{local_name} ({lid:?}) missing from secret_locals={:?}",
            f.secret_locals
        );
        let dead = f
            .blocks
            .iter()
            .flat_map(|b| &b.stmts)
            .any(|s| matches!(s, Statement::StorageDead { local, .. } if *local == lid));
        assert!(dead, "{fn_name}::{local_name} missing StorageDead");
    }

    // Failing match guard must emit StorageDead on the guard-fail path too.
    let guard_fn = mir.func_by_name("match_guard_secret").expect("match_guard_secret");
    let guard_dead = guard_fn
        .blocks
        .iter()
        .flat_map(|b| &b.stmts)
        .filter(|s| matches!(s, Statement::StorageDead { local, .. } if guard_fn.secret_locals.contains(local)))
        .count();
    assert!(guard_dead >= 2, "match_guard_secret expected StorageDead across guard-fail & arm exit, got {guard_dead}");

    // 3. Generic specializations must mark param0 in secret_locals and zero it before return.
    let mut saw_mono = 0usize;
    for f in &mir.functions {
        if f.name.contains("id_generic") || f.name.contains("consume_generic") {
            saw_mono += 1;
            assert!(
                f.secret_locals.contains(&slime_mir::LocalId(0)),
                "{}: param0 missing from secret_locals={:?}",
                f.name,
                f.secret_locals
            );
            let dead = f
                .blocks
                .iter()
                .flat_map(|b| &b.stmts)
                .any(|s| matches!(s, Statement::StorageDead { local, .. } if local.0 == 0));
            assert!(dead, "{}: param0 missing StorageDead", f.name);
        }
    }
    assert!(saw_mono >= 2, "expected specialized generic functions, saw {saw_mono}");

    // Verify LLVM IR + execution parity across VM and Cranelift JIT.
    let emitted = emit_module(
        &mir,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O3,
            ..CodegenOptions::default()
        },
    )
    .expect("emit LLVM IR");
    assert!(!emitted.uses_allocator, "@no_alloc must hold");
    assert!(emitted.llvm_ir.contains(", i1 true)"));

    let cases = [
        ("destructure_tuple", vec![Value::U32(0x42)], Value::U32(0x42)),
        ("destructure_struct", vec![Value::U32(0x42)], Value::U32(0x40)),
        ("match_option_secret", vec![Value::U32(0x42)], Value::U32(0x42)),
        ("match_guard_secret", vec![Value::U32(0x42)], Value::U32(0x43)),
        ("let_else_secret", vec![Value::U32(0x42), Value::Bool(true)], Value::U32(0x42)),
        ("let_else_secret", vec![Value::U32(0x42), Value::Bool(false)], Value::U32(0)),
        ("call_generics", vec![Value::U32(0x42)], Value::U32(0x42)),
    ];
    {
        let mut vm = Vm::new(&mir);
        for (name, args, want) in &cases {
            assert_eq!(vm.call_by_name(name, args.clone()).expect("vm"), *want, "vm {name}");
        }
    }
    let mut jit = LiveSession::new(mir, JitOptions::default()).expect("jit init");
    for (name, args, want) in cases {
        assert_eq!(jit.call_by_name(name, args).expect("jit"), want, "jit {name}");
    }
}

#[test]
fn secret_r3_generators_enum_shorthand_reassign_and_temp_args_zero_at_o3() {
    let src = r#"
pub struct KeyWrap {
    raw: Secret<[u8; 32]>,
    tag: u8,
}

@no_alloc
fn secret_gen(take k: Secret<[u8; 32]>) -> Iter<u8> {
    let lk = Secret.new([k.expose_secret()[0usize]; 32])
    yield Secret.declassify_ct_bit(k.expose_secret()[0usize])
    yield Secret.declassify_ct_bit(lk.expose_secret()[1usize])
}

@no_alloc
pub fn run_gen_full(b: u8) -> u8 {
    let mut acc: u8 = 0u8
    for v in secret_gen(Secret.new([b; 32])) {
        acc = acc ^ v
    }
    acc
}

@no_alloc
pub fn run_gen_break(b: u8) -> u8 {
    let mut acc: u8 = 0u8
    let mut step: u32 = 0u32
    for v in secret_gen(Secret.new([b; 32])) {
        acc = acc ^ v
        if step == 0u32 {
            break
        }
        step = step + 1u32
    }
    acc
}

@no_alloc
pub fn match_shorthand_some(b: u8) -> u8 {
    let opt: Option<Secret<[u8; 32]>> = Some(Secret.new([b; 32]))
    match opt {
        .Some(k) => k.expose_secret()[0usize],
        .None => 0u8,
    }
}

@no_alloc
pub fn match_shorthand_ok(b: u8) -> u8 {
    let res: Result<Secret<[u8; 32]>, u8> = Ok(Secret.new([b; 32]))
    match res {
        .Ok(k) => k.expose_secret()[0usize],
        .Err(e) => e,
    }
}

@no_alloc
pub fn match_shorthand_err(b: u8) -> u8 {
    let res: Result<u8, Secret<[u8; 32]>> = Err(Secret.new([b; 32]))
    match res {
        .Ok(v) => v,
        .Err(k) => k.expose_secret()[0usize],
    }
}

@no_alloc
pub fn reassign_secret_local(a: u8, b: u8) -> u8 {
    let mut k = Secret.new([a; 32])
    k = Secret.new([b; 32])
    k.expose_secret()[0usize]
}

@no_alloc
pub fn reassign_secret_self_read(a: u8) -> u8 {
    let mut k = Secret.new([a; 32])
    k = k
    k = Secret.new(k.expose_secret())
    k.expose_secret()[0usize]
}

@no_alloc
pub fn reassign_secret_field(a: u8, b: u8) -> u8 {
    let mut w = KeyWrap { raw: Secret.new([a; 32]), tag: 1u8 }
    w.raw = Secret.new([b; 32])
    w.raw.expose_secret()[0usize] ^ w.tag
}

@no_alloc
fn consume_secret(take k: Secret<[u8; 32]>) -> u8 {
    k.expose_secret()[0usize]
}

@no_alloc
fn make_secret(b: u8) -> Secret<[u8; 32]> {
    Secret.new([b; 32])
}

@no_alloc
pub fn call_temp_arg_new(b: u8) -> u8 {
    consume_secret(Secret.new([b; 32]))
}

@no_alloc
fn gen_dead_secret(b: u8) -> Iter<u8> {
    let dead_tmp = Secret.new([b; 32])
    let bit = Secret.declassify_ct_bit(dead_tmp.expose_secret()[0usize])
    yield bit
    yield 2u8
}

@no_alloc
pub fn run_gen_dead_break(b: u8) -> u8 {
    let mut acc: u8 = 0u8
    let mut step: u32 = 0u32
    for v in gen_dead_secret(b) {
        acc = acc ^ v
        if step == 0u32 {
            break
        }
        step = step + 1u32
    }
    acc
}

@no_alloc
pub fn call_temp_arg_ret(b: u8) -> u8 {
    consume_secret(make_secret(b))
}
"#;
    let (hir, check) =
        compile_source_for_target_with_edition(src, PointerWidth::W64, Edition::V05)
            .expect("R3 source must type-check");
    let mir = lower_to_mir("d05_r3", &hir, &check).expect("R3 MIR lowering must succeed");

    // 1. Generator init, next, drop, and caller `__gen_state` must all track and zero secret slots.
    let gen_init = mir.func_by_name("secret_gen").expect("secret_gen init");
    assert!(!gen_init.secret_locals.is_empty(), "secret_gen init must track secret param");
    assert!(
        gen_init.blocks.iter().flat_map(|b| &b.stmts).any(|s| {
            matches!(s, Statement::StorageDead { local, .. } if gen_init.secret_locals.contains(local))
        }),
        "secret_gen init must emit StorageDead on secret param/temp"
    );
    let gen_next = mir
        .functions
        .iter()
        .find(|f| f.name.starts_with("__gen_next_secret_gen"))
        .expect("__gen_next_secret_gen");
    assert!(
        gen_next.secret_locals.contains(&slime_mir::LocalId(1)),
        "__gen_next_secret_gen must propagate shifted param %l1 into secret_locals: {:?}",
        gen_next.secret_locals
    );
    let next_dead = gen_next
        .blocks
        .iter()
        .flat_map(|b| &b.stmts)
        .filter(|s| matches!(s, Statement::StorageDead { local, .. } if gen_next.secret_locals.contains(local)))
        .count();
    assert!(next_dead >= 4, "expected yield/load/ret/wipe StorageDeads in next_fn, got {next_dead}");
    let gen_drop = mir
        .functions
        .iter()
        .find(|f| f.name.starts_with("__gen_drop_"))
        .expect("__gen_drop_ must be generated for secret generator");
    assert!(
        gen_drop.blocks.iter().flat_map(|b| &b.stmts).any(|s| {
            matches!(s, Statement::Swap { .. })
        }) && gen_drop.blocks.iter().flat_map(|b| &b.stmts).any(|s| {
            matches!(s, Statement::StorageDead { local, .. } if gen_drop.secret_locals.contains(local))
        }),
        "__gen_drop_ must swap & volatile-zero secret slots"
    );
    for caller in ["run_gen_full", "run_gen_break", "run_gen_dead_break"] {
        let cf = mir.func_by_name(caller).expect(caller);
        let gen_lid = cf
            .locals
            .iter()
            .find(|l| l.name == "__gen_state")
            .expect("__gen_state")
            .id;
        assert!(cf.secret_locals.contains(&gen_lid), "{caller}: __gen_state must be secret");
    }
    let gen_dead_next = mir
        .functions
        .iter()
        .find(|f| f.name.starts_with("__gen_next_gen_dead_secret"))
        .expect("__gen_next_gen_dead_secret");
    let dead_lid = gen_dead_next
        .locals
        .iter()
        .find(|l| l.name == "dead_tmp")
        .expect("dead_tmp")
        .id;
    assert!(gen_dead_next.secret_locals.contains(&dead_lid), "dead_tmp must be secret");
    let dead_ret_blocks: Vec<_> = gen_dead_next
        .blocks
        .iter()
        .filter(|b| matches!(b.terminator, Terminator::Return { .. }))
        .collect();
    assert!(dead_ret_blocks.len() >= 3, "expected >=2 yield returns + exhausted return");
    for rb in dead_ret_blocks {
        assert!(
            rb.stmts
                .iter()
                .any(|s| matches!(s, Statement::StorageDead { local, .. } if *local == dead_lid)),
            "__gen_next_gen_dead_secret bb{} must zero dead_tmp ({dead_lid:?}) on every return",
            rb.id.0
        );
    }

    // 2. EnumShorthand `.Some(k)` / `.Ok(k)` / `.Err(k)` must track and zero `k`.
    for fn_name in ["match_shorthand_some", "match_shorthand_ok", "match_shorthand_err"] {
        let f = mir.func_by_name(fn_name).expect(fn_name);
        let kid = f
            .locals
            .iter()
            .find(|l| l.name == "k")
            .unwrap_or_else(|| panic!("{fn_name}: missing local k"))
            .id;
        assert!(f.secret_locals.contains(&kid), "{fn_name}::k missing from secret_locals");
        assert!(
            f.blocks.iter().flat_map(|b| &b.stmts).any(|s| {
                matches!(s, Statement::StorageDead { local, .. } if *local == kid)
            }),
            "{fn_name}::k missing StorageDead"
        );
    }

    // 3. Pre-overwrite reassignment zeroing (plain local + struct field).
    let rf = mir.func_by_name("reassign_secret_local").expect("reassign_secret_local");
    let k_id = rf.locals.iter().find(|l| l.name == "k").expect("k").id;
    let stmts: Vec<_> = rf.blocks.iter().flat_map(|b| &b.stmts).collect();
    let assign_idxs: Vec<_> = stmts
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            matches!(s, Statement::Assign { place, .. } if place.is_plain_local() && place.local == k_id)
                .then_some(i)
        })
        .collect();
    assert!(assign_idxs.len() >= 2, "expected >=2 assigns to k, got {assign_idxs:?}");
    let zero_before_second = stmts[assign_idxs[0] + 1..assign_idxs[1]].iter().any(|s| {
        matches!(s, Statement::StorageDead { local, .. } if *local == k_id)
    });
    assert!(zero_before_second, "reassign_secret_local must emit StorageDead(k) before overwriting k");

    let rff = mir.func_by_name("reassign_secret_field").expect("reassign_secret_field");
    assert!(
        rff.blocks.iter().flat_map(|b| &b.stmts).any(|s| matches!(s, Statement::Swap { .. }))
            && rff.blocks.iter().flat_map(|b| &b.stmts).any(|s| {
                matches!(s, Statement::StorageDead { local, .. } if rff.locals[local.index()].name == "__secret_swap")
            }),
        "reassign_secret_field must swap old field into __secret_swap and StorageDead it"
    );

    // 4. Unnamed temporary `Secret<T>` call arguments must be zeroed right after call return.
    for fn_name in ["call_temp_arg_new", "call_temp_arg_ret", "run_gen_full"] {
        let f = mir.func_by_name(fn_name).expect(fn_name);
        let temp_dead = f.blocks.iter().flat_map(|b| &b.stmts).any(|s| {
            matches!(s, Statement::StorageDead { local, .. } if f.locals[local.index()].is_temporary && f.secret_locals.contains(local))
        });
        assert!(temp_dead, "{fn_name}: expected StorageDead for unnamed temporary secret arg");
    }

    // 5. LLVM IR (-O3 Native & Wasm32) keeps @no_alloc + volatile memset (`i1 true`),
    //    and `clang -O3` preserves volatile zeroing stores.
    for target in [Target::Native, Target::Wasm32] {
        let emitted = emit_module(
            &mir,
            &CodegenOptions {
                target,
                opt_level: OptLevel::O3,
                ..CodegenOptions::default()
            },
        )
        .expect("emit LLVM IR");
        assert!(!emitted.uses_allocator, "{target:?}: @no_alloc must hold");
        assert!(emitted.llvm_ir.contains(", i1 true)"), "{target:?}: missing volatile memset");
    }
    let n_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let n_ir = emit_module(&mir, &n_opts).expect("native IR");
    let ll_path = std::env::temp_dir().join(format!("slime_d05_r3_{}.ll", std::process::id()));
    let opt_ll = std::env::temp_dir().join(format!("slime_d05_r3_{}_opt.ll", std::process::id()));
    fs::write(&ll_path, &n_ir.llvm_ir).expect("write ll");
    let clang_st = Command::new("clang")
        .args([
            "-x",
            "ir",
            "-O3",
            "-S",
            "-emit-llvm",
            ll_path.to_str().expect("ll path utf8"),
            "-o",
            opt_ll.to_str().expect("opt ll path utf8"),
        ])
        .status()
        .expect("clang -O3");
    assert!(clang_st.success(), "clang -O3 failed");
    let opt_ir = fs::read_to_string(&opt_ll).expect("read opt ll");
    let _ = fs::remove_file(&ll_path);
    let _ = fs::remove_file(&opt_ll);
    assert!(
        opt_ir.contains("store volatile") || opt_ir.contains(", i1 true)"),
        "clang -O3 must preserve volatile zeroing stores in optimized IR"
    );

    // 6. Live execution parity across VM, Cranelift JIT, and Native -O3.
    let cases = [
        ("run_gen_full", vec![Value::U32(0x55)], Value::U32(0)),
        ("run_gen_break", vec![Value::U32(0x55)], Value::U32(1)),
        ("run_gen_dead_break", vec![Value::U32(0x55)], Value::U32(1)),
        ("match_shorthand_some", vec![Value::U32(0x2a)], Value::U32(0x2a)),
        ("match_shorthand_ok", vec![Value::U32(0x3b)], Value::U32(0x3b)),
        ("match_shorthand_err", vec![Value::U32(0x4c)], Value::U32(0x4c)),
        ("reassign_secret_local", vec![Value::U32(0x11), Value::U32(0x22)], Value::U32(0x22)),
        ("reassign_secret_self_read", vec![Value::U32(0x77)], Value::U32(0x77)),
        ("reassign_secret_field", vec![Value::U32(0x10), Value::U32(0x61)], Value::U32(0x60)),
        ("call_temp_arg_new", vec![Value::U32(0x33)], Value::U32(0x33)),
        ("call_temp_arg_ret", vec![Value::U32(0x44)], Value::U32(0x44)),
    ];
    {
        let mut vm = Vm::new(&mir);
        for (name, args, want) in &cases {
            assert_eq!(vm.call_by_name(name, args.clone()).expect("vm"), *want, "vm {name}");
        }
    }
    let mut jit = LiveSession::new(mir, JitOptions::default()).expect("jit init");
    for (name, args, want) in &cases {
        assert_eq!(jit.call_by_name(name, args.clone()).expect("jit"), *want, "jit {name}");
    }
    let c_harness = r#"
#include <stdint.h>
extern uint8_t run_gen_full(uint8_t);
extern uint8_t run_gen_break(uint8_t);
extern uint8_t run_gen_dead_break(uint8_t);
extern uint8_t match_shorthand_some(uint8_t);
extern uint8_t match_shorthand_ok(uint8_t);
extern uint8_t match_shorthand_err(uint8_t);
extern uint8_t reassign_secret_local(uint8_t, uint8_t);
extern uint8_t reassign_secret_self_read(uint8_t);
extern uint8_t reassign_secret_field(uint8_t, uint8_t);
extern uint8_t call_temp_arg_new(uint8_t);
extern uint8_t call_temp_arg_ret(uint8_t);
int main(void) {
    if (run_gen_full(0x55) != 0) return 1;
    if (run_gen_break(0x55) != 1) return 2;
    if (run_gen_dead_break(0x55) != 1) return 11;
    if (match_shorthand_some(0x2a) != 0x2a) return 3;
    if (match_shorthand_ok(0x3b) != 0x3b) return 4;
    if (match_shorthand_err(0x4c) != 0x4c) return 5;
    if (reassign_secret_local(0x11, 0x22) != 0x22) return 6;
    if (reassign_secret_self_read(0x77) != 0x77) return 7;
    if (reassign_secret_field(0x10, 0x61) != 0x60) return 8;
    if (call_temp_arg_new(0x33) != 0x33) return 9;
    if (call_temp_arg_ret(0x44) != 0x44) return 10;
    return 0;
}
"#;
    let out_bin = std::env::temp_dir().join(format!("slime_d05_r3_bin_{}", std::process::id()));
    let bin = compile_native(&n_ir.llvm_ir, &out_bin, &n_opts, Some(c_harness))
        .expect("native compile");
    let status = Command::new(&bin.path).status().expect("run native binary");
    let _ = fs::remove_file(&bin.path);
    assert!(status.success(), "native d05 r3 binary failed: {status:?}");
}

#[test]
fn secret_r4_expose_temp_receiver_zeroes_at_o3() {
    let src = r#"
@no_alloc
fn make_secret(b: u8) -> Secret<[u8; 32]> {
    Secret.new([b; 32])
}

@no_alloc
pub fn expose_temp_ret(b: u8) -> u8 {
    make_secret(b).expose_secret()[0usize]
}

@no_alloc
pub fn expose_temp_new(b: u8) -> u8 {
    Secret.new([b; 32]).expose_secret()[0usize]
}

@no_alloc
fn expose_tail_arr(b: u8) -> [u8; 32] {
    make_secret(b).expose_secret()
}

@no_alloc
pub fn expose_temp_tail(b: u8) -> u8 {
    let out = expose_tail_arr(b)
    out[0usize] ^ out[31usize]
}

@no_alloc
pub fn expose_temp_early_return(flag: bool, b: u8) -> u8 {
    let first = make_secret(b).expose_secret()[0usize]
    if flag {
        return first
    }
    first ^ 1u8
}

@no_alloc
pub fn expose_temp_loop(b: u8) -> u8 {
    let mut acc: u8 = 0u8
    let mut i: u32 = 0u32
    while i < 3u32 {
        acc = acc ^ make_secret(b).expose_secret()[0usize]
        i = i + 1u32
    }
    acc
}

@no_alloc
pub fn expose_temp_wildcard(b: u8) -> u8 {
    let _ = make_secret(b).expose_secret()
    7u8
}

@no_alloc
pub fn expose_named_stays_live(b: u8) -> u8 {
    let k = make_secret(b)
    let a = k.expose_secret()[0usize]
    let c = k.expose_secret()[1usize]
    a ^ c
}
"#;
    let (hir, check) =
        compile_source_for_target_with_edition(src, PointerWidth::W64, Edition::V05)
            .expect("R4 source must type-check");
    let mir = lower_to_mir("d05_r4", &hir, &check).expect("R4 MIR lowering must succeed");

    for fn_name in [
        "expose_temp_ret",
        "expose_temp_new",
        "expose_tail_arr",
        "expose_temp_early_return",
        "expose_temp_loop",
    ] {
        let f = mir.func_by_name(fn_name).expect(fn_name);
        let temp_dead = f.blocks.iter().flat_map(|b| &b.stmts).any(|s| {
            matches!(
                s,
                Statement::StorageDead { local, .. }
                    if f.locals[local.index()].is_temporary && f.secret_locals.contains(local)
            )
        });
        assert!(
            temp_dead,
            "{fn_name}: expected StorageDead for unnamed temporary Secret receiver (secret_locals={:?})",
            f.secret_locals
        );
    }

    // Early return must zero the tracked receiver temp on BOTH return paths.
    let early = mir.func_by_name("expose_temp_early_return").expect("early");
    let early_temp = *early
        .secret_locals
        .iter()
        .find(|l| early.locals[l.index()].is_temporary)
        .expect("early temp in secret_locals");
    let early_rets: Vec<_> = early
        .blocks
        .iter()
        .filter(|b| matches!(b.terminator, Terminator::Return { .. }))
        .collect();
    assert!(early_rets.len() >= 2, "expected early + normal return blocks");
    for rb in early_rets {
        assert!(
            rb.stmts
                .iter()
                .any(|s| matches!(s, Statement::StorageDead { local, .. } if *local == early_temp)),
            "expose_temp_early_return bb{} must zero receiver temp {early_temp:?}",
            rb.id.0
        );
    }

    // Wildcard `let _ = make_secret(b).expose_secret()` promotes the temp to `_` and still zeroes it.
    let wild = mir.func_by_name("expose_temp_wildcard").expect("wild");
    let wild_dead = wild.blocks.iter().flat_map(|b| &b.stmts).any(|s| {
        matches!(s, Statement::StorageDead { local, .. } if wild.secret_locals.contains(local))
    });
    assert!(wild_dead, "expose_temp_wildcard must zero secret receiver slot");

    // Verify LLVM IR (-O3 Native & Wasm32) keeps @no_alloc + volatile memset (`i1 true`),
    // and `clang -O3` preserves volatile zeroing specifically inside `@expose_temp_ret`.
    for target in [Target::Native, Target::Wasm32] {
        let emitted = emit_module(
            &mir,
            &CodegenOptions {
                target,
                opt_level: OptLevel::O3,
                ..CodegenOptions::default()
            },
        )
        .expect("emit LLVM IR");
        assert!(!emitted.uses_allocator, "{target:?}: @no_alloc must hold");
        assert!(emitted.llvm_ir.contains(", i1 true)"), "{target:?}: missing volatile memset");
    }
    let n_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let n_ir = emit_module(&mir, &n_opts).expect("native IR");
    let ll_path = std::env::temp_dir().join(format!("slime_d05_r4_{}.ll", std::process::id()));
    let opt_ll = std::env::temp_dir().join(format!("slime_d05_r4_{}_opt.ll", std::process::id()));
    fs::write(&ll_path, &n_ir.llvm_ir).expect("write ll");
    let clang_st = Command::new("clang")
        .args([
            "-x",
            "ir",
            "-O3",
            "-S",
            "-emit-llvm",
            ll_path.to_str().expect("ll path utf8"),
            "-o",
            opt_ll.to_str().expect("opt ll path utf8"),
        ])
        .status()
        .expect("clang -O3");
    assert!(clang_st.success(), "clang -O3 failed");
    let opt_ir = fs::read_to_string(&opt_ll).expect("read opt ll");
    let _ = fs::remove_file(&ll_path);
    let _ = fs::remove_file(&opt_ll);
    let ret_body = opt_ir
        .split("define ")
        .find(|chunk| chunk.contains("@expose_temp_ret("))
        .expect("expose_temp_ret in opt IR");
    assert!(
        ret_body.contains("store volatile") || ret_body.contains(", i1 true)"),
        "clang -O3 must preserve volatile zeroing inside @expose_temp_ret:\n{ret_body}"
    );

    // Live execution parity across VM, Cranelift JIT, and Native -O3.
    let cases = [
        ("expose_temp_ret", vec![Value::U32(0x5a)], Value::U32(0x5a)),
        ("expose_temp_new", vec![Value::U32(0x6b)], Value::U32(0x6b)),
        ("expose_temp_tail", vec![Value::U32(0x42)], Value::U32(0)),
        ("expose_temp_early_return", vec![Value::Bool(true), Value::U32(0x3c)], Value::U32(0x3c)),
        ("expose_temp_early_return", vec![Value::Bool(false), Value::U32(0x3c)], Value::U32(0x3d)),
        ("expose_temp_loop", vec![Value::U32(0x25)], Value::U32(0x25)),
        ("expose_temp_wildcard", vec![Value::U32(0x11)], Value::U32(7)),
        ("expose_named_stays_live", vec![Value::U32(0x7e)], Value::U32(0)),
    ];
    {
        let mut vm = Vm::new(&mir);
        for (name, args, want) in &cases {
            assert_eq!(vm.call_by_name(name, args.clone()).expect("vm"), *want, "vm {name}");
        }
    }
    let mut jit = LiveSession::new(mir, JitOptions::default()).expect("jit init");
    for (name, args, want) in &cases {
        assert_eq!(jit.call_by_name(name, args.clone()).expect("jit"), *want, "jit {name}");
    }
    let c_harness = r#"
#include <stdint.h>
extern uint8_t expose_temp_ret(uint8_t);
extern uint8_t expose_temp_new(uint8_t);
extern uint8_t expose_temp_tail(uint8_t);
extern uint8_t expose_temp_early_return(uint8_t, uint8_t);
extern uint8_t expose_temp_loop(uint8_t);
extern uint8_t expose_temp_wildcard(uint8_t);
extern uint8_t expose_named_stays_live(uint8_t);
int main(void) {
    if (expose_temp_ret(0x5a) != 0x5a) return 1;
    if (expose_temp_new(0x6b) != 0x6b) return 2;
    if (expose_temp_tail(0x42) != 0) return 3;
    if (expose_temp_early_return(1, 0x3c) != 0x3c) return 4;
    if (expose_temp_early_return(0, 0x3c) != 0x3d) return 5;
    if (expose_temp_loop(0x25) != 0x25) return 6;
    if (expose_temp_wildcard(0x11) != 7) return 7;
    if (expose_named_stays_live(0x7e) != 0) return 8;
    return 0;
}
"#;
    let out_bin = std::env::temp_dir().join(format!("slime_d05_r4_bin_{}", std::process::id()));
    let bin = compile_native(&n_ir.llvm_ir, &out_bin, &n_opts, Some(c_harness))
        .expect("native compile");
    let status = Command::new(&bin.path).status().expect("run native binary");
    let _ = fs::remove_file(&bin.path);
    assert!(status.success(), "native d05 r4 binary failed: {status:?}");
}

#[test]
fn secret_heap_string_and_vec_buffers_zero_on_drop_realloc_overwrite_and_plain_stays_clean() {
    // 1. Plain non-secret String/Vec module must emit ZERO secret-buffer helpers or volatile memsets.
    let plain_src = r#"
pub fn plain_only(b: u8) -> u64 {
    let mut v: Vec<u8> = Vec.new()
    v.push(b)
    v.push(b)
    let s = String.from("ordinary-public-string")
    v.len().to_u64() + s.len().to_u64()
}
"#;
    let (p_hir, p_chk) =
        compile_source_for_target_with_edition(plain_src, PointerWidth::W64, Edition::V05)
            .expect("plain source must type-check");
    let mut p_mir = lower_to_mir("d05_plain", &p_hir, &p_chk).expect("plain MIR");
    slime_lower::verify_mir(&mut p_mir).expect("verify plain MIR");
    let p_ir = emit_module(
        &p_mir,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O3,
            ..CodegenOptions::default()
        },
    )
    .expect("plain LLVM IR");
    assert!(!p_ir.llvm_ir.contains("__slime_secret_buf_wipe"));
    assert!(!p_ir.llvm_ir.contains("__slime_secret_free_buf"));
    assert!(!p_ir.llvm_ir.contains(", i1 true)"));

    // 2. Mixed module: Secret<String> / Secret<Vec<u8>> / Creds / Vec<Secret<String>> / overwrite / realloc
    //    alongside a plain Vec<u8> control holding 0xB3 that must NOT be wiped.
    let src = r#"
pub struct Creds {
    token: Secret<String>,
    tag: u8,
}

fn fill_vec(b: u8, n: u32) -> Vec<u8> {
    let mut v: Vec<u8> = Vec.with_capacity(8usize)
    let mut i: u32 = 0u32
    while i < n {
        v.push(b)
        i = i + 1u32
    }
    v
}

pub fn secret_vec_drop(b: u8) -> u64 {
    let k: Secret<Vec<u8>> = Secret.new(fill_vec(b, 8u32))
    k.expose_secret().len().to_u64()
}

pub fn secret_vec_grow_realloc(b: u8) -> u64 {
    let mut k: Secret<Vec<u8>> = Secret.new(fill_vec(b, 8u32))
    let mut v = k.expose_secret()
    let mut i: u32 = 0u32
    while i < 64u32 {
        v.push(b)
        i = i + 1u32
    }
    v.len().to_u64()
}

pub fn secret_vec_overwrite(a: u8, b: u8) -> u64 {
    let mut k: Secret<Vec<u8>> = Secret.new(fill_vec(a, 8u32))
    k = Secret.new(fill_vec(b, 8u32))
    k.expose_secret().len().to_u64()
}

pub fn secret_string_drop() -> u64 {
    let s = String.from("TOPSECRET_PASSWORD_SENTINEL_123456")
    let k: Secret<String> = Secret.new(s)
    k.expose_secret().len().to_u64()
}

pub fn nested_creds_and_vec_drop() -> u64 {
    let c = Creds { token: Secret.new(String.from("CRED_SECRET_SENTINEL_ABCDEFGH")), tag: 7u8 }
    let mut xs: Vec<Secret<String>> = Vec.new()
    xs.push(Secret.new(String.from("LIST_SECRET_SENTINEL_ZYXWVUT")))
    xs.len().to_u64() + c.tag.to_u64()
}

pub fn plain_vec_control(b: u8) -> u64 {
    let v = fill_vec(b, 8u32)
    v.len().to_u64()
}
"#;
    let (hir, check) =
        compile_source_for_target_with_edition(src, PointerWidth::W64, Edition::V05)
            .expect("heap secret source must type-check");
    let mut mir = lower_to_mir("d05_heap", &hir, &check).expect("heap secret MIR");
    slime_lower::verify_mir(&mut mir).expect("verify heap secret MIR");
    assert!(mir.contains_secrets, "module must be flagged contains_secrets");

    // Verify LLVM IR (-O3 Native & Wasm32) emits secret wipe/free helpers & volatile memset.
    for target in [Target::Native, Target::Wasm32] {
        let emitted = emit_module(
            &mir,
            &CodegenOptions {
                target,
                opt_level: OptLevel::O3,
                ..CodegenOptions::default()
            },
        )
        .expect("emit LLVM IR");
        assert!(emitted.llvm_ir.contains("@__slime_secret_buf_wipe("));
        assert!(emitted.llvm_ir.contains("@__slime_secret_free_buf("));
        assert!(emitted.llvm_ir.contains(", i1 true)"));
    }

    // Cranelift JIT parity across all functions.
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit init");
    assert_eq!(jit.call_by_name("secret_vec_drop", vec![Value::U32(0xa7)]).expect("jit"), Value::U64(8));
    assert_eq!(jit.call_by_name("secret_vec_grow_realloc", vec![Value::U32(0xa7)]).expect("jit"), Value::U64(72));
    assert_eq!(jit.call_by_name("secret_vec_overwrite", vec![Value::U32(0xa7), Value::U32(0xa8)]).expect("jit"), Value::U64(8));
    assert_eq!(jit.call_by_name("secret_string_drop", vec![]).expect("jit"), Value::U64(34));
    assert_eq!(jit.call_by_name("nested_creds_and_vec_drop", vec![]).expect("jit"), Value::U64(8));
    assert_eq!(jit.call_by_name("plain_vec_control", vec![Value::U32(0xb3)]).expect("jit"), Value::U64(8));

    // Native -O3 live spy verification: every allocation freed during secret tests must hold
    // zero bytes of sentinel 0xA7/0xA8/"SECRET_SENTINEL"/"TOPSECRET", while plain_vec_control
    // still frees a buffer containing 0xB3 (proving non-secret buffers are NOT zeroed).
    let n_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let mut n_ir = emit_module(&mir, &n_opts).expect("native IR").llvm_ir;
    n_ir = n_ir
        .replace(
            "declare ptr @malloc(i64)",
            "declare ptr @slime_spy_malloc(i64)\ndeclare void @slime_spy_free(ptr)",
        )
        .replace("call ptr @malloc(i64 %sz)", "call ptr @slime_spy_malloc(i64 %sz)")
        .replace("call void @free(ptr %p)", "call void @slime_spy_free(ptr %p)");
    let c_harness = r#"
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>

extern uint64_t secret_vec_drop(uint8_t);
extern uint64_t secret_vec_grow_realloc(uint8_t);
extern uint64_t secret_vec_overwrite(uint8_t, uint8_t);
extern uint64_t secret_string_drop(void);
extern uint64_t nested_creds_and_vec_drop(void);
extern uint64_t plain_vec_control(uint8_t);

typedef struct { void *ptr; size_t sz; } AllocRec;
static AllocRec recs[1024];
static size_t rec_n = 0;
static int spy_mode = 0;
static int saw_plain_b3 = 0;
static int secret_frees = 0;
static int secret_leak = 0;

void __slime_trap(uint32_t code) {
    fprintf(stderr, "unexpected slime trap: %u\n", code);
    abort();
}

void *slime_spy_malloc(size_t sz) {
    void *p = malloc(sz);
    if (p && rec_n < 1024) {
        recs[rec_n].ptr = p;
        recs[rec_n].sz = sz;
        rec_n++;
    }
    return p;
}

static int has_secret_tag(const uint8_t *bytes, size_t sz) {
    static const uint8_t needle[6] = { 'S', 'E', 'C', 'R', 'E', 'T' };
    if (sz < 6) return 0;
    for (size_t i = 0; i + 6 <= sz; i++) {
        if (memcmp(bytes + i, needle, 6) == 0) return 1;
    }
    return 0;
}

void slime_spy_free(void *p) {
    size_t sz = 0;
    for (size_t i = 0; i < rec_n; i++) {
        if (recs[i].ptr == p) {
            sz = recs[i].sz;
            recs[i].ptr = NULL;
            break;
        }
    }
    uint8_t *bytes = (uint8_t *)p;
    if (spy_mode == 1) {
        secret_frees++;
        for (size_t i = 0; i < sz; i++) {
            if (bytes[i] == 0xa7 || bytes[i] == 0xa8) { secret_leak = 1; break; }
        }
        if (has_secret_tag(bytes, sz)) { secret_leak = 2; }
    } else if (spy_mode == 2) {
        for (size_t i = 0; i < sz; i++) {
            if (bytes[i] == 0xb3) { saw_plain_b3 = 1; break; }
        }
    }
    free(p);
}

int main(void) {
    spy_mode = 1;
    if (secret_vec_drop(0xa7) != 8) return 10;
    if (secret_vec_grow_realloc(0xa7) != 72) return 11;
    if (secret_vec_overwrite(0xa7, 0xa8) != 8) return 12;
    if (secret_string_drop() != 34) return 13;
    if (nested_creds_and_vec_drop() != 8) return 14;
    if (secret_frees < 8) { fprintf(stderr, "too few secret frees: %d\n", secret_frees); return 15; }
    if (secret_leak != 0) { fprintf(stderr, "SECRET LEAKED: %d\n", secret_leak); return 16; }

    spy_mode = 2;
    if (plain_vec_control(0xb3) != 8) return 20;
    if (!saw_plain_b3) { fprintf(stderr, "plain control buffer was unexpectedly wiped!\n"); return 21; }

    for (size_t i = 0; i < rec_n; i++) {
        if (recs[i].ptr != NULL) { fprintf(stderr, "LEAK at alloc %zu\n", i); return 30; }
    }
    fprintf(stderr, "D05_HEAP_SPY_OK secret_frees=%d saw_plain_b3=%d allocs=%zu\n", secret_frees, saw_plain_b3, rec_n);
    return 0;
}
"#;
    let ll_path = std::env::temp_dir().join(format!("slime_d05_heap_{}.ll", std::process::id()));
    let c_path = std::env::temp_dir().join(format!("slime_d05_heap_{}.c", std::process::id()));
    let bin_path = std::env::temp_dir().join(format!(
        "slime_d05_heap_bin_{}{}",
        std::process::id(),
        if cfg!(windows) { ".exe" } else { "" }
    ));
    fs::write(&ll_path, &n_ir).expect("write ll");
    fs::write(&c_path, c_harness).expect("write c");
    let mut cc = Command::new("clang");
    cc.arg("-O3");
    if !cfg!(windows) {
        cc.args(["-D_GNU_SOURCE", "-fsanitize=address,undefined"]);
    }
    let st = cc
        .arg(ll_path.to_str().expect("ll path"))
        .arg(c_path.to_str().expect("c path"))
        .arg("-o")
        .arg(bin_path.to_str().expect("bin path"))
        .status()
        .expect("clang spy compile");
    assert!(st.success(), "clang -O3 spy compile failed");
    let mut run_cmd = Command::new(&bin_path);
    if !cfg!(windows) {
        run_cmd.env("ASAN_OPTIONS", "detect_leaks=1");
    }
    let run = run_cmd.status().expect("run spy binary");
    let _ = fs::remove_file(&ll_path);
    let _ = fs::remove_file(&c_path);
    let _ = fs::remove_file(&bin_path);
    assert!(run.success(), "heap secret spy/ASan binary failed: {run:?}");

    // Wasm32 compile check (confirms volatile wipe helpers compile cleanly on freestanding Wasm32).
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let w_ir = emit_module(&mir, &w_opts).expect("wasm IR");
    let w_dir = std::env::temp_dir().join(format!("slime_d05_heap_wasm_{}", std::process::id()));
    let _ = fs::remove_dir_all(&w_dir);
    fs::create_dir_all(&w_dir).expect("mkdir wasm");
    let wasm = compile_wasm(&w_ir.llvm_ir, &w_dir.join("d05_heap.wasm"), &w_opts)
        .expect("wasm compile with heap secret zeroing");
    assert!(wasm.path.exists());
    let _ = fs::remove_dir_all(&w_dir);
}

#[test]
fn secret_task_failure_cleanup_wipes_heap_buffers() {
    let src = r#"
fn trap_on_zero(d: u32) -> u32 {
    1u32 / d
}

pub fn task_fail_secret_heap(b: u8, d: u32) -> u64 {
    let out = AtomicU64.new(0u64)
    tasks {
        spawn {
            let mut v: Vec<u8> = Vec.with_capacity(8usize)
            v.push(b)
            let kv: Secret<Vec<u8>> = Secret.new(v)
            let ks: Secret<String> = Secret.new(String.from("TASKFAIL_SECRET_SENTINEL"))
            let x = trap_on_zero(d)
            out.store(x.to_u64() + kv.expose_secret().len().to_u64() + ks.expose_secret().len().to_u64())
        }
    }
    out.load()
}
"#;
    let (hir, check) =
        compile_source_for_target_with_edition(src, PointerWidth::W64, Edition::V05)
            .expect("task failure secret source must type-check");
    let mut mir = lower_to_mir("d05_task_fail", &hir, &check).expect("task failure MIR");
    slime_lower::verify_mir(&mut mir).expect("verify task failure MIR");
    assert!(mir.contains_secrets);
    let emitted = emit_module(
        &mir,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O3,
            ..CodegenOptions::default()
        },
    )
    .expect("emit task failure LLVM IR");
    let ir = &emitted.llvm_ir;
    let mut max_wipes = 0usize;
    let mut found_wf = false;
    for chunk in ir.split("load i32, ptr %worker_failed").skip(1) {
        found_wf = true;
        let end_pos = chunk.find("\nworker_continue_").unwrap_or(chunk.len());
        let region = &chunk[..end_pos];
        max_wipes = max_wipes.max(region.matches("call void @__slime_secret_free_buf(").count());
    }
    assert!(found_wf, "worker task cleanup must check %worker_failed");
    assert!(
        max_wipes >= 2,
        "expected >=2 @__slime_secret_free_buf calls inside a %worker_failed cleanup block (Vec + String), got {max_wipes}"
    );
}
