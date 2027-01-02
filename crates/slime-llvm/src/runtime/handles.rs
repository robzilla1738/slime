//! An instance owns the registry, never a caller address. The only operation
//! under the native lock is checking and moving a slot, never user code.
//! Wasm tasks run inline and cannot suspend during this exchange.
use std::fmt::Write;

use slime_mir::{Function, HandleOp, Module, Type};

use crate::emit::{llvm_type_size_align, Target};

/// Nodes store a next pointer at 0, key at 8, type/size at 16, Option at 24.
/// Lookup returns the link pointing at the node so retirement can unlink it.
pub(crate) fn emit_registry(out: &mut String, target: Target) {
    if target == Target::Native {
        out.push_str("@__slime_handle_lock = internal global i32 0, align 4\n");
    }
    out.push_str(
        r#"
@__slime_last_handle = internal global i64 0, align 8
@__slime_handles = internal global [256 x ptr] zeroinitializer, align 8

define internal ptr @__slime_handle_link(i64 %key, i64 %signature) nounwind {
entry:
  %bucket = and i64 %key, 255
  %head = getelementptr [256 x ptr], ptr @__slime_handles, i32 0, i64 %bucket
  br label %walk
walk:
  %link = phi ptr [ %head, %entry ], [ %node, %read ]
  %node = load ptr, ptr %link
  %end = icmp eq ptr %node, null
  br i1 %end, label %missing, label %read
read:
  %address = getelementptr i8, ptr %node, i64 8
  %candidate = load i64, ptr %address, align 8
  %found = icmp eq i64 %candidate, %key
  br i1 %found, label %check, label %walk
check:
  %meta = getelementptr i8, ptr %node, i64 16
  %stored = load i64, ptr %meta, align 8
  %matches = icmp eq i64 %stored, %signature
  %result = select i1 %matches, ptr %link, ptr null
  ret ptr %result
missing:
  ret ptr null
}
"#,
    );
}

pub(crate) fn emit_exchange(
    out: &mut String,
    module: &Module,
    function: &Function,
    target: Target,
    op: HandleOp,
    tag: u32,
) {
    let Type::Ref { inner, .. } = &function.locals[1].ty else {
        unreachable!("verified handle slot");
    };
    let (size, _) = llvm_type_size_align(module, inner, target);
    let signature = (u64::from(tag) << 32) | u64::from(size);
    let expected = u8::from(op.deposits());
    let _ = writeln!(out, "  %variant = load i32, ptr %p1, align 1");
    let _ = writeln!(out, "  %ready = icmp eq i32 %variant, {expected}");
    out.push_str("  br i1 %ready, label %acquire, label %refuse\nrefuse:\n  ret i64 0\nacquire:\n");
    if target == Target::Native {
        out.push_str(
            "  %pair = cmpxchg ptr @__slime_handle_lock, i32 0, i32 1 acquire monotonic, align 4
  %held = extractvalue { i32, i1 } %pair, 1
  br i1 %held, label %lookup, label %acquire
lookup:
",
        );
    }
    if op == HandleOp::Publish {
        let bytes = u64::from(size) + 24;
        let _ = writeln!(
            out,
            "  %last = load i64, ptr @__slime_last_handle, align 8
  %key = add i64 %last, 1
  %exhausted = icmp eq i64 %key, 0
  br i1 %exhausted, label %failed, label %allocate
allocate:
  %node = call ptr @__slime_try_alloc(i64 {bytes})
  %oom = icmp eq ptr %node, null
  br i1 %oom, label %failed, label %insert
insert:
  store i64 %key, ptr @__slime_last_handle, align 8
  %bucket = and i64 %key, 255
  %head = getelementptr [256 x ptr], ptr @__slime_handles, i32 0, i64 %bucket
  %first = load ptr, ptr %head
  store ptr %first, ptr %node
  %address = getelementptr i8, ptr %node, i64 8
  store i64 %key, ptr %address, align 8
  %meta = getelementptr i8, ptr %node, i64 16
  store i64 {signature}, ptr %meta, align 8
  store ptr %node, ptr %head
  %cell = getelementptr i8, ptr %node, i64 24
  br label %transfer"
        );
    } else {
        let occupied = 1 - expected;
        let _ = writeln!(
            out,
            "  %link = call ptr @__slime_handle_link(i64 %p0, i64 {signature})
  %missing = icmp eq ptr %link, null
  br i1 %missing, label %failed, label %inspect
inspect:
  %node = load ptr, ptr %link
  %cell = getelementptr i8, ptr %node, i64 24
  %state = load i32, ptr %cell, align 8
  %available = icmp eq i32 %state, {occupied}
  br i1 %available, label %transfer, label %failed"
        );
    }
    let (source, dest) = if op.deposits() {
        ("%p1", "%cell")
    } else {
        ("%cell", "%p1")
    };
    let _ = writeln!(
        out,
        "transfer:
  call void @llvm.memcpy.p0.p0.i64(ptr {dest}, ptr {source}, i64 {size}, i1 false)
  call void @llvm.memset.p0.p0.i64(ptr {source}, i8 0, i64 {size}, i1 false)"
    );
    if op == HandleOp::Retire {
        out.push_str(
            "  %next = load ptr, ptr %node
  store ptr %next, ptr %link
  call void @__slime_free(ptr %node)
",
        );
    }
    let answer = if op == HandleOp::Publish { "%key" } else { "1" };
    let _ = writeln!(
        out,
        "  br label %release
failed:
  br label %release
release:
  %answer = phi i64 [ {answer}, %transfer ], [ 0, %failed ]"
    );
    if target == Target::Native {
        out.push_str("  store atomic i32 0, ptr @__slime_handle_lock release, align 4\n");
    }
    out.push_str("  ret i64 %answer\n");
}
