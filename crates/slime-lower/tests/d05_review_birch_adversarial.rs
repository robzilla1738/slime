//! Blind adversarial review tests for PR #496 (D05 secret-wipe holes).
//! Covers:
//! 1. Nested `Enum` inside `Struct` and `Enum` (with unit, plain, and secret variants) + `Option<Vec<u8>>`.
//! 2. Conditional, zero-count, and reassigned `Rvalue::Alloc` `Type::Ref` locals wiped to exact size
//!    under `clang -O3 -fsanitize=address,undefined` with no OOB memset or uninitialized size read.
//! 3. `TableRetainMut` on contiguous buffer tables shrinking to 0, keeping all, interleaved keep/drop,
//!    empty buffer, and plain non-secret control preserving sentinel bytes.
#![allow(missing_docs)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_source_for_target_with_edition, lower_to_mir};
use slime_mir::{
    BinOp, BufferLayout, ConstValue, ElemTypeId, Function, MirIntrinsic, Module, Operand, Place,
    Rvalue, Span, Statement, TableTypeDef, Terminator, Type,
};
use slime_syntax::Edition;
use slime_vm::{Value, Vm};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime-d05-review-birch-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn secret_mark_calls(module: &Module, fn_name: &str) -> usize {
    let func = module.func_by_name(fn_name).expect("function present");
    func.blocks
        .iter()
        .filter(|b| {
            matches!(
                &b.terminator,
                Terminator::Call {
                    callee: Operand::FuncRef(fid),
                    ..
                } if module.functions.get(fid.index()).and_then(|f| f.intrinsic.as_ref())
                    == Some(&MirIntrinsic::SecretMarkBuf)
            )
        })
        .count()
}

fn has_volatile_memset_zero(ir: &str, fn_name: &str) -> bool {
    let marker = "define ";
    for chunk in ir.split(marker) {
        if let Some(header_end) = chunk.find('\n') {
            if chunk[..header_end].contains(&format!("@{fn_name}(")) {
                return chunk.contains("llvm.memset") && chunk.contains("i1 true");
            }
        }
    }
    false
}

