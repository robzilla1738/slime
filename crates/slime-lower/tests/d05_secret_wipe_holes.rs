//! Regression tests for D05 secret-wipe holes:
//! 1. `emit_secret_mark_place` / `type_contains_buffer` skipping `Type::Enum`.
//! 2. `task_failure.rs` (`worker_check`) and `Statement::Drop` freeing `Type::Ref` without wiping.
//! 3. `table_retain.rs` (`emit_buffer_retain_mut`) leaving discarded tail slots unwiped.
#![allow(missing_docs)]

use std::fs;
use std::process::Command;

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_source_for_target_with_edition, lower_to_mir};
use slime_mir::{
    BinOp, BufferLayout, ConstValue, ExternFnDef, ExternFnId, FuncId, Function, MirIntrinsic,
    Module, Operand, Place, Rvalue, Span, Statement, Terminator, TrapCode, Type,
};
use slime_syntax::Edition;
use slime_vm::{Value, Vm};

fn compile_and_run_c_spy(tag: &str, ir: &str, c_harness: &str) {
    let pid = std::process::id();
    let ll_path = std::env::temp_dir().join(format!("slime_d05_{tag}_{pid}.ll"));
    let c_path = std::env::temp_dir().join(format!("slime_d05_{tag}_{pid}.c"));
    let bin_path = std::env::temp_dir().join(format!(
        "slime_d05_{tag}_bin_{pid}{}",
        if cfg!(windows) { ".exe" } else { "" }
    ));
    fs::write(&ll_path, ir).expect("write ll");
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
    assert!(st.success(), "{tag}: clang -O3 spy compile failed");
    let run = Command::new(&bin_path).status().expect("run spy binary");
    let _ = fs::remove_file(&ll_path);
    let _ = fs::remove_file(&c_path);
    let _ = fs::remove_file(&bin_path);
    assert!(run.success(), "{tag}: spy binary failed: {run:?}");
}

#[test]
fn enum_secret_payloads_mark_and_wipe_buffers_with_plain_control() {
    let src = r#"
pub enum SecretBox {
    Bytes(Vec<u8>),
    Text(String),
    Empty,
}

pub fn enum_user_bytes_drop(b: u8) -> u64 {
    let mut v: Vec<u8> = Vec.with_capacity(8usize)
    v.push(b)
    v.push(b)
    let n = v.len().to_u64()
    let k: Secret<SecretBox> = Secret.new(SecretBox.Bytes(v))
    let _ = k
    n
}

pub fn enum_user_text_drop() -> u64 {
    let s = String.from("ENUM_SECRET_SENTINEL_TXT")
    let n = s.len().to_u64()
    let k: Secret<SecretBox> = Secret.new(SecretBox.Text(s))
    let _ = k
    n
}

pub fn enum_option_vec_drop(b: u8) -> u64 {
    let mut v: Vec<u8> = Vec.with_capacity(8usize)
    v.push(b)
    let n = v.len().to_u64()
    let k: Secret<Option<Vec<u8>>> = Secret.new(Some(v))
    let _ = k
    n
}

pub fn enum_result_vec_drop(b: u8) -> u64 {
    let mut v: Vec<u8> = Vec.with_capacity(8usize)
    v.push(b)
    let n = v.len().to_u64()
    let res: Result<Vec<u8>, u32> = Ok(v)
    let k: Secret<Result<Vec<u8>, u32>> = Secret.new(res)
    let _ = k
    n
}

pub fn plain_enum_control(b: u8) -> u64 {
    let mut v: Vec<u8> = Vec.with_capacity(8usize)
    v.push(b)
    let opt: Option<Vec<u8>> = Some(v)
    match opt {
        Some(xs) => xs.len().to_u64(),
        None => 0u64,
    }
}
"#;
    let (hir, check) =
        compile_source_for_target_with_edition(src, PointerWidth::W64, Edition::V05)
            .expect("source must type-check");
    let mut mir = lower_to_mir("d05_enum_secret", &hir, &check).expect("MIR lowering");
    slime_lower::verify_mir(&mut mir).expect("verify MIR");
    assert!(mir.contains_secrets);

    for fname in [
        "enum_user_bytes_drop",
        "enum_user_text_drop",
        "enum_option_vec_drop",
        "enum_result_vec_drop",
    ] {
        let f = mir.func_by_name(fname).expect(fname);
        let has_mark = f.blocks.iter().any(|bb| {
            matches!(
                &bb.terminator,
                Terminator::Call {
                    callee: Operand::FuncRef(fid),
                    ..
                } if matches!(mir.functions[fid.index()].intrinsic, Some(MirIntrinsic::SecretMarkBuf))
            )
        });
        assert!(has_mark, "{fname} must emit SecretMarkBuf inside enum variant arm");
    }

    // Check VM and Cranelift JIT agree on values.
    let mut vm = Vm::new(&mir);
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
    for (name, args, want) in [
        ("enum_user_bytes_drop", vec![Value::U32(0xa7)], Value::U64(2)),
        ("enum_user_text_drop", vec![], Value::U64(24)),
        ("enum_option_vec_drop", vec![Value::U32(0xa8)], Value::U64(1)),
        ("enum_result_vec_drop", vec![Value::U32(0xa7)], Value::U64(1)),
        ("plain_enum_control", vec![Value::U32(0xb3)], Value::U64(1)),
    ] {
        assert_eq!(vm.call_by_name(name, args.clone()).expect("vm"), want, "{name}");
        assert_eq!(jit.call_by_name(name, args).expect("jit"), want, "{name}");
    }

    let emitted = emit_module(
        &mir,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O3,
            tree_shake: false,
            ..CodegenOptions::default()
        },
    )
    .expect("emit native LLVM IR");
    let ir = emitted
        .llvm_ir
        .replace(
            "define internal ptr @__slime_alloc(",
            "declare ptr @slime_spy_alloc(i64)\ndefine internal ptr @__slime_alloc_unused(",
        )
        .replace("@__slime_alloc(", "@slime_spy_alloc(")
        .replace(
            "define internal void @__slime_free(",
            "declare void @slime_spy_free(ptr)\ndefine internal void @__slime_free_unused(",
        )
        .replace("@__slime_free(", "@slime_spy_free(");
    let c_harness = r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern uint64_t enum_user_bytes_drop(uint32_t b);
