use super::super::*;

// Only programs that observe their own heap pay for event tracking. Both
// trapping and fallible allocation paths count successes, including free-list
// reuse. Do not count a second event for growing the backing memory.
const WASM_COUNT: &str = "  %old_count = load i64, ptr @__slime_heap_events, align 8
  %new_count = add i64 %old_count, 1
  store i64 %new_count, ptr @__slime_heap_events, align 8";

#[derive(Clone, Copy, Default)]
pub(crate) struct HeapObservers {
    pub events: bool,
    pub bytes: bool,
}

pub(crate) fn emit_allocator(out: &mut String, target: Target, observers: HeapObservers) {
    match target {
        Target::Wasm32 => {
            let mut count = String::new();
            if observers.events {
                count.push_str(WASM_COUNT);
            }
            if observers.bytes {
                count.push_str("\n  %previous_bytes = load i64, ptr @__slime_heap_bytes, align 8
  %total_bytes = add i64 %previous_bytes, %bytes
  store i64 %total_bytes, ptr @__slime_heap_bytes, align 8");
            }
            // All heap users share one cursor. Compute the exclusive end in i64
            // so the final wasm32 page and alignment padding cannot wrap.
            let _ = writeln!(out, r#"
declare i32 @llvm.wasm.memory.size.i32(i32)
declare i32 @llvm.wasm.memory.grow.i32(i32, i32)
@__heap_base = external global i8
@__slime_heap_ptr = internal global i64 0, align 8

define ptr @__slime_bump_alloc(i32 %size, i32 %align) nounwind "wasm-export-name"="__slime_bump_alloc" {{
  %n = zext i32 %size to i64
  %p = call ptr @__slime_alloc_aligned(i64 %n, i32 %align)
  ret ptr %p
}}

define internal ptr @__slime_alloc_aligned(i64 %bytes, i32 %align) nounwind #0 {{
entry:
  %mask32 = sub i32 %align, 1
  %extra = and i32 %align, %mask32
  %notpow2 = icmp ne i32 %extra, 0
  %zeroalign = icmp eq i32 %align, 0
  %invalid = or i1 %notpow2, %zeroalign
  br i1 %invalid, label %badalign, label %check
badalign:
  call void @__slime_trap(i32 {alignment})
  unreachable
check:
  %too_big = icmp ugt i64 %bytes, 4294967295
  br i1 %too_big, label %oom, label %reserve
reserve:
  %cursor = load i64, ptr @__slime_heap_ptr, align 8
  %uninit = icmp eq i64 %cursor, 0
  %base32 = ptrtoint ptr @__heap_base to i32
  %base = zext i32 %base32 to i64
  %cur = select i1 %uninit, i64 %base, i64 %cursor
  %mask = zext i32 %mask32 to i64
  %inv = xor i64 %mask, -1
  %padded = add i64 %cur, %mask
  %start = and i64 %padded, %inv
  %empty = icmp eq i64 %bytes, 0
  %len = select i1 %empty, i64 1, i64 %bytes
  %end = add i64 %start, %len
  %overflow = icmp ugt i64 %end, 4294967296
  br i1 %overflow, label %oom, label %capacity
capacity:
  %rounded = add i64 %end, 65535
  %required64 = lshr i64 %rounded, 16
  %required = trunc i64 %required64 to i32
  %pages = call i32 @llvm.wasm.memory.size.i32(i32 0)
  %need_grow = icmp ugt i32 %required, %pages
  br i1 %need_grow, label %grow, label %commit
grow:
  %delta = sub i32 %required, %pages
  %old = call i32 @llvm.wasm.memory.grow.i32(i32 0, i32 %delta)
  %failed = icmp eq i32 %old, -1
  br i1 %failed, label %oom, label %commit
commit:
  store i64 %end, ptr @__slime_heap_ptr, align 8
  %ret = inttoptr i64 %start to ptr
  ret ptr %ret
oom:
  call void @__slime_trap(i32 {oom})
  unreachable
}}

define internal ptr @__slime_try_alloc_aligned(i64 %bytes, i32 %align) nounwind #0 {{
entry:
  %mask32 = sub i32 %align, 1
  %extra = and i32 %align, %mask32
  %notpow2 = icmp ne i32 %extra, 0
  %zeroalign = icmp eq i32 %align, 0
  %invalid = or i1 %notpow2, %zeroalign
  br i1 %invalid, label %fail, label %check
check:
  %too_big = icmp ugt i64 %bytes, 4294967295
  br i1 %too_big, label %fail, label %reserve
reserve:
  %cursor = load i64, ptr @__slime_heap_ptr, align 8
  %uninit = icmp eq i64 %cursor, 0
  %base32 = ptrtoint ptr @__heap_base to i32
  %base = zext i32 %base32 to i64
  %cur = select i1 %uninit, i64 %base, i64 %cursor
  %mask = zext i32 %mask32 to i64
  %inv = xor i64 %mask, -1
  %padded = add i64 %cur, %mask
  %start = and i64 %padded, %inv
  %empty = icmp eq i64 %bytes, 0
  %len = select i1 %empty, i64 1, i64 %bytes
  %end = add i64 %start, %len
  %overflow = icmp ugt i64 %end, 4294967296
  br i1 %overflow, label %fail, label %capacity
capacity:
  %rounded = add i64 %end, 65535
  %required64 = lshr i64 %rounded, 16
  %required = trunc i64 %required64 to i32
  %pages = call i32 @llvm.wasm.memory.size.i32(i32 0)
  %need_grow = icmp ugt i32 %required, %pages
  br i1 %need_grow, label %grow, label %commit
grow:
  %delta = sub i32 %required, %pages
  %old = call i32 @llvm.wasm.memory.grow.i32(i32 0, i32 %delta)
  %failed = icmp eq i32 %old, -1
  br i1 %failed, label %fail, label %commit
commit:
  store i64 %end, ptr @__slime_heap_ptr, align 8
  %ret = inttoptr i64 %start to ptr
  ret ptr %ret
fail:
  ret ptr null
}}

"#, alignment = TrapCode::Alignment as u32, oom = TrapCode::OutOfMemory as u32);
            out.push_str(
                &crate::runtime_embeds::gunzip_str(crate::runtime_embeds::blobs::WASM_HEAP_IR_GZ)
                    .replace("COUNT_HEAP", &count)
                    .replace("OOM_CODE", &(TrapCode::OutOfMemory as u32).to_string()),
            );
            let _ = writeln!(out, r#"
define internal ptr @__slime_try_alloc(i64 %bytes) nounwind #0 {{
entry:
  %too_big = icmp ugt i64 %bytes, 4294967295
  br i1 %too_big, label %fail, label %round
round:
  %small = icmp ult i64 %bytes, 8
  %payload = select i1 %small, i64 8, i64 %bytes
  %padded = add i64 %payload, 15
  %aligned = and i64 %padded, -8
  %oversize = icmp ugt i64 %aligned, 4294967295
  br i1 %oversize, label %fail, label %search
search:
  %need = trunc i64 %aligned to i32
  br label %scan
scan:
  %link = phi ptr [ @__slime_free_head, %search ], [ %block, %size ]
  %block = load ptr, ptr %link, align 4
  %empty = icmp eq ptr %block, null
  br i1 %empty, label %grow, label %size
size:
  %size_ptr = getelementptr %slime.Block, ptr %block, i32 0, i32 1
  %capacity = load i32, ptr %size_ptr, align 4
  %fits = icmp uge i32 %capacity, %need
  br i1 %fits, label %reuse, label %scan
reuse:
  %after = load ptr, ptr %block, align 4
  %spare = sub i32 %capacity, %need
  %split = icmp uge i32 %spare, 16
  br i1 %split, label %divide, label %whole
divide:
  %tail = getelementptr i8, ptr %block, i32 %need
  %tail_size = getelementptr %slime.Block, ptr %tail, i32 0, i32 1
  store i32 %spare, ptr %tail_size, align 4
  store ptr %after, ptr %tail, align 4
  store ptr %tail, ptr %link, align 4
  br label %finish
whole:
  store ptr %after, ptr %link, align 4
  br label %finish
grow:
  %fresh = call ptr @__slime_try_alloc_aligned(i64 %aligned, i32 8)
  %null = icmp eq ptr %fresh, null
  br i1 %null, label %fail, label %finish
finish:
  %base = phi ptr [ %fresh, %grow ], [ %block, %whole ], [ %block, %divide ]
  %length = phi i32 [ %need, %grow ], [ %capacity, %whole ], [ %need, %divide ]
  %header = getelementptr %slime.Block, ptr %base, i32 0, i32 1
  store i32 %length, ptr %header, align 4
  %data = getelementptr %slime.Block, ptr %base, i32 1
{count}
  ret ptr %data
fail:
  ret ptr null
}}
"#);
        }
        Target::Native => {
            emit_native_allocator(out, false, observers);
            emit_native_try_alloc(out, observers);
        }
    }
}