fn compile_and_run_c_asan(label: &str, ir: &str, driver_c: &str) {
    let dir = temp_dir(label);
    let ll_path = dir.join("mod.ll");
    let c_path = dir.join("driver.c");
    let exe_path = dir.join("driver");
    fs::write(&ll_path, ir).expect("write llvm ir");
    fs::write(&c_path, driver_c).expect("write C driver");

    let mut cmd = Command::new("clang");
    cmd.args([
        "-O3",
        "-Wno-override-module",
        "-fsanitize=address,undefined",
        "-fno-omit-frame-pointer",
        ll_path.to_str().expect("utf8 ll"),
        c_path.to_str().expect("utf8 c"),
        "-o",
        exe_path.to_str().expect("utf8 exe"),
    ]);
    let compile = cmd.output().expect("run clang");
    assert!(
        compile.status.success(),
        "{label}: clang failed:\n{}\n{}",
        String::from_utf8_lossy(&compile.stdout),
        String::from_utf8_lossy(&compile.stderr)
    );
    let run = Command::new(&exe_path).output().expect("run driver");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "{label}: driver failed ({}):\nstdout:\n{}\nstderr:\n{}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn nested_enum_in_struct_and_enum_marks_secret_variants_and_preserves_behavior() {
    let src = r#"
pub enum Inner {
    Empty,
    Plain(u32),
    Buf(Vec<u8>),
    Pair(u32, Vec<u8>),
}

pub struct Holder {
    tag: u32,
    inner: Inner,
}

pub enum Outer {
    Nothing,
    Wrapped(Inner),
    Boxed(Holder),
    Direct(Vec<u8>),
}

pub fn run_outer(mode: u32, b: u8) -> u32 {
    let mut v1 = Vec.new()
    v1.push(b)
    v1.push(b ^ 0x0fu8)
    let outer = if mode == 0u32 {
        Outer.Nothing
    } else if mode == 1u32 {
        Outer.Wrapped(Inner.Empty)
    } else if mode == 2u32 {
        Outer.Wrapped(Inner.Plain(7u32))
    } else if mode == 3u32 {
        Outer.Wrapped(Inner.Buf(v1))
    } else if mode == 4u32 {
        Outer.Boxed(Holder { tag: 11u32, inner: Inner.Pair(5u32, v1) })
    } else {
        Outer.Direct(v1)
    }
    let val = match outer {
        Outer.Nothing => 100u32,
        Outer.Wrapped(inner) => match inner {
            Inner.Empty => 101u32,
            Inner.Plain(n) => n,
            Inner.Buf(buf) => buf[0usize].to_u32(),
            Inner.Pair(k, buf) => k + buf[0usize].to_u32(),
        },
        Outer.Boxed(h) => match h.inner {
            Inner.Pair(k, buf) => h.tag + k + buf[1usize].to_u32(),
            _ => 0u32,
        },
        Outer.Direct(buf) => buf[0usize].to_u32() + buf[1usize].to_u32(),
    }
    // Wrap the enum in Secret<Outer> after extracting non-secret check value so E0336 stays intact.
    let mut v2 = Vec.new()
    v2.push(b)
    v2.push(b ^ 0x0fu8)
    let secret_outer = if mode == 0u32 {
        Outer.Nothing
    } else if mode == 1u32 {
        Outer.Wrapped(Inner.Empty)
    } else if mode == 2u32 {
        Outer.Wrapped(Inner.Plain(7u32))
    } else if mode == 3u32 {
        Outer.Wrapped(Inner.Buf(v2))
    } else if mode == 4u32 {
        Outer.Boxed(Holder { tag: 11u32, inner: Inner.Pair(5u32, v2) })
    } else {
        Outer.Direct(v2)
    }
    let _sec = Secret.new(secret_outer)
    val
}

pub fn run_option_secret(present: bool, b: u8) -> u32 {
    let val = if present { b.to_u32() } else { 255u32 }
    let opt = if present {
        let mut v = Vec.new()
        v.push(b)
        Some(v)
    } else {
        None
    }
    let _sec = Secret.new(opt)
    val
}
"#;
    let (hir, check) = compile_source_for_target_with_edition(src, PointerWidth::W64, Edition::V05)
        .expect("secret nested enum source must type-check");
    let mir = lower_to_mir("d05_nested_enum", &hir, &check).expect("MIR lowering");

    assert!(mir.contains_secrets, "module must set contains_secrets");
    assert!(
        secret_mark_calls(&mir, "run_outer") >= 3,
        "expected SecretMarkBuf calls for Wrapped/Boxed/Direct variants, got {} in:\n{:?}",
        secret_mark_calls(&mir, "run_outer"),
        mir.func_by_name("run_outer").expect("run_outer")
    );
    assert!(
        secret_mark_calls(&mir, "run_option_secret") >= 1,
        "expected SecretMarkBuf call for Some(Vec<u8>)"
    );

    // Verify VM and JIT agree across every variant (unit, plain, nested secret).
    let expected = [
        (0u32, 0x42u8, 100u32),
        (1, 0x42, 101),
        (2, 0x42, 7),
        (3, 0x42, 0x42),
        (4, 0x42, 11 + 5 + (0x42 ^ 0x0f)),
        (5, 0x42, 0x42 + (0x42 ^ 0x0f)),
    ];
    let mut vm = Vm::new(&mir);
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("JIT compile");
    for (mode, byte, want) in expected {
        let args = vec![Value::U32(mode), Value::U32(u32::from(byte))];
        let vm_val = vm.call_by_name("run_outer", args.clone()).expect("vm run_outer");
        let jit_val = jit.call_by_name("run_outer", args).expect("jit run_outer");
        assert_eq!(vm_val, Value::U32(want), "vm mode={mode}");
        assert_eq!(jit_val, Value::U32(want), "jit mode={mode}");
    }
    for (present, byte, want) in [(false, 0x31u8, 255u32), (true, 0x31u8, 0x31u32)] {
        let args = vec![Value::Bool(present), Value::U32(u32::from(byte))];
        assert_eq!(
            vm.call_by_name("run_option_secret", args.clone()).expect("vm opt"),
            Value::U32(want)
        );
        assert_eq!(
            jit.call_by_name("run_option_secret", args).expect("jit opt"),
            Value::U32(want)
        );
    }

    // Plain non-secret control module must emit zero SecretMarkBuf calls.
    let plain_src = r#"
pub enum Plain { Nothing, Buf(Vec<u8>) }
pub fn run_plain(b: u8) -> u32 {
    let mut v = Vec.new()
    v.push(b)
    let p = Plain.Buf(v)
    match p { Plain.Buf(buf) => buf[0usize].to_u32(), Plain.Nothing => 0u32 }
}
"#;
    let (ph, pc) = compile_source_for_target_with_edition(plain_src, PointerWidth::W64, Edition::V05)
        .expect("plain enum type-check");
    let plain_mir = lower_to_mir("d05_plain_enum", &ph, &pc).expect("plain MIR");
    assert!(!plain_mir.contains_secrets);
    assert_eq!(secret_mark_calls(&plain_mir, "run_plain"), 0);
}