extern uint64_t enum_user_text_drop(void);
extern uint64_t enum_option_vec_drop(uint32_t b);
extern uint64_t enum_result_vec_drop(uint32_t b);
extern uint64_t plain_enum_control(uint32_t b);

typedef struct { void *ptr; size_t sz; } Rec;
static Rec recs[256];
static size_t rec_n = 0;
static int spy_mode = 0;
static int secret_frees = 0;
static int secret_leak = 0;
static int saw_plain_b3 = 0;

void __slime_trap(int32_t code) {
    fprintf(stderr, "unexpected trap %d\n", code);
    exit(code ? code : 99);
}

void *slime_spy_alloc(size_t sz) {
    void *p = malloc(sz ? sz : 1);
    if (rec_n < 256) recs[rec_n++] = (Rec){p, sz};
    return p;
}

static int has_sentinel(const uint8_t *bytes, size_t sz) {
    const char *tag = "ENUM_SECRET_SENTINEL_TXT";
    size_t tlen = strlen(tag);
    if (sz < tlen) return 0;
    for (size_t i = 0; i + tlen <= sz; i++) {
        if (memcmp(bytes + i, tag, tlen) == 0) return 1;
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
        if (has_sentinel(bytes, sz)) { secret_leak = 2; }
    } else if (spy_mode == 2) {
        for (size_t i = 0; i < sz; i++) {
            if (bytes[i] == 0xb3) { saw_plain_b3 = 1; break; }
        }
    }
    free(p);
}

int main(void) {
    spy_mode = 1;
    if (enum_user_bytes_drop(0xa7) != 2) return 1;
    if (enum_user_text_drop() != 24) return 2;
    if (enum_option_vec_drop(0xa8) != 1) return 3;
    if (enum_result_vec_drop(0xa7) != 1) return 4;
    if (secret_frees < 4) { fprintf(stderr, "too few secret frees: %d\n", secret_frees); return 5; }
    if (secret_leak != 0) { fprintf(stderr, "ENUM SECRET LEAKED: %d\n", secret_leak); return 6; }

    spy_mode = 2;
    if (plain_enum_control(0xb3) != 1) return 7;
    if (!saw_plain_b3) { fprintf(stderr, "plain enum control was wiped\n"); return 8; }

    for (size_t i = 0; i < rec_n; i++) {
        if (recs[i].ptr != NULL) { fprintf(stderr, "LEAK at alloc %zu\n", i); return 9; }
    }
    return 0;
}
"#;
    compile_and_run_c_spy("enum_secret", &ir, c_harness);
}

