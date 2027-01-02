//! A buffer uses the first four fields of the owned storage header. Unlike a
//! generational table it has no slot, free-list or row indirection allocations.
//! Dense indices never escape to source code as public handles.
use super::super::*;

pub(crate) fn emit_convert(
    out: &mut String,
    next_tmp: &mut impl FnMut() -> String,
    m: &Module,
    val: &str,
    ty: &Type,
    shape: &NarrowShape,
    load: bool,
) -> String {
    let wide = llvm_type(m, ty);
    let packed = shaped_storage_type(m, ty, Some(shape));
    if wide == packed {
        return val.to_owned();
    }
    let (src, dst) = if load { (packed, wide) } else { (wide, packed) };
    match (shape, ty) {
        (NarrowShape::Bits(_) | NarrowShape::Array(_), Type::Array(elem, n)) => {
            let Some(inner) = shape.elem_shape(elem) else {
                return val.to_owned();
            };
            let mut array = "zeroinitializer".to_owned();
            let item_ty = shaped_storage_type(m, elem, (!load).then_some(&inner));
            for i in 0..*n {
                let item = next_tmp();
                let _ = writeln!(out, "  {item} = extractvalue {src} {val}, {i}");
                let converted = emit_convert(out, next_tmp, m, &item, elem, &inner, load);
                let next = next_tmp();
                let _ = writeln!(out, "  {next} = insertvalue {dst} {array}, {item_ty} {converted}, {i}");
                array = next;
            }
            array
        }
        (NarrowShape::Tuple(fields), Type::Tuple(elems)) => {
            let mut tuple = "zeroinitializer".to_owned();
            for (i, elem) in elems.iter().enumerate() {
                let item = next_tmp();
                let _ = writeln!(out, "  {item} = extractvalue {src} {val}, {i}");
                let field_shape = fields.get(i).and_then(Option::as_ref);
                let converted = match field_shape {
                    Some(fs) => emit_convert(out, next_tmp, m, &item, elem, fs, load),
                    None => item,
                };
                let item_ty = shaped_storage_type(m, elem, (!load).then_some(field_shape).flatten());
                let next = next_tmp();
                let _ = writeln!(out, "  {next} = insertvalue {dst} {tuple}, {item_ty} {converted}, {i}");
                tuple = next;
            }
            tuple
        }
        _ => {
            let result = next_tmp();
            let op = if !load {
                "trunc"
            } else if ty.is_signed_int() {
                "sext"
            } else {
                "zext"
            };
            let _ = writeln!(out, "  {result} = {op} {src} {val} to {dst}");
            result
        }
    }
}

pub(crate) fn emit(
    out: &mut String,
    m: &Module,
    id: u32,
    target: Target,
    shape: Option<&NarrowShape>,
    tbaa: &crate::tbaa::Tbaa,
) {
    let cold_true = tbaa.cold_trap_true();
    let ty = &m.table_types[id as usize].elem_ty;
    let shape = shape.filter(|_| target == Target::Native);
    let row = llvm_type(m, ty);
    let stored = shaped_storage_type(m, ty, shape);
    let raw_size = shaped_storage_layout(m, ty, target, shape).0;
    let is_zst = raw_size == 0;
    let size = raw_size;
    let (pack, value, unpack) = if stored == row {
        (String::new(), "%val".to_owned(), format!("ret {row} %v"))
    } else if let Some(shape) = shape {
        let mut pack_ir = String::new();
        let mut pack_id = 0usize;
        let mut next_pack = || {
            let n = pack_id;
            pack_id += 1;
            format!("%pk{n}")
        };
        let packed = emit_convert(&mut pack_ir, &mut next_pack, m, "%val", ty, shape, false);
        let mut unpack_ir = String::new();
        let mut unpack_id = 0usize;
        let mut next_unpack = || {
            let n = unpack_id;
            unpack_id += 1;
            format!("%up{n}")
        };
        let wide = emit_convert(&mut unpack_ir, &mut next_unpack, m, "%v", ty, shape, true);
        let _ = write!(unpack_ir, "  ret {row} {wide}");
        (pack_ir.trim_end().to_owned(), packed, unpack_ir.trim_start().to_owned())
    } else {
        (String::new(), "%val".to_owned(), format!("ret {row} %v"))
    };
    if is_zst {
        let _ = writeln!(
            out,
            r#"
define internal %slime.Buffer @__slime_tbl{id}_new(i32 %tid, i32 %cap) nounwind #0 {{
entry:
  %t0 = insertvalue %slime.Buffer zeroinitializer, ptr null, 0
  %t1 = insertvalue %slime.Buffer %t0, i32 %cap, 2
  %t2 = insertvalue %slime.Buffer %t1, i32 %tid, 3
  ret %slime.Buffer %t2
}}

define internal i1 @__slime_tbl{id}_try_reserve(ptr %t, i32 %add) nounwind #0 {{
entry:
  %lp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 1
  %cp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 2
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
  %tp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 3
  %tid = load i32, ptr %tp
  %h0 = insertvalue %slime.Handle undef, i32 %tid, 0
  %h1 = insertvalue %slime.Handle %h0, i32 %idx, 1
  %h2 = insertvalue %slime.Handle %h1, i32 1, 2
  ret %slime.Handle %h2
}}