fn intercept_internal_alloc_free(ir: &str) -> String {
    let mut out = String::with_capacity(ir.len());
    let mut skip_body = false;
    for line in ir.lines() {
        if skip_body {
            if line.trim() == "}" {
                skip_body = false;
            }
            continue;
        }
        if line.starts_with("define internal ptr @__slime_alloc(") {
            out.push_str("declare ptr @__slime_alloc(i64)\n");
            skip_body = true;
            continue;
        }
        if line.starts_with("define internal void @__slime_free(") {
            out.push_str("declare void @__slime_free(ptr)\n");
            skip_body = true;
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

#[test]
fn conditional_zero_and_reassigned_alloc_wipe_exact_size_without_oob() {
    fn build_module(name: &str, secrets: bool) -> Module {
        let sp = Span::synthetic();
        let mut m = Module::new(name);
        m.contains_secrets = secrets;
        let ref_u32 = Type::Ref {
            mutable: true,
            inner: Box::new(Type::U32),
        };

        // cond_alloc(flag: bool): allocate 8 u32s (32 bytes) only on `then` branch, fill 0xa5a5a5a5, drop.
        {
            let mut f = Function::new("cond_alloc", Type::Unit, sp);
            f.is_pub = true;
            let flag = f.add_param("flag", Type::Bool, false, sp);
            let p = f.add_local("p", ref_u32.clone(), true, sp);
            let entry = f.add_block();
            let alloc_bb = f.add_block();
            let skip_bb = f.add_block();
            f.block_mut(entry).set_term(Terminator::Branch {
                cond: Operand::Copy(Place::local(flag)),
                then_block: alloc_bb,
                else_block: skip_bb,
                span: sp,
            });
            f.block_mut(alloc_bb).push(Statement::Assign {
                place: Place::local(p),
                rvalue: Rvalue::Alloc {
                    ty: Type::U32,
                    count: Operand::Const(ConstValue::U32(8)),
                },
                span: sp,
            });
            f.block_mut(alloc_bb).push(Statement::Assign {
                place: Place::local(p).deref(),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0xa5a5_a5a5))),
                span: sp,
            });
            f.block_mut(alloc_bb).push(Statement::Drop {
                place: Place::local(p),
                span: sp,
            });
            f.block_mut(alloc_bb).set_term(Terminator::Goto(skip_bb));
            f.block_mut(skip_bb).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::Unit),
                span: sp,
            });
            m.add_function(f);
        }

        // realloc_alloc(): alloc 64 bytes -> fill 0xc3c3c3c3 -> drop -> alloc 16 bytes -> fill 0xd4d4d4d4 -> drop.
        // Verifies alloc_bytes tracks the latest allocation size (16), never stale 64 (would OOB!).
        {
            let mut f = Function::new("realloc_alloc", Type::Unit, sp);
            f.is_pub = true;
            let p = f.add_local("p", ref_u32.clone(), true, sp);
            let entry = f.add_block();
            f.block_mut(entry).push(Statement::Assign {
                place: Place::local(p),
                rvalue: Rvalue::Alloc {
                    ty: Type::U32,
                    count: Operand::Const(ConstValue::U32(16)),
                },
                span: sp,
            });
            f.block_mut(entry).push(Statement::Assign {
                place: Place::local(p).deref(),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0xc3c3_c3c3))),
                span: sp,
            });
            f.block_mut(entry).push(Statement::Drop {
                place: Place::local(p),
                span: sp,
            });
            f.block_mut(entry).push(Statement::Assign {
                place: Place::local(p),
                rvalue: Rvalue::Alloc {
                    ty: Type::U32,
                    count: Operand::Const(ConstValue::U32(4)),
                },
                span: sp,
            });
            f.block_mut(entry).push(Statement::Assign {
                place: Place::local(p).deref(),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0xd4d4_d4d4))),
                span: sp,
            });
            f.block_mut(entry).push(Statement::Drop {
                place: Place::local(p),
                span: sp,
            });
            f.block_mut(entry).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::Unit),
                span: sp,
            });
            m.add_function(f);
        }

        // zero_alloc(): 0-count alloc + drop must not trap or OOB.
        {
            let mut f = Function::new("zero_alloc", Type::Unit, sp);
            f.is_pub = true;
            let p = f.add_local("p", ref_u32, true, sp);
            let entry = f.add_block();
            f.block_mut(entry).push(Statement::Assign {
                place: Place::local(p),
                rvalue: Rvalue::Alloc {
                    ty: Type::U32,
                    count: Operand::Const(ConstValue::U32(0)),
                },
                span: sp,
            });
            f.block_mut(entry).push(Statement::Drop {
                place: Place::local(p),
                span: sp,
            });
            f.block_mut(entry).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::Unit),
                span: sp,
            });
            m.add_function(f);
        }

        m
    }

    let sec_mod = build_module("d05_alloc_sec", true);
    let plain_mod = build_module("d05_alloc_plain", false);
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let sec_ir = emit_module(&sec_mod, &opts).expect("emit secret alloc IR").llvm_ir;
    let plain_ir = emit_module(&plain_mod, &opts).expect("emit plain alloc IR").llvm_ir;

    assert!(
        has_volatile_memset_zero(&sec_ir, "cond_alloc")
            && has_volatile_memset_zero(&sec_ir, "realloc_alloc"),
        "expected volatile llvm.memset in secret alloc functions"
    );
    assert!(
        !has_volatile_memset_zero(&plain_ir, "cond_alloc")
            && !has_volatile_memset_zero(&plain_ir, "realloc_alloc"),
        "plain module must not emit extra volatile memset"
    );

    let driver = |expect_zeroed: i32| {
        format!(
            r#"
#include <assert.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

extern void cond_alloc(uint8_t flag);
extern void realloc_alloc(void);
extern void zero_alloc(void);

static void *tracked_ptr[8];
static size_t tracked_sz[8];
static size_t tracked_n = 0;
static size_t frees_seen = 0;

void *__slime_alloc(int64_t n) {{
    size_t sz = n > 0 ? (size_t)n : 1;
    void *p = malloc(sz);
    assert(p != NULL);
    memset(p, 0xee, sz);
    assert(tracked_n < 8);
    tracked_ptr[tracked_n] = p;
    tracked_sz[tracked_n] = (size_t)(n > 0 ? n : 0);
    tracked_n++;
    return p;
}}

void __slime_free(void *p) {{
    if (!p) return;
    for (size_t i = 0; i < tracked_n; i++) {{
        if (tracked_ptr[i] == p) {{
            size_t sz = tracked_sz[i];
            if ({expect_zeroed}) {{
                uint8_t *b = (uint8_t *)p;
                for (size_t j = 0; j < sz; j++) assert(b[j] == 0);
            }} else if (sz > 0) {{
                assert(((uint8_t *)p)[0] != 0);
            }}
            tracked_ptr[i] = NULL;
            frees_seen++;
            free(p);
            return;
        }}
    }}
    free(p);
}}

void __slime_trap(int32_t code) {{ (void)code; abort(); }}

int main(void) {{
    cond_alloc(0);
    assert(frees_seen == 0);
    cond_alloc(1);
    assert(frees_seen == 1);
    realloc_alloc();
    assert(frees_seen == 3);
    zero_alloc();
    return 0;
}}
"#
        )
    };

    compile_and_run_c_asan("alloc_sec", &intercept_internal_alloc_free(&sec_ir), &driver(1));
    compile_and_run_c_asan("alloc_plain", &intercept_internal_alloc_free(&plain_ir), &driver(0));
}