fn emit_native_try_alloc(out: &mut String, observers: HeapObservers) {
    let _ = writeln!(out, "define internal ptr @__slime_try_alloc(i64 %bytes) nounwind #0 {{");
    let _ = writeln!(out, "  %too_big = icmp ugt i64 %bytes, 9223372036854775807");
    let _ = writeln!(out, "  br i1 %too_big, label %fail, label %ok");
    let _ = writeln!(out, "fail:");
    let _ = writeln!(out, "  ret ptr null");
    let _ = writeln!(out, "ok:");
    let _ = writeln!(out, "  %sz_is_z = icmp eq i64 %bytes, 0");
    let _ = writeln!(out, "  %sz = select i1 %sz_is_z, i64 8, i64 %bytes");
    let _ = writeln!(out, "  %p = call ptr @malloc(i64 %sz)");
    if observers.events {
        out.push_str("  %success = icmp ne ptr %p, null\n");
        out.push_str("  %increment = zext i1 %success to i64\n");
        out.push_str("  %prev = atomicrmw add ptr @__slime_heap_events, i64 %increment monotonic, align 8\n");
    }
    if observers.bytes {
        out.push_str("  %failed = icmp eq ptr %p, null\n");
        out.push_str("  %requested = select i1 %failed, i64 0, i64 %bytes\n");
        emit_bytes_increment(out, "%requested");
    }
    let _ = writeln!(out, "  ret ptr %p");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
}

