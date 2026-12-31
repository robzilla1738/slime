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
