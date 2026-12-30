//! A buffer uses the first four fields of the owned storage header. Unlike a
//! generational table it has no slot, free-list or row indirection allocations.
//! Dense indices never escape to source code as public handles.
use super::super::*;

pub(crate) fn emit(out: &mut String, m: &Module, id: u32, target: Target, bits: Option<u32>) {
    let ty = &m.table_types[id as usize].elem_ty;
    let bits = bits.filter(|_| target == Target::Native);
    let row = llvm_type(m, ty);
    let stored = storage_type(m, ty, bits);
    let raw_size = storage_layout(m, ty, target, bits).0;
    let is_zst = raw_size == 0;
    let size = raw_size;
    let (pack, value, unpack) = if stored == row {
        (String::new(), "%val", "ret ".to_owned() + &row + " %v")
    } else {
        let extend = if ty == &Type::I32 { "sext" } else { "zext" };
        (
            format!("%packed = trunc {row} %val to {stored}"),
            "%packed",
            format!("%wide = {extend} {stored} %v to {row}\n  ret {row} %wide"),
        )
    };
    if is_zst {
        let _ = writeln!(
            out,
            r#"
define internal %slime.Table @__slime_tbl{id}_new(i32 %tid, i32 %cap) nounwind #0 {{
entry:
  %t0 = insertvalue %slime.Table zeroinitializer, ptr null, 0
  %t1 = insertvalue %slime.Table %t0, i32 %cap, 2
  %t2 = insertvalue %slime.Table %t1, i32 %tid, 3
  ret %slime.Table %t2
}}

define internal i1 @__slime_tbl{id}_try_reserve(ptr %t, i32 %add) nounwind #0 {{
entry:
  %lp = getelementptr %slime.Table, ptr %t, i32 0, i32 1
  %cp = getelementptr %slime.Table, ptr %t, i32 0, i32 2
  %len = load i32, ptr %lp
  %cap = load i32, ptr %cp
  %needed = add i32 %len, %add
  %overflow = icmp ult i32 %needed, %len
  br i1 %overflow, label %fail, label %check
fail:
  ret i1 false
check:
  %full = icmp ugt i32 %needed, %cap
  br i1 %full, label %grow, label %ok
grow:
  store i32 %needed, ptr %cp
  br label %ok
ok:
  ret i1 true
}}

define internal void @__slime_tbl{id}_reserve(ptr %t, i32 %add) nounwind #0 {{
entry:
  %ok = call i1 @__slime_tbl{id}_try_reserve(ptr %t, i32 %add)
  br i1 %ok, label %done, label %fail
fail:
  call void @__slime_trap(i32 {overflow})
  unreachable
done:
  ret void
}}

define internal void @__slime_tbl{id}_write_at(ptr %t, i32 %idx, {row} %val) nounwind #0 {{
entry:
  ret void
}}

define internal {row} @__slime_tbl{id}_read_at(ptr %t, i32 %idx) nounwind #0 {{
entry:
  ret {row} zeroinitializer
}}

define internal %slime.Handle @__slime_tbl{id}_handle_at(ptr %t, i32 %idx) nounwind #0 {{
  %tp = getelementptr %slime.Table, ptr %t, i32 0, i32 3
  %tid = load i32, ptr %tp
  %h0 = insertvalue %slime.Handle undef, i32 %tid, 0
  %h1 = insertvalue %slime.Handle %h0, i32 %idx, 1
  %h2 = insertvalue %slime.Handle %h1, i32 1, 2
  ret %slime.Handle %h2
}}

define internal %slime.Handle @__slime_tbl{id}_insert(ptr %t, {row} %val) nounwind #0 {{
  call void @__slime_tbl{id}_reserve(ptr %t, i32 1)
  %lp = getelementptr %slime.Table, ptr %t, i32 0, i32 1
  %len = load i32, ptr %lp
  %next = add i32 %len, 1
  store i32 %next, ptr %lp
  %h = call %slime.Handle @__slime_tbl{id}_handle_at(ptr %t, i32 %len)
  ret %slime.Handle %h
}}

define internal i1 @__slime_tbl{id}_remove(ptr %t, %slime.Handle %h) nounwind #0 {{
  %idx = extractvalue %slime.Handle %h, 1
  %lp = getelementptr %slime.Table, ptr %t, i32 0, i32 1
  %len = load i32, ptr %lp
  %valid = icmp ult i32 %idx, %len
  br i1 %valid, label %done, label %fail
fail:
  call void @__slime_trap(i32 {stale})
  unreachable
done:
  %last = sub i32 %len, 1
  store i32 %last, ptr %lp
  ret i1 true
}}

