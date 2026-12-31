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