#[test]
fn buffer_retain_mut_wipes_tail_slots_for_zero_all_interleaved_and_empty() {
    fn build_module(name: &str, secrets: bool) -> Module {
        let sp = Span::synthetic();
        let mut m = Module::new(name);
        m.contains_secrets = secrets;
        let etid = ElemTypeId(0);
        m.table_types.push(TableTypeDef {
            buffer: Some(BufferLayout { narrow_bits: None }),
            id: etid,
            name: "u32_buf".to_owned(),
            elem_ty: Type::U32,
        });

        // keep_pred(row: &mut u32, mod_mask: u32) -> bool: keep iff (*row & mod_mask) != 0
        let mut pred = Function::new("keep_pred", Type::Bool, sp);
        let row_ref = pred.add_param(
            "row",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::U32),
            },
            true,
            sp,
        );
        let mask = pred.add_param("mask", Type::U32, false, sp);
        let pb = pred.add_block();
        let masked = pred.add_local("masked", Type::U32, false, sp);
        let kept = pred.add_local("kept", Type::Bool, false, sp);
        pred.block_mut(pb).push(Statement::Assign {
            place: Place::local(masked),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::BitAnd,
                lhs: Operand::Copy(Place::local(row_ref).deref()),
                rhs: Operand::Copy(Place::local(mask)),
            },
            span: sp,
        });
        pred.block_mut(pb).push(Statement::Assign {
            place: Place::local(kept),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Ne,
                lhs: Operand::Copy(Place::local(masked)),
                rhs: Operand::Const(ConstValue::U32(0)),
            },
            span: sp,
        });
        pred.block_mut(pb).set_term(Terminator::Return {
            value: Operand::Copy(Place::local(kept)),
            span: sp,
        });
        let pred_id = m.add_function(pred);

        let mut f = Function::new("run_retain", Type::Unit, sp);
        f.is_pub = true;
        let tbl = f.add_param(
            "tbl",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::Table(etid)),
            },
            true,
            sp,
        );
        let mask_p = f.add_param("mask", Type::U32, false, sp);
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::TableRetainMut {
            table: Place::local(tbl).deref(),
            callback: pred_id,
            extra_args: vec![Operand::Copy(Place::local(mask_p))],
            span: sp,
        });
        f.block_mut(bb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp,
        });
        m.add_function(f);
        m
    }

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let sec_ir = emit_module(&build_module("d05_ret_sec", true), &opts)
        .expect("emit sec retain")
        .llvm_ir;
    let plain_ir = emit_module(&build_module("d05_ret_plain", false), &opts)
        .expect("emit plain retain")
        .llvm_ir;

    let driver = |expect_wiped: i32| {
        format!(
            r#"
#include <assert.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

// Matches `%slime.Table = type {{ ptr, i32, i32, i32, i32, i32, ptr, ptr, ptr, i32, i32, i32 }}`.
typedef struct Buf {{
    uint32_t *data;
    int32_t len;
    int32_t cap;
    int32_t f3;
    int32_t f4;
    int32_t f5;
    void *p6;
    void *p7;
    void *p8;
    int32_t f9;
    int32_t f10;
    int32_t secret;
}} Buf;

extern void run_retain(Buf *b, uint32_t mask);

void *__slime_alloc(int64_t n) {{ return calloc(1, n > 0 ? (size_t)n : 1); }}
void __slime_free(void *p) {{ free(p); }}
void __slime_trap(int32_t code) {{ (void)code; abort(); }}

int main(void) {{
    // Interleaved keep/drop: keep values with bit 0x10000 set.
    uint32_t slots1[5] = {{0x11111u, 0x0aaaau, 0x12222u, 0x0bbbbu, 0x0ccccu}};
    Buf b1 = {{ slots1, 5, 5, 0, 0, 0, NULL, NULL, NULL, 0, 0, 1 }};
    run_retain(&b1, 0x10000u);
    assert(b1.len == 2);
    assert(slots1[0] == 0x11111u && slots1[1] == 0x12222u);
    if ({expect_wiped}) {{
        assert(slots1[2] == 0 && slots1[3] == 0 && slots1[4] == 0);
    }} else {{
        assert(slots1[2] != 0 && slots1[3] != 0 && slots1[4] != 0);
    }}

    // Non-secret buffer inside a contains_secrets module must NOT wipe tail slots.
    uint32_t slots1b[3] = {{0x11111u, 0x0eeeeu, 0x0ffffu}};
    Buf b1b = {{ slots1b, 3, 3, 0, 0, 0, NULL, NULL, NULL, 0, 0, 0 }};
    run_retain(&b1b, 0x10000u);
    assert(b1b.len == 1);
    assert(slots1b[0] == 0x11111u && slots1b[1] == 0x0eeeeu && slots1b[2] == 0x0ffffu);

    // Shrink to 0: every slot must be wiped in secret mode.
    uint32_t slots2[3] = {{0xd1d1u, 0xd2d2u, 0xd3d3u}};
    Buf b2 = {{ slots2, 3, 3, 0, 0, 0, NULL, NULL, NULL, 0, 0, 1 }};
    run_retain(&b2, 0x80000000u);
    assert(b2.len == 0);
    if ({expect_wiped}) {{
        assert(slots2[0] == 0 && slots2[1] == 0 && slots2[2] == 0);
    }} else {{
        assert(slots2[0] == 0xd1d1u && slots2[2] == 0xd3d3u);
    }}

    // Keep all: no OOB wipe past len (sentinel at index 3 stays intact!).
    uint32_t slots3[4] = {{0x10001u, 0x10002u, 0x10003u, 0xdeadbeefu}};
    Buf b3 = {{ slots3, 3, 3, 0, 0, 0, NULL, NULL, NULL, 0, 0, 1 }};
    run_retain(&b3, 0x10000u);
    assert(b3.len == 3);
    assert(slots3[0] == 0x10001u && slots3[1] == 0x10002u && slots3[2] == 0x10003u);
    assert(slots3[3] == 0xdeadbeefu);

    // Empty buffer: no crash, no OOB.
    uint32_t guard_slot[1] = {{0xcafebabeu}};
    Buf b4 = {{ guard_slot, 0, 0, 0, 0, 0, NULL, NULL, NULL, 0, 0, 1 }};
    run_retain(&b4, 0xffffffffu);
    assert(b4.len == 0 && guard_slot[0] == 0xcafebabeu);

    return 0;
}}
"#
        )
    };

    compile_and_run_c_asan("retain_sec", &sec_ir, &driver(1));
    compile_and_run_c_asan("retain_plain", &plain_ir, &driver(0));
}