define internal i1 @__slime_tbl{id}_swap_remove(ptr %t, %slime.Handle %h) nounwind #0 {{
  %idx = extractvalue %slime.Handle %h, 1
  %lp = getelementptr %slime.Table, ptr %t, i32 0, i32 1
  %len = load i32, ptr %lp
  %valid = icmp ult i32 %idx, %len
  br i1 %valid, label %pop, label %fail
fail:
  call void @__slime_trap(i32 {stale})
  unreachable
pop:
  %last = sub i32 %len, 1
  store i32 %last, ptr %lp
  ret i1 true
}}
"#,
            overflow = TrapCode::IntegerOverflow as u32,
            stale = TrapCode::StaleHandle as u32
        );
        return;
    }
    let _ = writeln!(
        out,
        r#"
define internal %slime.Table @__slime_tbl{id}_new(i32 %tid, i32 %cap) nounwind #0 {{
entry:
  %empty = icmp eq i32 %cap, 0
  br i1 %empty, label %init, label %allocate
allocate:
  %n = zext i32 %cap to i64
  %np = call {{ i64, i1 }} @llvm.umul.with.overflow.i64(i64 %n, i64 {size})
  %bytes = extractvalue {{ i64, i1 }} %np, 0
  %novf = extractvalue {{ i64, i1 }} %np, 1
  br i1 %novf, label %new_oom, label %new_go
new_oom:
  call void @__slime_trap(i32 {oom})
  unreachable
new_go:
  %storage = call ptr @__slime_alloc(i64 %bytes)
  br label %init
init:
  %data = phi ptr [ null, %entry ], [ %storage, %allocate ]
  %t0 = insertvalue %slime.Table zeroinitializer, ptr %data, 0
  %t1 = insertvalue %slime.Table %t0, i32 %cap, 2
  %t2 = insertvalue %slime.Table %t1, i32 %tid, 3
  ret %slime.Table %t2
}}

define internal i1 @__slime_tbl{id}_try_reserve(ptr %t, i32 %add) nounwind #0 {{
entry:
  %lp = getelementptr %slime.Table, ptr %t, i32 0, i32 1
  %cp = getelementptr %slime.Table, ptr %t, i32 0, i32 2
  %len = load i32, ptr %lp
  %cap = load i32, ptr %cp
  %needed = add i32 %len, %add
  %overflow = icmp ult i32 %needed, %len
  br i1 %overflow, label %fail, label %check
check:
  %full = icmp ugt i32 %needed, %cap
  br i1 %full, label %grow, label %ok
grow:
  %twice = shl i32 %cap, 1
  %larger = icmp ugt i32 %twice, %needed
  %next = select i1 %larger, i32 %twice, i32 %needed
  %count = zext i32 %next to i64
  %tr_p = call {{ i64, i1 }} @llvm.umul.with.overflow.i64(i64 %count, i64 {size})
  %bytes = extractvalue {{ i64, i1 }} %tr_p, 0
  %tr_ovf = extractvalue {{ i64, i1 }} %tr_p, 1
  br i1 %tr_ovf, label %fail, label %try_go
try_go:
  %data = call ptr @__slime_try_alloc(i64 %bytes)
  %is_null = icmp eq ptr %data, null
  br i1 %is_null, label %fail, label %commit
commit:
  %old = load ptr, ptr %t
  %used = zext i32 %len to i64
  %copy = mul i64 %used, {size}
  call void @__slime_memcpy(ptr %data, ptr %old, i64 %copy)
  call void @__slime_free(ptr %old)
  store ptr %data, ptr %t
  store i32 %next, ptr %cp
  br label %ok
ok:
  ret i1 true
fail:
  ret i1 false
}}

define internal void @__slime_tbl{id}_reserve(ptr %t, i32 %add) nounwind #0 {{
  %lp = getelementptr %slime.Table, ptr %t, i32 0, i32 1
  %cp = getelementptr %slime.Table, ptr %t, i32 0, i32 2
  %len = load i32, ptr %lp
  %cap = load i32, ptr %cp
  %needed = add i32 %len, %add
  %overflow = icmp ult i32 %needed, %len
  br i1 %overflow, label %fail, label %check
fail:
  call void @__slime_trap(i32 {overflow})
  unreachable
check:
  %full = icmp ugt i32 %needed, %cap
  br i1 %full, label %grow, label %done
grow:
  %twice = shl i32 %cap, 1
  %larger = icmp ugt i32 %twice, %needed
  %next = select i1 %larger, i32 %twice, i32 %needed
  %count = zext i32 %next to i64
  %rp = call {{ i64, i1 }} @llvm.umul.with.overflow.i64(i64 %count, i64 {size})
  %bytes = extractvalue {{ i64, i1 }} %rp, 0
  %r_ovf = extractvalue {{ i64, i1 }} %rp, 1
  br i1 %r_ovf, label %res_oom, label %res_go