fn emit_bytes_increment(out: &mut String, amount: &str) {
    out.push_str("  %previous_bytes = load i64, ptr @__slime_heap_bytes, align 8\n");
    let _ = writeln!(out, "  %total_bytes = add i64 %previous_bytes, {amount}");
    out.push_str("  store i64 %total_bytes, ptr @__slime_heap_bytes, align 8\n");
}

pub(crate) fn emit_native_allocator(out: &mut String, record: bool, observers: HeapObservers) {
    let _ = writeln!(out, "declare ptr @malloc(i64)");
    let _ = writeln!(out, "declare void @free(ptr)");
    if record {
        out.push_str("@slime_record_heap_active = external global i8\n");
        out.push_str("declare void @slime_runtime_record_alloc(ptr, i64)\n");
        out.push_str("declare void @slime_runtime_record_free_release(ptr)\n");
    }
    let attrs = "nounwind #0";
    let _ = writeln!(out, "define internal ptr @__slime_alloc(i64 %bytes) {attrs} {{");
    let _ = writeln!(out, "  %too_big = icmp ugt i64 %bytes, 9223372036854775807");
    let _ = writeln!(out, "  br i1 %too_big, label %oom, label %try_m");
    let _ = writeln!(out, "try_m:");
    let _ = writeln!(out, "  %sz_is_z = icmp eq i64 %bytes, 0");
    let _ = writeln!(out, "  %sz = select i1 %sz_is_z, i64 8, i64 %bytes");
    let _ = writeln!(out, "  %p = call ptr @malloc(i64 %sz)");
    let _ = writeln!(out, "  %null = icmp eq ptr %p, null");
    let _ = writeln!(out, "  br i1 %null, label %oom, label %ok");
    let _ = writeln!(out, "ok:");
    if observers.events {
        out.push_str("  %prev = atomicrmw add ptr @__slime_heap_events, i64 1 monotonic, align 8\n");
    }
    if observers.bytes {
        emit_bytes_increment(out, "%bytes");
    }
    if record {
        out.push_str("  %ra = load atomic i8, ptr @slime_record_heap_active monotonic, align 1\n");
        out.push_str("  %rn = icmp ne i8 %ra, 0\n");
        out.push_str("  br i1 %rn, label %rec_alloc, label %done\n");
        out.push_str("rec_alloc:\n");
        out.push_str("  call void @slime_runtime_record_alloc(ptr %p, i64 %bytes)\n");
        out.push_str("  br label %done\n");
        out.push_str("done:\n");
    }
    let _ = writeln!(out, "  ret ptr %p");
    let _ = writeln!(out, "oom:");
    let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::OutOfMemory as u32);
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "define internal void @__slime_free(ptr %p) {attrs} {{");
    let _ = writeln!(out, "  %null = icmp eq ptr %p, null");
    let _ = writeln!(out, "  br i1 %null, label %done, label %do_free");
    let _ = writeln!(out, "do_free:");
    if record {
        out.push_str("  %ra = load atomic i8, ptr @slime_record_heap_active monotonic, align 1\n");
        out.push_str("  %rn = icmp ne i8 %ra, 0\n");
        out.push_str("  br i1 %rn, label %rec_free, label %call_free\n");
        out.push_str("rec_free:\n");
        out.push_str("  call void @slime_runtime_record_free_release(ptr %p)\n");
        out.push_str("  br label %done\n");
        out.push_str("call_free:\n");
    }
    let _ = writeln!(out, "  call void @free(ptr %p)");
    let _ = writeln!(out, "  br label %done");
    let _ = writeln!(out, "done:");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
}