fn build_ref_task_failure_module(contains_secrets: bool, sentinel: u32) -> (Module, FuncId) {
    let span = Span::synthetic();
    let mut m = Module::new(if contains_secrets {
        "d05_ref_secret"
    } else {
        "d05_ref_plain"
    });
    m.contains_secrets = contains_secrets;

    let mut fail_fn = Function::new("maybe_trap", Type::U32, span);
    fail_fn.is_pub = true;
    let should_trap = fail_fn.add_param("should_trap", Type::Bool, false, span);
    let f_entry = fail_fn.add_block();
    let f_bad = fail_fn.add_block();
    let f_ok = fail_fn.add_block();
    fail_fn.block_mut(f_entry).set_term(Terminator::Branch {
        cond: Operand::copy_local(should_trap),
        then_block: f_bad,
        else_block: f_ok,
        span,
    });
    fail_fn.block_mut(f_bad).set_term(Terminator::Trap {
        code: TrapCode::Panic,
        span,
    });
    fail_fn.block_mut(f_ok).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U32(7)),
        span,
    });
    let fail_id = m.add_function(fail_fn);

    let arr_ty = Type::Array(Box::new(Type::U32), 4);
    let ref_ty = Type::Ref {
        mutable: true,
        inner: Box::new(arr_ty.clone()),
    };
    let mut worker = Function::new("worker_alloc", Type::U32, span);
    worker.is_pub = true;
    let flag = worker.add_param("flag", Type::U32, false, span);
    let ptr_l = worker.add_local("buf", ref_ty, true, span);
    let idx_l = worker.add_local("idx", Type::U32, false, span);
    let cond_l = worker.add_local("cond", Type::Bool, false, span);
    let res_l = worker.add_local("res", Type::U32, false, span);
    let entry = worker.add_block();
    let after = worker.add_block();
    worker.block_mut(entry).push(Statement::Assign {
        place: Place::local(ptr_l),
        rvalue: Rvalue::Alloc {
            ty: arr_ty,
            count: Operand::Const(ConstValue::U32(1)),
        },
        span,
    });
    for i in 0u32..4 {
        worker.block_mut(entry).push(Statement::Assign {
            place: Place::local(idx_l),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(i))),
            span,
        });
        worker.block_mut(entry).push(Statement::Assign {
            place: Place::local(ptr_l).deref().index(idx_l),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(sentinel))),
            span,
        });
    }
    worker.block_mut(entry).push(Statement::Assign {
        place: Place::local(cond_l),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Ne,
            lhs: Operand::copy_local(flag),
            rhs: Operand::Const(ConstValue::U32(0)),
        },
        span,
    });
    worker.block_mut(entry).set_term(Terminator::Call {
        callee: Operand::FuncRef(fail_id),
        args: vec![Operand::copy_local(cond_l)],
        dst: Some(Place::local(res_l)),
        next: after,
        span,
    });
    worker.block_mut(after).push(Statement::Drop {
        place: Place::local(ptr_l),
        span,
    });
    worker.block_mut(after).set_term(Terminator::Return {
        value: Operand::copy_local(res_l),
        span,
    });
    let worker_id = m.add_function(worker);

    let mut spawn = Function::new("__spawn_stub", Type::U64, span);
    spawn.add_param("scope", Type::U64, false, span);
    spawn.add_param("arg", Type::U64, false, span);
    spawn.intrinsic = Some(MirIntrinsic::TaskSpawn {
        task_fn: worker_id,
        on_cancel: None,
        discard: None,
    });
    m.add_function(spawn);

    slime_mir::verify_module(&m).expect("verify worker MIR");
    (m, worker_id)
}