res_oom:
  call void @__slime_trap(i32 {oom})
  unreachable
res_go:
  %data = call ptr @__slime_alloc(i64 %bytes)
  %old = load ptr, ptr %t
  %used = zext i32 %len to i64
  %copy = mul i64 %used, {size}
  call void @__slime_memcpy(ptr %data, ptr %old, i64 %copy)
  call void @__slime_free(ptr %old)
  store ptr %data, ptr %t
  store i32 %next, ptr %cp
  br label %done
done:
  ret void
}}

define internal void @__slime_tbl{id}_write_at(ptr %t, i32 %idx, {row} %val) nounwind #0 {{
  %data = load ptr, ptr %t
  %i = zext i32 %idx to i64
  %p = getelementptr {stored}, ptr %data, i64 %i
  {pack}
  store {stored} {value}, ptr %p
  ret void
}}

define internal {row} @__slime_tbl{id}_read_at(ptr %t, i32 %idx) nounwind #0 {{
  %data = load ptr, ptr %t
  %i = zext i32 %idx to i64
  %p = getelementptr {stored}, ptr %data, i64 %i
  %v = load {stored}, ptr %p
  {unpack}
}}

define internal %slime.Handle @__slime_tbl{id}_handle_at(ptr %t, i32 %idx) nounwind #0 {{
  %tp = getelementptr %slime.Table, ptr %t, i32 0, i32 3
  %tid = load i32, ptr %tp
  %h0 = insertvalue %slime.Handle undef, i32 %tid, 0
  %h1 = insertvalue %slime.Handle %h0, i32 %idx, 1
  %h2 = insertvalue %slime.Handle %h1, i32 1, 2
  ret %slime.Handle %h2
}}

define internal %slime.Handle @__slime_tbl{id}_insert(ptr %t, {row} %val) nounwind #0 {{
  call void @__slime_tbl{id}_reserve(ptr %t, i32 1)
  %lp = getelementptr %slime.Table, ptr %t, i32 0, i32 1
  %len = load i32, ptr %lp
  call void @__slime_tbl{id}_write_at(ptr %t, i32 %len, {row} %val)
  %next = add i32 %len, 1
  store i32 %next, ptr %lp
  %h = call %slime.Handle @__slime_tbl{id}_handle_at(ptr %t, i32 %len)
  ret %slime.Handle %h
}}

define internal i1 @__slime_tbl{id}_remove(ptr %t, %slime.Handle %h) nounwind #0 {{
  %idx = extractvalue %slime.Handle %h, 1
  %lp = getelementptr %slime.Table, ptr %t, i32 0, i32 1
  %len = load i32, ptr %lp
  %valid = icmp ult i32 %idx, %len
  br i1 %valid, label %shift, label %fail
fail:
  call void @__slime_trap(i32 {stale})
  unreachable
shift:
  %last = sub i32 %len, 1
  %tail = sub i32 %last, %idx
  %need = icmp ne i32 %tail, 0
  br i1 %need, label %move, label %done
move:
  %data = load ptr, ptr %t
  %i64 = zext i32 %idx to i64
  %next64 = add i64 %i64, 1
  %dst = getelementptr {stored}, ptr %data, i64 %i64
  %src = getelementptr {stored}, ptr %data, i64 %next64
  %t64 = zext i32 %tail to i64
  %bytes = mul i64 %t64, {size}
  call void @__slime_memmove(ptr %dst, ptr %src, i64 %bytes)
  br label %done
done:
  store i32 %last, ptr %lp
  ret i1 true
}}

define internal i1 @__slime_tbl{id}_swap_remove(ptr %t, %slime.Handle %h) nounwind #0 {{
  %idx = extractvalue %slime.Handle %h, 1
  %lp = getelementptr %slime.Table, ptr %t, i32 0, i32 1
  %len = load i32, ptr %lp
  %valid = icmp ult i32 %idx, %len
  br i1 %valid, label %check_tail, label %fail
fail:
  call void @__slime_trap(i32 {stale})
  unreachable
check_tail:
  %last = sub i32 %len, 1
  %not_tail = icmp ne i32 %idx, %last
  br i1 %not_tail, label %swap_in, label %pop
swap_in:
  %data = load ptr, ptr %t
  %i64 = zext i32 %idx to i64
  %l64 = zext i32 %last to i64
  %dst = getelementptr {stored}, ptr %data, i64 %i64
  %src = getelementptr {stored}, ptr %data, i64 %l64
  call void @__slime_memcpy(ptr %dst, ptr %src, i64 {size})
  br label %pop
pop:
  store i32 %last, ptr %lp
  ret i1 true
}}
"#,
        overflow = TrapCode::IntegerOverflow as u32,
        stale = TrapCode::StaleHandle as u32,
        oom = TrapCode::OutOfMemory as u32
    );
}