pub(crate) fn emit_wasm32_libc_shims(out: &mut String) {
    let _ = writeln!(
        out,
        "define weak ptr @memset(ptr %dst, i32 %val, i32 %len) nounwind nobuiltin \"no-builtins\" {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %vb = trunc i32 %val to i8");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "loop:");
    let _ = writeln!(out, "  %i = phi i32 [ 0, %entry ], [ %ni, %body ]");
    let _ = writeln!(out, "  %done = icmp uge i32 %i, %len");
    let _ = writeln!(out, "  br i1 %done, label %exit, label %body");
    let _ = writeln!(out, "body:");
    let _ = writeln!(out, "  %dp = getelementptr i8, ptr %dst, i32 %i");
    let _ = writeln!(out, "  store i8 %vb, ptr %dp");
    let _ = writeln!(out, "  %ni = add nuw i32 %i, 1");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "exit:");
    let _ = writeln!(out, "  ret ptr %dst");
    let _ = writeln!(out, "}}");

    let _ = writeln!(
        out,
        "define weak ptr @memcpy(ptr %dst, ptr %src, i32 %len) nounwind nobuiltin \"no-builtins\" {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "loop:");
    let _ = writeln!(out, "  %i = phi i32 [ 0, %entry ], [ %ni, %body ]");
    let _ = writeln!(out, "  %done = icmp uge i32 %i, %len");
    let _ = writeln!(out, "  br i1 %done, label %exit, label %body");
    let _ = writeln!(out, "body:");
    let _ = writeln!(out, "  %sp = getelementptr i8, ptr %src, i32 %i");
    let _ = writeln!(out, "  %b = load i8, ptr %sp");
    let _ = writeln!(out, "  %dp = getelementptr i8, ptr %dst, i32 %i");
    let _ = writeln!(out, "  store i8 %b, ptr %dp");
    let _ = writeln!(out, "  %ni = add nuw i32 %i, 1");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "exit:");
    let _ = writeln!(out, "  ret ptr %dst");
    let _ = writeln!(out, "}}");

    let _ = writeln!(
        out,
        "define weak ptr @memmove(ptr %dst, ptr %src, i32 %len) nounwind nobuiltin \"no-builtins\" {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %di = ptrtoint ptr %dst to i32");
    let _ = writeln!(out, "  %si = ptrtoint ptr %src to i32");
    let _ = writeln!(out, "  %fwd = icmp ule i32 %di, %si");
    let _ = writeln!(out, "  br i1 %fwd, label %fwd_loop, label %bwd_loop");
    let _ = writeln!(out, "fwd_loop:");
    let _ = writeln!(out, "  %i = phi i32 [ 0, %entry ], [ %ni, %fwd_body ]");
    let _ = writeln!(out, "  %fdone = icmp uge i32 %i, %len");
    let _ = writeln!(out, "  br i1 %fdone, label %exit, label %fwd_body");
    let _ = writeln!(out, "fwd_body:");
    let _ = writeln!(out, "  %fsp = getelementptr i8, ptr %src, i32 %i");
    let _ = writeln!(out, "  %fb = load i8, ptr %fsp");
    let _ = writeln!(out, "  %fdp = getelementptr i8, ptr %dst, i32 %i");
    let _ = writeln!(out, "  store i8 %fb, ptr %fdp");
    let _ = writeln!(out, "  %ni = add nuw i32 %i, 1");
    let _ = writeln!(out, "  br label %fwd_loop");
    let _ = writeln!(out, "bwd_loop:");
    let _ = writeln!(out, "  %rem = phi i32 [ %len, %entry ], [ %nrem, %bwd_body ]");
    let _ = writeln!(out, "  %bdone = icmp eq i32 %rem, 0");
    let _ = writeln!(out, "  br i1 %bdone, label %exit, label %bwd_body");
    let _ = writeln!(out, "bwd_body:");
    let _ = writeln!(out, "  %nrem = sub i32 %rem, 1");
    let _ = writeln!(out, "  %bsp = getelementptr i8, ptr %src, i32 %nrem");
    let _ = writeln!(out, "  %bb = load i8, ptr %bsp");
    let _ = writeln!(out, "  %bdp = getelementptr i8, ptr %dst, i32 %nrem");
    let _ = writeln!(out, "  store i8 %bb, ptr %bdp");
    let _ = writeln!(out, "  br label %bwd_loop");
    let _ = writeln!(out, "exit:");
    let _ = writeln!(out, "  ret ptr %dst");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
}