#[test]
fn task_failure_wipes_ref_alloc_before_free_with_plain_control() {
    let (sec_mod, sec_wid) = build_ref_task_failure_module(true, 0xa9a9_a9a9);
    let sec_ir = emit_module(
        &sec_mod,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O3,
            tree_shake: false,
            ..CodegenOptions::default()
        },
    )
    .expect("emit secret worker IR");
    let worker_chunk = sec_ir
        .llvm_ir
        .split(&format!("define internal i32 @__slime.worker.{}(", sec_wid.0))
        .nth(1)
        .unwrap_or_else(|| panic!("specialized worker function missing:\n{}", sec_ir.llvm_ir));
    let cleanup = worker_chunk
        .split("\nworker_cleanup")
        .nth(1)
        .expect("worker_cleanup block");
    let cleanup_body = cleanup.split("\nworker_continue").next().unwrap_or(cleanup);
    assert!(
        cleanup_body.contains("llvm.memset.p0.p0.i64") && cleanup_body.contains("i1 true"),
        "worker_cleanup must volatile-zero Type::Ref allocation before __slime_free:\n{cleanup_body}"
    );

    let (plain_mod, plain_wid) = build_ref_task_failure_module(false, 0xb4b4_b4b4);
    let plain_ir = emit_module(
        &plain_mod,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O3,
            tree_shake: false,
            ..CodegenOptions::default()
        },
    )
    .expect("emit plain worker IR");

    let run_spy = |tag: &str, ir: &str, wid: FuncId, expect_wiped: bool, sentinel_byte: u8| {
        let patched = ir
            .replace(
                "define internal ptr @__slime_alloc(",
                "declare ptr @slime_spy_alloc(i64)\ndefine internal ptr @__slime_alloc_unused(",
            )
            .replace("@__slime_alloc(", "@slime_spy_alloc(")
            .replace(
                "define internal void @__slime_free(",
                "declare void @slime_spy_free(ptr)\ndefine internal void @__slime_free_unused(",
            )
            .replace("@__slime_free(", "@slime_spy_free(")
            .replace(
                &format!("define internal i32 @__slime.worker.{}(", wid.0),
                "define i32 @slime_test_worker(",
            )
            .replace(
                &format!("@__slime.worker.{}(", wid.0),
                "@slime_test_worker(",
            );
        let c_harness = format!(
            r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

extern uint32_t slime_test_worker(uint32_t flag, int32_t *failed);

typedef struct {{ void *ptr; size_t sz; }} Rec;
static Rec recs[16];
static size_t rec_n = 0;
static int saw_byte = 0;
static int frees = 0;

void __slime_trap(int32_t code) {{
    fprintf(stderr, "unexpected trap %d\n", code);
    exit(code ? code : 99);
}}
void slime_task_pool_destroy(void *p) {{ (void)p; }}
uint64_t slime_task_spawn(uint64_t (*fn)(uint64_t), uint64_t arg) {{ (void)fn; (void)arg; return 0; }}
void slime_task_set_fail(int32_t code) {{ (void)code; }}

void *slime_spy_alloc(size_t sz) {{
    void *p = malloc(sz ? sz : 1);
    if (rec_n < 16) recs[rec_n++] = (Rec){{p, sz}};
    return p;
}}

void slime_spy_free(void *p) {{
    size_t sz = 0;
    for (size_t i = 0; i < rec_n; i++) {{
        if (recs[i].ptr == p) {{ sz = recs[i].sz; recs[i].ptr = NULL; break; }}
    }}
    uint8_t *bytes = (uint8_t *)p;
    frees++;
    for (size_t i = 0; i < sz; i++) {{
        if (bytes[i] == 0x{sentinel_byte:02x}) saw_byte = 1;
    }}
    free(p);
}}

int main(void) {{
    int32_t failed = 0;
    (void)slime_test_worker(1u, &failed);
    if (failed == 0) {{ fprintf(stderr, "expected failure\n"); return 1; }}
    if (frees != 1) {{ fprintf(stderr, "expected 1 fail free, got %d\n", frees); return 2; }}
    if ({expect_wiped} && saw_byte) {{ fprintf(stderr, "failure Ref secret leaked!\n"); return 3; }}
    if (!{expect_wiped} && !saw_byte) {{ fprintf(stderr, "plain control Ref was wiped!\n"); return 4; }}

    saw_byte = 0;
    failed = 0;
    uint32_t ok = slime_test_worker(0u, &failed);
    if (failed != 0 || ok != 7u) {{ fprintf(stderr, "normal path failed: %d %u\n", failed, ok); return 5; }}
    if (frees != 2) {{ fprintf(stderr, "expected 2 total frees, got %d\n", frees); return 6; }}
    if ({expect_wiped} && saw_byte) {{ fprintf(stderr, "normal Drop Ref secret leaked!\n"); return 7; }}
    if (!{expect_wiped} && !saw_byte) {{ fprintf(stderr, "plain Drop control was wiped!\n"); return 8; }}
    return 0;
}}
"#,
            sentinel_byte = sentinel_byte,
            expect_wiped = i32::from(expect_wiped),
        );
        compile_and_run_c_spy(tag, &patched, &c_harness);
    };

    run_spy("ref_secret", &sec_ir.llvm_ir, sec_wid, true, 0xa9);
    run_spy("ref_plain", &plain_ir.llvm_ir, plain_wid, false, 0xb4);
}