define internal %slime.Handle @__slime_tbl{id}_insert_slow(ptr %t, {row} %val) cold noinline nounwind #0 {{
entry:
  call void @__slime_tbl{id}_reserve(ptr %t, i32 1)
  %lp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 1
  %len = load i32, ptr %lp
  %next = add nuw i32 %len, 1
  store i32 %next, ptr %lp
  %h = tail call %slime.Handle @__slime_tbl{id}_handle_at(ptr %t, i32 %len)
  ret %slime.Handle %h
}}

define internal %slime.Handle @__slime_tbl{id}_insert(ptr %t, {row} %val) nounwind #0 {{
entry:
  %lp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 1
  %len = load i32, ptr %lp
  %next = add i32 %len, 1
  %ov = icmp ult i32 %next, %len
  br i1 %ov, label %grow, label %chk_cap{cold_true}
chk_cap:
  %cp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 2
  %cap = load i32, ptr %cp
  %full = icmp ugt i32 %next, %cap
  br i1 %full, label %grow, label %fast{cold_true}
grow:
  %sh = tail call %slime.Handle @__slime_tbl{id}_insert_slow(ptr %t, {row} %val)
  ret %slime.Handle %sh
fast:
  store i32 %next, ptr %lp
  %tp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 3
  %tid = load i32, ptr %tp
  %h0 = insertvalue %slime.Handle undef, i32 %tid, 0
  %h1 = insertvalue %slime.Handle %h0, i32 %len, 1
  %h2 = insertvalue %slime.Handle %h1, i32 1, 2
  ret %slime.Handle %h2
}}

define internal i1 @__slime_tbl{id}_remove(ptr %t, %slime.Handle %h) nounwind #0 {{
  %idx = extractvalue %slime.Handle %h, 1
  %lp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 1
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
  %lp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 1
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
    let wipe_old = if m.contains_secrets {
        format!("  call void @__slime_secret_buf_wipe(ptr %t, ptr %old, i32 %cap, i64 {size})\n")
    } else {
        String::new()
    };
    let wipe_vacated = if m.contains_secrets {
        format!(
            "  %vac_data = load ptr, ptr %t\n  %vac_i64 = zext i32 %last to i64\n  %vac_p = getelementptr {stored}, ptr %vac_data, i64 %vac_i64\n  call void @__slime_secret_buf_wipe(ptr %t, ptr %vac_p, i32 1, i64 {size})\n"
        )
    } else {
        String::new()
    };
    let insert_ir = if size <= 16 {
        let pack_line = if pack.is_empty() {
            String::new()
        } else {
            format!("  {pack}\n")
        };
        format!(
            r#"define internal %slime.Handle @__slime_tbl{id}_insert_slow(ptr %t, {row} %val) cold noinline nounwind #0 {{
entry:
  call void @__slime_tbl{id}_reserve(ptr %t, i32 1)
  %lp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 1
  %len = load i32, ptr %lp
  call void @__slime_tbl{id}_write_at(ptr %t, i32 %len, {row} %val)
  %next = add nuw i32 %len, 1
  store i32 %next, ptr %lp
  %h = tail call %slime.Handle @__slime_tbl{id}_handle_at(ptr %t, i32 %len)
  ret %slime.Handle %h
}}

