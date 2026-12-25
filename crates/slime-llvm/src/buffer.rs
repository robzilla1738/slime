//! A buffer uses the first four fields of the owned storage header. Unlike a
//! generational table it has no slot, free-list or row indirection allocations.
//! Dense indices never escape to source code as public handles.
use super::*;

pub(super) fn emit(out: &mut String, m: &Module, id: u32, target: Target, bits: Option<u32>) {
    let ty = &m.table_types[id as usize].elem_ty;
    let bits = bits.filter(|_| target == Target::Native);
    let row = llvm_type(m, ty);
    let stored = storage_type(m, ty, bits);
    let size = storage_layout(m, ty, target, bits).0.max(1);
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
    let _ = writeln!(
        out,
        r#"
define internal %slime.Table @__slime_tbl{id}_new(i32 %tid, i32 %cap) nounwind #0 {{
  %n = zext i32 %cap to i64
  %bytes = mul i64 %n, {size}
  %data = call ptr @__slime_alloc(i64 %bytes)
  %t0 = insertvalue %slime.Table zeroinitializer, ptr %data, 0
  %t1 = insertvalue %slime.Table %t0, i32 %cap, 2
  %t2 = insertvalue %slime.Table %t1, i32 %tid, 3
  ret %slime.Table %t2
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
  %bytes = mul i64 %count, {size}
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

define internal i1 @__slime_tbl{id}_swap_remove(ptr %t, %slime.Handle %h) nounwind #0 {{
  %idx = extractvalue %slime.Handle %h, 1
  %lp = getelementptr %slime.Table, ptr %t, i32 0, i32 1
  %len = load i32, ptr %lp
  %inbounds = icmp ult i32 %idx, %len
  %last = sub i32 %len, 1
  %tail = icmp eq i32 %idx, %last
  %valid = and i1 %inbounds, %tail
  br i1 %valid, label %pop, label %fail
fail:
  call void @__slime_trap(i32 {stale})
  unreachable
pop:
  store i32 %last, ptr %lp
  ret i1 true
}}
"#,
        overflow = TrapCode::IntegerOverflow as u32,
        stale = TrapCode::StaleHandle as u32
    );
}