#[test]
fn buffer_retain_mut_wipes_discarded_tail_slots_with_plain_control() {
    let span = Span::synthetic();
    let mut m = Module::new("d05_retain_tail");
    m.contains_secrets = true;
    let etid = m.add_table_type("u32_buf", Type::U32);
    m.table_types[etid.index()].buffer = Some(BufferLayout { narrow_bits: None });
    let tid = m.add_table("u32_buf_inst", etid);
    let tbl_ty = Type::Table(etid);
    let tbl_ref_ty = Type::Ref {
        mutable: true,
        inner: Box::new(tbl_ty.clone()),
    };

    let mut mark_fn = Function::new("__slime_secret_mark_buf_0", Type::Unit, span);
    mark_fn.is_no_alloc = true;
    mark_fn.add_param("buf", tbl_ref_ty, true, span);
    mark_fn.intrinsic = Some(MirIntrinsic::SecretMarkBuf);
    let mark_id = m.add_function(mark_fn);

    let ext_id = ExternFnId(0);
    m.extern_fns.push(ExternFnDef {
        id: ext_id,
        symbol: "spy_check_tail".into(),
        library: None,
        params: vec![Type::U32],
        param_is_mut_ptr: vec![false],
        ret: Type::Unit,
    });
    let mut spy_stub = Function::new("spy_check_tail", Type::Unit, span);
    spy_stub.add_param("expected_len", Type::U32, false, span);
    spy_stub.extern_c = Some(ext_id);
    let spy_id = m.add_function(spy_stub);

    let mut keep_cb = Function::new("keep_even_marker", Type::Bool, span);
    keep_cb.is_no_alloc = true;
    let row = keep_cb.add_param(
        "row",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::U32),
        },
        true,
        span,
    );
    let c_entry = keep_cb.add_block();
    let v = keep_cb.add_local("v", Type::U32, false, span);
    let keep = keep_cb.add_local("keep", Type::Bool, false, span);
    keep_cb.block_mut(c_entry).push(Statement::Assign {
        place: Place::local(v),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(row).deref())),
        span,
    });
    keep_cb.block_mut(c_entry).push(Statement::Assign {
        place: Place::local(keep),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs: Operand::copy_local(v),
            rhs: Operand::Const(ConstValue::U32(0x1111_1111)),
        },
        span,
    });
    keep_cb.block_mut(c_entry).set_term(Terminator::Return {
        value: Operand::copy_local(keep),
        span,
    });
    let cb_id = m.add_function(keep_cb);

    let mut make_run = |name: &str, mark_secret: bool| {
        let mut f = Function::new(name, Type::U32, span);
        f.is_pub = true;
        let sentinel = f.add_param("sentinel", Type::U32, false, span);
        let t = f.add_local("t", tbl_ty.clone(), true, span);
        let tref = f.add_local(
            "tref",
            Type::Ref {
                mutable: true,
                inner: Box::new(tbl_ty.clone()),
            },
            true,
            span,
        );
        let h_tmp = f.add_local("h", Type::Handle(tid), false, span);
        let out_len = f.add_local("out_len", Type::U32, false, span);
        let mut cur = f.add_block();
        f.block_mut(cur).push(Statement::Assign {
            place: Place::local(t),
            rvalue: Rvalue::TableNew {
                table_id: tid,
                capacity: Operand::Const(ConstValue::U32(8)),
            },
            span,
        });
        if mark_secret {
            f.block_mut(cur).push(Statement::Assign {
                place: Place::local(tref),
                rvalue: Rvalue::Borrow {
                    mutable: true,
                    place: Place::local(t),
                },
                span,
            });
            let next = f.add_block();
            f.block_mut(cur).set_term(Terminator::Call {
                callee: Operand::FuncRef(mark_id),
                args: vec![Operand::move_local(tref)],
                dst: None,
                next,
                span,
            });
            cur = next;
        }
        // Push 2 kept values (0x11111111) interleaved with 6 sentinel values.
        for val in [
            Some(0x1111_1111u32),
            None,
            None,
            Some(0x1111_1111u32),
            None,
            None,
            None,
            None,
        ] {
            let op = match val {
                Some(c) => Operand::Const(ConstValue::U32(c)),
                None => Operand::copy_local(sentinel),
            };
            f.block_mut(cur).push(Statement::Assign {
                place: Place::local(h_tmp),
                rvalue: Rvalue::TableInsert {
                    table: Place::local(t),
                    value: op,
                },
                span,
            });
        }
        f.block_mut(cur).push(Statement::TableRetainMut {
            table: Place::local(t),
            callback: cb_id,
            extra_args: Vec::new(),
            span,
        });
        f.block_mut(cur).push(Statement::Assign {
            place: Place::local(out_len),
            rvalue: Rvalue::TableLen {
                table: Place::local(t),
            },
            span,
        });
        let after_spy = f.add_block();
        f.block_mut(cur).set_term(Terminator::Call {
            callee: Operand::FuncRef(spy_id),
            args: vec![Operand::copy_local(out_len)],
            dst: None,
            next: after_spy,
            span,
        });
        f.block_mut(after_spy).push(Statement::Drop {
            place: Place::local(t),
            span,
        });
        f.block_mut(after_spy).set_term(Terminator::Return {
            value: Operand::copy_local(out_len),
            span,
        });
        m.add_function(f)
    };
    make_run("run_secret_retain", true);
    make_run("run_plain_retain", false);

    slime_mir::verify_module(&m).expect("verify retain MIR");
    let emitted = emit_module(
        &m,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O3,
            tree_shake: false,
            ..CodegenOptions::default()
        },
    )
    .expect("emit retain LLVM IR");
    assert!(
        emitted.llvm_ir.contains("bret_wipe"),
        "emit_buffer_retain_mut must call @__slime_secret_buf_wipe for discarded tail slots"
    );

    let ir = emitted
        .llvm_ir
        .replace(
            "define internal ptr @__slime_alloc(",
            "declare ptr @slime_spy_alloc(i64)\ndefine internal ptr @__slime_alloc_unused(",
        )
        .replace("@__slime_alloc(", "@slime_spy_alloc(")
        .replace(
            "define internal void @__slime_free(",
            "declare void @slime_spy_free(ptr)\ndefine internal void @__slime_free_unused(",
        )
        .replace("@__slime_free(", "@slime_spy_free(");
    let c_harness = r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