define internal %slime.Handle @__slime_tbl{id}_insert(ptr %t, {row} %val) nounwind #0 {{
entry:
  %lp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 1
  %len = load i32, ptr %lp
  %next = add i32 %len, 1
  %ov = icmp ult i32 %next, %len
  br i1 %ov, label %grow, label %chk_cap{cold_true}
chk_cap:
  %cp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 2
  %cap = load i32, ptr %cp
  %full = icmp ugt i32 %next, %cap
  br i1 %full, label %grow, label %fast{cold_true}
grow:
  %sh = tail call %slime.Handle @__slime_tbl{id}_insert_slow(ptr %t, {row} %val)
  ret %slime.Handle %sh
fast:
  %data = load ptr, ptr %t
  %i = zext i32 %len to i64
  %p = getelementptr inbounds {stored}, ptr %data, i64 %i
{pack_line}  store {stored} {value}, ptr %p
  store i32 %next, ptr %lp
  %tp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 3
  %tid = load i32, ptr %tp
  %h0 = insertvalue %slime.Handle undef, i32 %tid, 0
  %h1 = insertvalue %slime.Handle %h0, i32 %len, 1
  %h2 = insertvalue %slime.Handle %h1, i32 1, 2
  ret %slime.Handle %h2
}}"#
        )
    } else {
        format!(
            r#"define internal %slime.Handle @__slime_tbl{id}_insert(ptr %t, {row} %val) nounwind #0 {{
  call void @__slime_tbl{id}_reserve(ptr %t, i32 1)
  %lp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 1
  %len = load i32, ptr %lp
  call void @__slime_tbl{id}_write_at(ptr %t, i32 %len, {row} %val)
  %next = add i32 %len, 1
  store i32 %next, ptr %lp
  %h = call %slime.Handle @__slime_tbl{id}_handle_at(ptr %t, i32 %len)
  ret %slime.Handle %h
}}"#
        )
    };
    let _ = writeln!(
        out,
        r#"
define internal %slime.Buffer @__slime_tbl{id}_new(i32 %tid, i32 %cap) nounwind #0 {{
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
  %data = phi ptr [ null, %entry ], [ %storage, %new_go ]
  %t0 = insertvalue %slime.Buffer zeroinitializer, ptr %data, 0
  %t1 = insertvalue %slime.Buffer %t0, i32 %cap, 2
  %t2 = insertvalue %slime.Buffer %t1, i32 %tid, 3
  ret %slime.Buffer %t2
}}

define internal i1 @__slime_tbl{id}_try_reserve(ptr %t, i32 %add) nounwind #0 {{
entry:
  %lp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 1
  %cp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 2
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
{wipe_old}  call void @__slime_free(ptr %old)
  store ptr %data, ptr %t
  store i32 %next, ptr %cp
  br label %ok
ok:
  ret i1 true
fail:
  ret i1 false
}}

define internal void @__slime_tbl{id}_reserve(ptr %t, i32 %add) nounwind #0 {{
  %lp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 1
  %cp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 2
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
{wipe_old}  call void @__slime_free(ptr %old)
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
  %tp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 3
  %tid = load i32, ptr %tp
  %h0 = insertvalue %slime.Handle undef, i32 %tid, 0
  %h1 = insertvalue %slime.Handle %h0, i32 %idx, 1
  %h2 = insertvalue %slime.Handle %h1, i32 1, 2
  ret %slime.Handle %h2
}}

{insert_ir}

define internal i1 @__slime_tbl{id}_remove(ptr %t, %slime.Handle %h) nounwind #0 {{
  %idx = extractvalue %slime.Handle %h, 1
  %lp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 1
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
{wipe_vacated}  store i32 %last, ptr %lp
  ret i1 true
}}

define internal i1 @__slime_tbl{id}_swap_remove(ptr %t, %slime.Handle %h) nounwind #0 {{
  %idx = extractvalue %slime.Handle %h, 1
  %lp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 1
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
{wipe_vacated}  store i32 %last, ptr %lp
  ret i1 true
}}
"#,
        overflow = TrapCode::IntegerOverflow as u32,
        stale = TrapCode::StaleHandle as u32,
        oom = TrapCode::OutOfMemory as u32
    );
}