extern uint32_t run_secret_retain(uint32_t sentinel);
extern uint32_t run_plain_retain(uint32_t sentinel);

static uint32_t *last_buf = NULL;
static size_t last_sz = 0;
static int spy_mode = 0;
static int failed = 0;

void *slime_spy_alloc(size_t sz) {
    void *p = malloc(sz ? sz : 1);
    last_buf = (uint32_t *)p;
    last_sz = sz;
    return p;
}

void slime_spy_free(void *p) {
    if (p == last_buf) { last_buf = NULL; last_sz = 0; }
    free(p);
}

void spy_check_tail(uint32_t len) {
    if (!last_buf || last_sz < 8 * sizeof(uint32_t) || len != 2u) { failed = 1; return; }
    if (last_buf[0] != 0x11111111u || last_buf[1] != 0x11111111u) { failed = 2; return; }
    if (spy_mode == 1) {
        for (size_t i = 2; i < 8; i++) {
            if (last_buf[i] != 0u) {
                fprintf(stderr, "RETAIN TAIL SECRET LEAK at [%zu]=0x%08x\n", i, last_buf[i]);
                failed = 3;
                return;
            }
        }
    } else if (spy_mode == 2) {
        int saw_plain = 0;
        for (size_t i = 2; i < 8; i++) {
            if (last_buf[i] == 0xb5b5b5b5u) saw_plain = 1;
        }
        if (!saw_plain) {
            fprintf(stderr, "plain retain control tail was wiped!\n");
            failed = 4;
        }
    }
}

int main(void) {
    spy_mode = 1;
    if (run_secret_retain(0xa5a5a5a5u) != 2u || failed != 0) return 10 + failed;
    spy_mode = 2;
    if (run_plain_retain(0xb5b5b5b5u) != 2u || failed != 0) return 20 + failed;
    return 0;
}
"#;
    compile_and_run_c_spy("retain_tail", &ir, c_harness);
}
