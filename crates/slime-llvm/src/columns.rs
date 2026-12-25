//! Handle-free SoA `columns<T>` LLVM IR emission and SIMD-friendly two-cursor
//! `u64` bitmask compactor for `columns<T>.retain_mut`.
//!
//! Layout invariant:
//! - `%slime.Columns = type { ptr, i32, i32 }` (`cols`, `len`, `cap` — 16 B on 64-bit, 12 B on wasm32).
//! - Zero slot map, zero generation array, zero reverse index, zero free list.
//! - Each column buffer `col[i]` is a separate `__slime_alloc` allocation, so
//!   `noalias` column parameters and disjoint `!tbaa !slime_tbl_col_{i}` tags
//!   are sound and let LLVM vectorize `retain_mut` cleanly.

use super::*;

pub(crate) fn emit_common(out: &mut String) {
    let _ = writeln!(
        out,
        "define internal void @__slime_col_drop(ptr %c, i32 %col_count) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %cols_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 0");
    let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p");
    let _ = writeln!(out, "  %null_c = icmp eq ptr %cols, null");
    let _ = writeln!(out, "  br i1 %null_c, label %done, label %loop_init");
    let _ = writeln!(out, "loop_init:");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "loop:");
    let _ = writeln!(out, "  %i = phi i32 [ 0, %loop_init ], [ %ni, %body ]");
    let _ = writeln!(out, "  %fin = icmp uge i32 %i, %col_count");
    let _ = writeln!(out, "  br i1 %fin, label %free_cols, label %body");
    let _ = writeln!(out, "body:");
    let _ = writeln!(out, "  %cp = getelementptr ptr, ptr %cols, i32 %i");
    let _ = writeln!(out, "  %cbuf = load ptr, ptr %cp");
    let _ = writeln!(out, "  call void @__slime_free(ptr %cbuf)");
    let _ = writeln!(out, "  %ni = add nuw i32 %i, 1");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "free_cols:");
    let _ = writeln!(out, "  call void @__slime_free(ptr %cols)");
    let _ = writeln!(out, "  br label %done");
    let _ = writeln!(out, "done:");
    let _ = writeln!(out, "  store %slime.Columns zeroinitializer, ptr %c");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
}

fn col_meta_for(m: &Module, etid: u32, target: Target) -> (String, bool, Vec<(String, Type, u64)>) {
    let tt = &m.table_types[etid as usize];
    let elem_ty = &tt.elem_ty;
    let row_ty = llvm_type(m, elem_ty);
    let is_struct = matches!(elem_ty, Type::Struct(_));
    let cols = m
        .soa_columns_for(elem_ty)
        .into_iter()
        .enumerate()
        .map(|(i, (_, ty))| {
            let width = match elem_ty {
                Type::Struct(id) => field_width(m, *id, i, target),
                _ => None,
            };
            let (sz, _) = storage_layout(m, &ty, target, width);
            (storage_type(m, &ty, width), ty, sz.max(1) as u64)
        })
        .collect();
    (row_ty, is_struct, cols)
}

pub(crate) fn emit_helpers_for_type(
    out: &mut String,
    m: &Module,
    etid: u32,
    target: Target,
    tbaa: &crate::tbaa::Tbaa,
    emit_table_conv: bool,
    trap_mode: TrapMode,
) -> Result<(), CodegenError> {
    let tt = &m.table_types[etid as usize];
    if tt.buffer.is_some() {
        return Err(CodegenError::new("columns<T> cannot use a contiguous buffer layout"));
    }
    let hdr_tbaa = tbaa.hdr_suffix();
    let cols_tbaa = tbaa.cols_suffix();
    let (row_ty, is_struct, col_meta) = col_meta_for(m, etid, target);
    let col_count = col_meta.len();
    let ptr_bytes = if target == Target::Wasm32 { 4 } else { 8 };

    // 1. new(i32 %cap) -> %slime.Columns (zero allocations when cap == 0).
    let _ = writeln!(
        out,
        "define internal %slime.Columns @__slime_col{etid}_new(i32 %cap) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %is_z = icmp eq i32 %cap, 0");
    let _ = writeln!(out, "  br i1 %is_z, label %empty, label %alloc");
    let _ = writeln!(out, "empty:");
    let _ = writeln!(out, "  ret %slime.Columns zeroinitializer");
    let _ = writeln!(out, "alloc:");
    let _ = writeln!(out, "  %cols = call ptr @__slime_alloc(i64 {})", col_count * ptr_bytes);
    let _ = writeln!(out, "  %cap64 = zext i32 %cap to i64");
    for (ci, (_, _, sz)) in col_meta.iter().enumerate() {
        let _ = writeln!(out, "  %cb{ci} = mul i64 %cap64, {sz}");
        let _ = writeln!(out, "  %c{ci} = call ptr @__slime_alloc(i64 %cb{ci})");
        let _ = writeln!(out, "  %cp{ci} = getelementptr ptr, ptr %cols, i32 {ci}");
        let _ = writeln!(out, "  store ptr %c{ci}, ptr %cp{ci}{cols_tbaa}");
    }
    let _ = writeln!(out, "  %h0 = insertvalue %slime.Columns undef, ptr %cols, 0");
    let _ = writeln!(out, "  %h1 = insertvalue %slime.Columns %h0, i32 0, 1");
    let _ = writeln!(out, "  %h2 = insertvalue %slime.Columns %h1, i32 %cap, 2");
    let _ = writeln!(out, "  ret %slime.Columns %h2");
    let _ = writeln!(out, "}}");

    // 2. reserve(ptr %c, i32 %add)
    let _ = writeln!(
        out,
        "define internal void @__slime_col{etid}_reserve(ptr %c, i32 %add) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 1");
    let _ = writeln!(out, "  %cap_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 2");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p{hdr_tbaa}");
    let _ = writeln!(out, "  %cap = load i32, ptr %cap_p{hdr_tbaa}");
    let _ = writeln!(out, "  %sum = call {{ i32, i1 }} @llvm.uadd.with.overflow.i32(i32 %len, i32 %add)");
    let _ = writeln!(out, "  %needed = extractvalue {{ i32, i1 }} %sum, 0");
    let _ = writeln!(out, "  %ovf = extractvalue {{ i32, i1 }} %sum, 1");
    let _ = writeln!(out, "  br i1 %ovf, label %fail, label %chk");
    let _ = writeln!(out, "fail:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %len64_t = zext i32 %len to i64");
        let _ = writeln!(out, "  %add64_t = zext i32 %add to i64");
        let _ = writeln!(
            out,
            "  call void @__slime_trap_site(i32 {}, i32 -1, i64 %len64_t, i64 %add64_t)",
            TrapCode::IntegerOverflow as u32
        );
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::IntegerOverflow as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "chk:");
    let _ = writeln!(out, "  %need_grow = icmp ugt i32 %needed, %cap");
    let _ = writeln!(out, "  br i1 %need_grow, label %grow, label %done");
    let _ = writeln!(out, "grow:");
    let _ = writeln!(out, "  %cap_z = icmp eq i32 %cap, 0");
    let _ = writeln!(out, "  %twice_r = call {{ i32, i1 }} @llvm.umul.with.overflow.i32(i32 %cap, i32 2)");
    let _ = writeln!(out, "  %twice = extractvalue {{ i32, i1 }} %twice_r, 0");
    let _ = writeln!(out, "  %twice_ovf = extractvalue {{ i32, i1 }} %twice_r, 1");
    let _ = writeln!(out, "  %base_cap = select i1 %cap_z, i32 4, i32 %twice");
    let _ = writeln!(out, "  %gt = icmp ugt i32 %base_cap, %needed");
    let _ = writeln!(out, "  %ncap0 = select i1 %gt, i32 %base_cap, i32 %needed");
    let _ = writeln!(out, "  %ncap = select i1 %twice_ovf, i32 %needed, i32 %ncap0");
    let _ = writeln!(out, "  %ncap64 = zext i32 %ncap to i64");
    let _ = writeln!(out, "  %cols_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 0");
    let _ = writeln!(out, "  %old_cols = load ptr, ptr %cols_p{hdr_tbaa}");
    let _ = writeln!(out, "  %was_null = icmp eq ptr %old_cols, null");
    let _ = writeln!(out, "  br i1 %was_null, label %alloc_fresh, label %realloc_cols");
    let _ = writeln!(out, "alloc_fresh:");
    let _ = writeln!(out, "  %fcols = call ptr @__slime_alloc(i64 {})", col_count * ptr_bytes);
    for (ci, (_, _, sz)) in col_meta.iter().enumerate() {
        let _ = writeln!(out, "  %fb{ci} = mul i64 %ncap64, {sz}");
        let _ = writeln!(out, "  %fc{ci} = call ptr @__slime_alloc(i64 %fb{ci})");
        let _ = writeln!(out, "  %fcp{ci} = getelementptr ptr, ptr %fcols, i32 {ci}");
        let _ = writeln!(out, "  store ptr %fc{ci}, ptr %fcp{ci}{cols_tbaa}");
    }
    let _ = writeln!(out, "  store ptr %fcols, ptr %cols_p{hdr_tbaa}");
    let _ = writeln!(out, "  store i32 %ncap, ptr %cap_p{hdr_tbaa}");
    let _ = writeln!(out, "  br label %done");
    let _ = writeln!(out, "realloc_cols:");
    let _ = writeln!(out, "  %len64 = zext i32 %len to i64");
    for (ci, (_, _, sz)) in col_meta.iter().enumerate() {
        let _ = writeln!(out, "  %cp{ci} = getelementptr ptr, ptr %old_cols, i32 {ci}");
        let _ = writeln!(out, "  %old{ci} = load ptr, ptr %cp{ci}{cols_tbaa}");
        let _ = writeln!(out, "  %nb{ci} = mul i64 %ncap64, {sz}");
        let _ = writeln!(out, "  %new{ci} = call ptr @__slime_alloc(i64 %nb{ci})");
        let _ = writeln!(out, "  %ob{ci} = mul i64 %len64, {sz}");
        let _ = writeln!(out, "  call void @llvm.memcpy.p0.p0.i64(ptr %new{ci}, ptr %old{ci}, i64 %ob{ci}, i1 false)");
        let _ = writeln!(out, "  call void @__slime_free(ptr %old{ci})");
        let _ = writeln!(out, "  store ptr %new{ci}, ptr %cp{ci}{cols_tbaa}");
    }
    let _ = writeln!(out, "  store i32 %ncap, ptr %cap_p{hdr_tbaa}");
    let _ = writeln!(out, "  br label %done");
    let _ = writeln!(out, "done:");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");

    // 3. write_at(ptr %c, i32 %idx, row_ty %val)
    let _ = writeln!(
        out,
        "define internal void @__slime_col{etid}_write_at(ptr %c, i32 %idx, {row_ty} %val) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %idx64 = zext i32 %idx to i64");
    let _ = writeln!(out, "  %cols_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 0");
    let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p{hdr_tbaa}");
    for (ci, (cty, orig_ty, _)) in col_meta.iter().enumerate() {
        let ctbaa = tbaa.col_suffix(ci, orig_ty);
        let _ = writeln!(out, "  %cp{ci} = getelementptr ptr, ptr %cols, i32 {ci}");
        let _ = writeln!(out, "  %c{ci} = load ptr, ptr %cp{ci}{cols_tbaa}");
        let _ = writeln!(out, "  %ep{ci} = getelementptr inbounds {cty}, ptr %c{ci}, i64 %idx64");
        let fv = if is_struct {
            let _ = writeln!(out, "  %f{ci} = extractvalue {row_ty} %val, {ci}");
            format!("%f{ci}")
        } else {
            "%val".to_owned()
        };
        let _ = writeln!(out, "  store {cty} {fv}, ptr %ep{ci}{ctbaa}");
    }
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");

    // 4. read_at(ptr %c, i32 %idx) -> row_ty
    let _ = writeln!(
        out,
        "define internal {row_ty} @__slime_col{etid}_read_at(ptr %c, i32 %idx) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %idx64 = zext i32 %idx to i64");
    let _ = writeln!(out, "  %cols_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 0");
    let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p{hdr_tbaa}");
    let mut vals = Vec::with_capacity(col_meta.len());
    for (ci, (cty, orig_ty, _)) in col_meta.iter().enumerate() {
        let ctbaa = tbaa.col_suffix(ci, orig_ty);
        let _ = writeln!(out, "  %cp{ci} = getelementptr ptr, ptr %cols, i32 {ci}");
        let _ = writeln!(out, "  %c{ci} = load ptr, ptr %cp{ci}{cols_tbaa}");
        let _ = writeln!(out, "  %ep{ci} = getelementptr inbounds {cty}, ptr %c{ci}, i64 %idx64");
        let _ = writeln!(out, "  %lv{ci} = load {cty}, ptr %ep{ci}{ctbaa}");
        vals.push(format!("%lv{ci}"));
    }
    if is_struct {
        let mut cur = "undef".to_owned();
        for (ci, v) in vals.iter().enumerate() {
            let _ = writeln!(out, "  %agg{ci} = insertvalue {row_ty} {cur}, {} {v}, {ci}", col_meta[ci].0);
            cur = format!("%agg{ci}");
        }
        let _ = writeln!(out, "  ret {row_ty} {cur}");
    } else {
        let _ = writeln!(out, "  ret {row_ty} {}", vals[0]);
    }
    let _ = writeln!(out, "}}");

    // 5. push(ptr %c, row_ty %val)
    let _ = writeln!(
        out,
        "define internal void @__slime_col{etid}_push(ptr %c, {row_ty} %val) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 1");
    let _ = writeln!(out, "  %cap_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 2");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p{hdr_tbaa}");
    let _ = writeln!(out, "  %cap = load i32, ptr %cap_p{hdr_tbaa}");
    let _ = writeln!(out, "  %full = icmp uge i32 %len, %cap");
    let _ = writeln!(out, "  br i1 %full, label %grow, label %ins");
    let _ = writeln!(out, "grow:");
    let _ = writeln!(out, "  call void @__slime_col{etid}_reserve(ptr %c, i32 1)");
    let _ = writeln!(out, "  br label %ins");
    let _ = writeln!(out, "ins:");
    let _ = writeln!(out, "  call void @__slime_col{etid}_write_at(ptr %c, i32 %len, {row_ty} %val)");
    let _ = writeln!(out, "  %nlen = add nuw i32 %len, 1");
    let _ = writeln!(out, "  store i32 %nlen, ptr %len_p{hdr_tbaa}");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");

    // 6. try_push(ptr %c, row_ty %val) -> i1 (@no_alloc safe)
    let _ = writeln!(
        out,
        "define internal i1 @__slime_col{etid}_try_push(ptr %c, {row_ty} %val) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 1");
    let _ = writeln!(out, "  %cap_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 2");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p{hdr_tbaa}");
    let _ = writeln!(out, "  %cap = load i32, ptr %cap_p{hdr_tbaa}");
    let _ = writeln!(out, "  %ok = icmp ult i32 %len, %cap");
    let _ = writeln!(out, "  br i1 %ok, label %ins, label %full");
    let _ = writeln!(out, "ins:");
    let _ = writeln!(out, "  %cols_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 0");
    let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p{hdr_tbaa}");
    let _ = writeln!(
        out,
        "  call void @llvm.assume(i1 true) [ \"nonnull\"(ptr %cols), \"dereferenceable\"(ptr %cols, i64 {}) ]",
        col_count * ptr_bytes
    );
    let _ = writeln!(out, "  %idx64 = zext i32 %len to i64");
    for (ci, (cty, orig_ty, _)) in col_meta.iter().enumerate() {
        let ctbaa = tbaa.col_suffix(ci, orig_ty);
        let _ = writeln!(out, "  %cp{ci} = getelementptr inbounds ptr, ptr %cols, i32 {ci}");
        let _ = writeln!(out, "  %c{ci} = load ptr, ptr %cp{ci}{cols_tbaa}");
        let _ = writeln!(out, "  %ep{ci} = getelementptr inbounds {cty}, ptr %c{ci}, i64 %idx64");
        let fv = if is_struct {
            let _ = writeln!(out, "  %f{ci} = extractvalue {row_ty} %val, {ci}");
            format!("%f{ci}")
        } else {
            "%val".to_owned()
        };
        let _ = writeln!(out, "  store {cty} {fv}, ptr %ep{ci}{ctbaa}");
    }
    let _ = writeln!(out, "  %nlen = add nuw i32 %len, 1");
    let _ = writeln!(out, "  store i32 %nlen, ptr %len_p{hdr_tbaa}");
    let _ = writeln!(out, "  ret i1 true");
    let _ = writeln!(out, "full:");
    let _ = writeln!(out, "  ret i1 false");
    let _ = writeln!(out, "}}");

    // 7. remove(ptr %c, i32 %idx) -> row_ty (stable shift-left)
    let _ = writeln!(
        out,
        "define internal {row_ty} @__slime_col{etid}_remove(ptr %c, i32 %idx) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 1");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p{hdr_tbaa}");
    let _ = writeln!(out, "  %oob = icmp uge i32 %idx, %len");
    let _ = writeln!(out, "  br i1 %oob, label %fail, label %ok{}", tbaa.cold_trap_true());
    let _ = writeln!(out, "fail:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %idx64_t = zext i32 %idx to i64");
        let _ = writeln!(out, "  %len64_t = zext i32 %len to i64");
        let _ = writeln!(
            out,
            "  call void @__slime_trap_site(i32 {}, i32 -1, i64 %idx64_t, i64 %len64_t)",
            TrapCode::OutOfBounds as u32
        );
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::OutOfBounds as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "ok:");
    let _ = writeln!(out, "  %removed = call {row_ty} @__slime_col{etid}_read_at(ptr %c, i32 %idx)");
    let _ = writeln!(out, "  %nlen = sub i32 %len, 1");
    let _ = writeln!(out, "  %tail = sub i32 %nlen, %idx");
    let _ = writeln!(out, "  %has_tail = icmp ne i32 %tail, 0");
    let _ = writeln!(out, "  br i1 %has_tail, label %shift, label %done");
    let _ = writeln!(out, "shift:");
    let _ = writeln!(out, "  %cols_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 0");
    let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p{hdr_tbaa}");
    let _ = writeln!(out, "  %idx64 = zext i32 %idx to i64");
    let _ = writeln!(out, "  %src64 = add i64 %idx64, 1");
    let _ = writeln!(out, "  %tail64 = zext i32 %tail to i64");
    for (ci, (cty, _, sz)) in col_meta.iter().enumerate() {
        let _ = writeln!(out, "  %cp{ci} = getelementptr ptr, ptr %cols, i32 {ci}");
        let _ = writeln!(out, "  %c{ci} = load ptr, ptr %cp{ci}{cols_tbaa}");
        let _ = writeln!(out, "  %dp{ci} = getelementptr {cty}, ptr %c{ci}, i64 %idx64");
        let _ = writeln!(out, "  %sp{ci} = getelementptr {cty}, ptr %c{ci}, i64 %src64");
        let _ = writeln!(out, "  %mb{ci} = mul i64 %tail64, {sz}");
        let _ = writeln!(out, "  call void @llvm.memmove.p0.p0.i64(ptr %dp{ci}, ptr %sp{ci}, i64 %mb{ci}, i1 false)");
    }
    let _ = writeln!(out, "  br label %done");
    let _ = writeln!(out, "done:");
    let _ = writeln!(out, "  store i32 %nlen, ptr %len_p{hdr_tbaa}");
    let _ = writeln!(out, "  ret {row_ty} %removed");
    let _ = writeln!(out, "}}");

    // 8. swap_remove(ptr %c, i32 %idx) -> row_ty
    let _ = writeln!(
        out,
        "define internal {row_ty} @__slime_col{etid}_swap_remove(ptr %c, i32 %idx) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 1");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p{hdr_tbaa}");
    let _ = writeln!(out, "  %oob = icmp uge i32 %idx, %len");
    let _ = writeln!(out, "  br i1 %oob, label %fail, label %ok{}", tbaa.cold_trap_true());
    let _ = writeln!(out, "fail:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %idx64_t = zext i32 %idx to i64");
        let _ = writeln!(out, "  %len64_t = zext i32 %len to i64");
        let _ = writeln!(
            out,
            "  call void @__slime_trap_site(i32 {}, i32 -1, i64 %idx64_t, i64 %len64_t)",
            TrapCode::OutOfBounds as u32
        );
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::OutOfBounds as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "ok:");
    let _ = writeln!(out, "  %removed = call {row_ty} @__slime_col{etid}_read_at(ptr %c, i32 %idx)");
    let _ = writeln!(out, "  %last = sub i32 %len, 1");
    let _ = writeln!(out, "  %is_last = icmp eq i32 %idx, %last");
    let _ = writeln!(out, "  br i1 %is_last, label %done, label %swap");
    let _ = writeln!(out, "swap:");
    let _ = writeln!(out, "  %lv = call {row_ty} @__slime_col{etid}_read_at(ptr %c, i32 %last)");
    let _ = writeln!(out, "  call void @__slime_col{etid}_write_at(ptr %c, i32 %idx, {row_ty} %lv)");
    let _ = writeln!(out, "  br label %done");
    let _ = writeln!(out, "done:");
    let _ = writeln!(out, "  store i32 %last, ptr %len_p{hdr_tbaa}");
    let _ = writeln!(out, "  ret {row_ty} %removed");
    let _ = writeln!(out, "}}");

    // 9. Explicit table<T> <-> columns<T> conversions (zero element copies).
    if emit_table_conv {
        let _ = writeln!(
            out,
            "define internal %slime.Columns @__slime_tbl{etid}_into_cols(ptr %t) nounwind #0 {{"
        );
        let _ = writeln!(out, "entry:");
        let _ = writeln!(out, "  %cols_p = getelementptr %slime.Table, ptr %t, i32 0, i32 0");
        let _ = writeln!(out, "  %len_p = getelementptr %slime.Table, ptr %t, i32 0, i32 1");
        let _ = writeln!(out, "  %cap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 2");
        let _ = writeln!(out, "  %slots_p = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
        let _ = writeln!(out, "  %d2s_p = getelementptr %slime.Table, ptr %t, i32 0, i32 7");
        let _ = writeln!(out, "  %fl_p = getelementptr %slime.Table, ptr %t, i32 0, i32 8");
        let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p");
        let _ = writeln!(out, "  %len = load i32, ptr %len_p");
        let _ = writeln!(out, "  %cap = load i32, ptr %cap_p");
        let _ = writeln!(out, "  %slots = load ptr, ptr %slots_p");
        let _ = writeln!(out, "  %d2s = load ptr, ptr %d2s_p");
        let _ = writeln!(out, "  %fl = load ptr, ptr %fl_p");
        let _ = writeln!(out, "  call void @__slime_free(ptr %slots)");
        let _ = writeln!(out, "  call void @__slime_free(ptr %d2s)");
        let _ = writeln!(out, "  call void @__slime_free(ptr %fl)");
        let _ = writeln!(out, "  store %slime.Table zeroinitializer, ptr %t");
        let _ = writeln!(out, "  %c0 = insertvalue %slime.Columns undef, ptr %cols, 0");
        let _ = writeln!(out, "  %c1 = insertvalue %slime.Columns %c0, i32 %len, 1");
        let _ = writeln!(out, "  %c2 = insertvalue %slime.Columns %c1, i32 %cap, 2");
        let _ = writeln!(out, "  ret %slime.Columns %c2");
        let _ = writeln!(out, "}}");

        let _ = writeln!(
            out,
            "define internal %slime.Table @__slime_col{etid}_into_tbl(ptr %c, i32 %tid) nounwind #0 {{"
        );
        let _ = writeln!(out, "entry:");
        let _ = writeln!(out, "  %cols_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 0");
        let _ = writeln!(out, "  %len_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 1");
        let _ = writeln!(out, "  %cap_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 2");
        let _ = writeln!(out, "  %cols0 = load ptr, ptr %cols_p");
        let _ = writeln!(out, "  %len = load i32, ptr %len_p");
        let _ = writeln!(out, "  %cap0 = load i32, ptr %cap_p");
        let _ = writeln!(out, "  %is_z = icmp eq i32 %cap0, 0");
        let _ = writeln!(out, "  %cap = select i1 %is_z, i32 4, i32 %cap0");
        let _ = writeln!(out, "  %cap64 = zext i32 %cap to i64");
        let _ = writeln!(out, "  %null_cols = icmp eq ptr %cols0, null");
        let _ = writeln!(out, "  br i1 %null_cols, label %alloc_cols, label %have_cols");
        let _ = writeln!(out, "alloc_cols:");
        let _ = writeln!(out, "  %fcols = call ptr @__slime_alloc(i64 {})", col_count * ptr_bytes);
        for (ci, (_, _, sz)) in col_meta.iter().enumerate() {
            let _ = writeln!(out, "  %fb{ci} = mul i64 %cap64, {sz}");
            let _ = writeln!(out, "  %fc{ci} = call ptr @__slime_alloc(i64 %fb{ci})");
            let _ = writeln!(out, "  %fcp{ci} = getelementptr ptr, ptr %fcols, i32 {ci}");
            let _ = writeln!(out, "  store ptr %fc{ci}, ptr %fcp{ci}{cols_tbaa}");
        }
        let _ = writeln!(out, "  br label %have_cols");
        let _ = writeln!(out, "have_cols:");
        let _ = writeln!(out, "  %cols = phi ptr [ %cols0, %entry ], [ %fcols, %alloc_cols ]");
        let _ = writeln!(out, "  %sb = mul i64 %cap64, 12");
        let _ = writeln!(out, "  %slots = call ptr @__slime_alloc(i64 %sb)");
        let _ = writeln!(out, "  %db = mul i64 %cap64, 4");
        let _ = writeln!(out, "  %d2s = call ptr @__slime_alloc(i64 %db)");
        let _ = writeln!(out, "  %fl = call ptr @__slime_alloc(i64 %db)");
        let _ = writeln!(out, "  br label %init_hdr");
        let _ = writeln!(out, "init_hdr:");
        let _ = writeln!(out, "  %i = phi i32 [ 0, %have_cols ], [ %ni, %init_body ]");
        let _ = writeln!(out, "  %done = icmp uge i32 %i, %len");
        let _ = writeln!(out, "  br i1 %done, label %finish, label %init_body");
        let _ = writeln!(out, "init_body:");
        let _ = writeln!(out, "  %sep = getelementptr %slime.Slot, ptr %slots, i32 %i");
        let _ = writeln!(out, "  %sg = getelementptr %slime.Slot, ptr %sep, i32 0, i32 0");
        let _ = writeln!(out, "  %sd = getelementptr %slime.Slot, ptr %sep, i32 0, i32 1");
        let _ = writeln!(out, "  %sf = getelementptr %slime.Slot, ptr %sep, i32 0, i32 2");
        let _ = writeln!(out, "  store i32 1, ptr %sg");
        let _ = writeln!(out, "  store i32 %i, ptr %sd");
        let _ = writeln!(out, "  store i32 1, ptr %sf");
        let _ = writeln!(out, "  %dp = getelementptr i32, ptr %d2s, i32 %i");
        let _ = writeln!(out, "  store i32 %i, ptr %dp");
        let _ = writeln!(out, "  %ni = add nuw i32 %i, 1");
        let _ = writeln!(out, "  br label %init_hdr");
        let _ = writeln!(out, "finish:");
        let _ = writeln!(out, "  store %slime.Columns zeroinitializer, ptr %c");
        let _ = writeln!(out, "  %t0 = insertvalue %slime.Table undef, ptr %cols, 0");
        let _ = writeln!(out, "  %t1 = insertvalue %slime.Table %t0, i32 %len, 1");
        let _ = writeln!(out, "  %t2 = insertvalue %slime.Table %t1, i32 %cap, 2");
        let _ = writeln!(out, "  %t3 = insertvalue %slime.Table %t2, i32 %tid, 3");
        let _ = writeln!(out, "  %t4 = insertvalue %slime.Table %t3, i32 %len, 4");
        let _ = writeln!(out, "  %t5 = insertvalue %slime.Table %t4, i32 %cap, 5");
        let _ = writeln!(out, "  %t6 = insertvalue %slime.Table %t5, ptr %slots, 6");
        let _ = writeln!(out, "  %t7 = insertvalue %slime.Table %t6, ptr %d2s, 7");
        let _ = writeln!(out, "  %t8 = insertvalue %slime.Table %t7, ptr %fl, 8");
        let _ = writeln!(out, "  %t9 = insertvalue %slime.Table %t8, i32 0, 9");
        let _ = writeln!(out, "  %t10 = insertvalue %slime.Table %t9, i32 0, 10");
        let _ = writeln!(out, "  %t11 = insertvalue %slime.Table %t10, i32 0, 11");
        let _ = writeln!(out, "  ret %slime.Table %t11");
        let _ = writeln!(out, "}}");
    }

    let _ = writeln!(out);
    Ok(())
}

/// Emits a `columns<T>.retain_mut` call site.
///
/// - For `@copy` (`!needs_drop`) rows: calls a dedicated per-callback compactor
///   helper whose parameters are `ptr noalias` per column and whose body uses a
///   branchless `u64` bitmask chunk scan (`64` rows/chunk), skipping all-alive
///   and all-dead chunks completely and moving surviving contiguous runs with
///   `cttz` + scalar (1-row) or `llvm.memmove` (multi-row) — zero handle repair
///   and disjoint `!tbaa` metadata so LLVM auto-vectorizes the eval loop.
/// - For owned (`needs_drop`) rows: emits a strict two-cursor loop running exact
///   RAII drop glue on every dropped row immediately.
pub(crate) fn emit_columns_retain_mut(
    em: &mut FnEmitter<'_>,
    columns: &Place,
    callback: &slime_mir::FuncId,
    extra_args: &[Operand],
    pending_retain_fns: &mut Vec<String>,
) -> Result<(), CodegenError> {
    let (cptr, Type::Columns(etid)) = em.emit_place_ptr(columns)? else {
        return Err(CodegenError::new("ColumnsRetainMut expects Columns"));
    };
    let elem_ty = em.m.table_types[etid.index()].elem_ty.clone();
    let needs_drop = em.m.type_needs_drop(&elem_ty);
    let mut extra_vals = Vec::with_capacity(extra_args.len());
    let mut extra_params = Vec::with_capacity(extra_args.len());
    for (ei, ea) in extra_args.iter().enumerate() {
        let (v, t) = em.eval_operand(ea)?;
        let lty = llvm_type(em.m, &t);
        extra_vals.push(format!("{lty} {v}"));
        extra_params.push((format!("{lty} %ex{ei}"), format!("{lty} %ex{ei}")));
    }
    let hdr_tbaa = em.tbaa.hdr_suffix();
    let cols_tbaa = em.tbaa.cols_suffix();
    let len_p = em.next_tmp();
    let orig_len = em.next_tmp();
    let non_empty = em.next_tmp();
    let _ = writeln!(em.out, "  {len_p} = getelementptr %slime.Columns, ptr {cptr}, i32 0, i32 1");
    let _ = writeln!(em.out, "  {orig_len} = load i32, ptr {len_p}{hdr_tbaa}");
    let _ = writeln!(em.out, "  {non_empty} = icmp ne i32 {orig_len}, 0");

    if needs_drop {
        return emit_owned_retain_mut(em, &cptr, &len_p, &orig_len, &non_empty, etid.0, &elem_ty, callback, &extra_vals);
    }

    let (_, is_struct, col_meta) = col_meta_for(em.m, etid.0, em.opts.target);
    let cb = &em.m.functions[callback.index()];
    let cb_name = cb.name.clone();
    let dirty = table_retain::dirty_columns(em.m, cb, &elem_ty, col_meta.len());
    let helper_name = format!("__slime_col{}_retain_{}", etid.0, callback.0);
    if !pending_retain_fns.iter().any(|s| s.starts_with(&format!("define internal i32 @{helper_name}("))) {
        pending_retain_fns.push(build_bitmask_compactor_fn(
            em.m,
            &helper_name,
            &cb_name,
            &elem_ty,
            is_struct,
            &col_meta,
            &dirty,
            &extra_params,
            em.tbaa,
        ));
    }

    let l_call = em.next_lbl("cret_call");
    let l_done = em.next_lbl("cret_done");
    let _ = writeln!(em.out, "  br i1 {non_empty}, label %{l_call}, label %{l_done}");
    let _ = writeln!(em.out, "{l_call}:");
    let cols_p = em.next_tmp();
    let cols = em.next_tmp();
    let _ = writeln!(em.out, "  {cols_p} = getelementptr %slime.Columns, ptr {cptr}, i32 0, i32 0");
    let _ = writeln!(em.out, "  {cols} = load ptr, ptr {cols_p}{hdr_tbaa}");
    let mut call_args = Vec::with_capacity(col_meta.len() + 1 + extra_vals.len());
    for ci in 0..col_meta.len() {
        let cp = em.next_tmp();
        let col = em.next_tmp();
        let _ = writeln!(em.out, "  {cp} = getelementptr ptr, ptr {cols}, i32 {ci}");
        let _ = writeln!(em.out, "  {col} = load ptr, ptr {cp}{cols_tbaa}");
        call_args.push(format!("ptr {col}"));
    }
    call_args.push(format!("i32 {orig_len}"));
    call_args.extend(extra_vals);
    let new_len = em.next_tmp();
    let _ = writeln!(em.out, "  {new_len} = call i32 @{helper_name}({})", call_args.join(", "));
    let _ = writeln!(em.out, "  store i32 {new_len}, ptr {len_p}{hdr_tbaa}");
    let _ = writeln!(em.out, "  br label %{l_done}");
    let _ = writeln!(em.out, "{l_done}:");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_bitmask_compactor_fn(
    m: &Module,
    helper_name: &str,
    cb_name: &str,
    elem_ty: &Type,
    is_struct: bool,
    col_meta: &[(String, Type, u64)],
    dirty: &[bool],
    extra_params: &[(String, String)],
    tbaa: &crate::tbaa::Tbaa,
) -> String {
    let mut s = String::with_capacity(4096);
    let row_lty = llvm_type(m, elem_ty);
    let mut sig_params: Vec<String> = (0..col_meta.len())
        .map(|ci| format!("ptr noalias %c{ci}"))
        .collect();
    sig_params.push("i32 %orig_len".to_owned());
    for (p, _) in extra_params {
        sig_params.push(p.clone());
    }
    let _ = writeln!(s, "define internal i32 @{helper_name}({}) nounwind #0 {{", sig_params.join(", "));
    let _ = writeln!(s, "entry:");
    let _ = writeln!(s, "  %row_buf = alloca {row_lty}");
    let _ = writeln!(s, "  br label %chunk_hdr");

    // Outer 64-row chunk loop.
    let _ = writeln!(s, "chunk_hdr:");
    let _ = writeln!(s, "  %base = phi i32 [ 0, %entry ], [ %next_base, %chunk_latch ]");
    let _ = writeln!(s, "  %w = phi i32 [ 0, %entry ], [ %w_after, %chunk_latch ]");
    let _ = writeln!(s, "  %rem_total = sub i32 %orig_len, %base");
    let _ = writeln!(s, "  %is_full = icmp uge i32 %rem_total, 64");
    let _ = writeln!(s, "  %clen = select i1 %is_full, i32 64, i32 %rem_total");
    let _ = writeln!(s, "  %clen64 = zext i32 %clen to i64");
    let _ = writeln!(s, "  %sh_full = shl i64 1, %clen64");
    let _ = writeln!(s, "  %part_mask = sub i64 %sh_full, 1");
    let _ = writeln!(s, "  %full_mask = select i1 %is_full, i64 -1, i64 %part_mask");
    let _ = writeln!(s, "  br label %eval_hdr");

    // Inner branchless eval loop: computes 64-bit survival mask and updates dirty columns in place.
    let _ = writeln!(s, "eval_hdr:");
    let _ = writeln!(s, "  %j = phi i32 [ 0, %chunk_hdr ], [ %j_next, %eval_hdr ]");
    let _ = writeln!(s, "  %mask_acc = phi i64 [ 0, %chunk_hdr ], [ %mask_next, %eval_hdr ]");
    let _ = writeln!(s, "  %r_idx = add nuw i32 %base, %j");
    let _ = writeln!(s, "  %r64 = zext i32 %r_idx to i64");
    for (ci, (cty, orig_ty, _)) in col_meta.iter().enumerate() {
        let ctbaa = tbaa.col_suffix(ci, orig_ty);
        let _ = writeln!(s, "  %lep{ci} = getelementptr inbounds {cty}, ptr %c{ci}, i64 %r64");
        let _ = writeln!(s, "  %lv{ci} = load {cty}, ptr %lep{ci}{ctbaa}");
        if is_struct {
            let _ = writeln!(s, "  %fp{ci} = getelementptr {row_lty}, ptr %row_buf, i32 0, i32 {ci}");
            let _ = writeln!(s, "  store {cty} %lv{ci}, ptr %fp{ci}");
        } else {
            let _ = writeln!(s, "  store {cty} %lv{ci}, ptr %row_buf");
        }
    }
    let mut cb_args = Vec::with_capacity(1 + extra_params.len());
    cb_args.push("ptr %row_buf".to_owned());
    for (_, name) in extra_params {
        cb_args.push(name.clone());
    }
    let _ = writeln!(s, "  %keep = call i1 @{cb_name}({})", cb_args.join(", "));
    for (ci, ((cty, orig_ty, _), &is_dirty)) in col_meta.iter().zip(dirty.iter()).enumerate() {
        if !is_dirty {
            continue;
        }
        let ctbaa = tbaa.col_suffix(ci, orig_ty);
        if is_struct {
            let _ = writeln!(s, "  %sv{ci} = load {cty}, ptr %fp{ci}");
        } else {
            let _ = writeln!(s, "  %sv{ci} = load {cty}, ptr %row_buf");
        }
        let _ = writeln!(s, "  store {cty} %sv{ci}, ptr %lep{ci}{ctbaa}");
    }
    let _ = writeln!(s, "  %kb = zext i1 %keep to i64");
    let _ = writeln!(s, "  %j64 = zext i32 %j to i64");
    let _ = writeln!(s, "  %kbit = shl i64 %kb, %j64");
    let _ = writeln!(s, "  %mask_next = or i64 %mask_acc, %kbit");
    let _ = writeln!(s, "  %j_next = add nuw nsw i32 %j, 1");
    let _ = writeln!(s, "  %eval_more = icmp ult i32 %j_next, %clen");
    let _ = writeln!(s, "  br i1 %eval_more, label %eval_hdr, label %eval_done");

    // Fast path checks for all-alive prefix chunks and all-dead chunks.
    let _ = writeln!(s, "eval_done:");
    let _ = writeln!(s, "  %all_alive = icmp eq i64 %mask_next, %full_mask");
    let _ = writeln!(s, "  %in_prefix = icmp eq i32 %w, %base");
    let _ = writeln!(s, "  %skip_prefix = and i1 %all_alive, %in_prefix");
    let _ = writeln!(s, "  br i1 %skip_prefix, label %fast_alive, label %chk_dead");

    let _ = writeln!(s, "fast_alive:");
    let _ = writeln!(s, "  %w_alive = add i32 %w, %clen");
    let _ = writeln!(s, "  br label %chunk_latch");

    let _ = writeln!(s, "chk_dead:");
    let _ = writeln!(s, "  %all_dead = icmp eq i64 %mask_next, 0");
    let _ = writeln!(s, "  br i1 %all_dead, label %chunk_latch, label %cmp_prep");

    // If first dead row happens in this chunk, skip its surviving prefix in place.
    // Then pick cttz+memmove runs for clustered/sparse masks, or a branchless
    // scatter loop for high-transition alternating/random masks.
    let _ = writeln!(s, "cmp_prep:");
    let _ = writeln!(s, "  %inv_p = xor i64 %mask_next, -1");
    let _ = writeln!(s, "  %fz64 = call i64 @llvm.cttz.i64(i64 %inv_p, i1 false)");
    let _ = writeln!(s, "  %fz = trunc i64 %fz64 to i32");
    let _ = writeln!(s, "  %w_pref = add i32 %base, %fz");
    let _ = writeln!(s, "  %m_pref = lshr i64 %mask_next, %fz64");
    let _ = writeln!(s, "  %w_start = select i1 %in_prefix, i32 %w_pref, i32 %w");
    let _ = writeln!(s, "  %off_start = select i1 %in_prefix, i32 %fz, i32 0");
    let _ = writeln!(s, "  %m_start = select i1 %in_prefix, i64 %m_pref, i64 %mask_next");
    let _ = writeln!(s, "  %m_shr1 = lshr i64 %m_start, 1");
    let _ = writeln!(s, "  %m_xor = xor i64 %m_start, %m_shr1");
    let _ = writeln!(s, "  %trans = call i64 @llvm.ctpop.i64(i64 %m_xor)");
    let _ = writeln!(s, "  %dense_runs = icmp ugt i64 %trans, 16");
    let _ = writeln!(s, "  br i1 %dense_runs, label %scatter_hdr, label %run_hdr");

    // Branchless scatter loop for high-transition masks (e.g. 50% alternating/random).
    let _ = writeln!(s, "scatter_hdr:");
    let _ = writeln!(s, "  %sj = phi i32 [ %off_start, %cmp_prep ], [ %sj_next, %scatter_hdr ]");
    let _ = writeln!(s, "  %sw = phi i32 [ %w_start, %cmp_prep ], [ %sw_next, %scatter_hdr ]");
    let _ = writeln!(s, "  %sm = phi i64 [ %m_start, %cmp_prep ], [ %sm_next, %scatter_hdr ]");
    let _ = writeln!(s, "  %ssrc_idx = add i32 %base, %sj");
    let _ = writeln!(s, "  %ssrc64 = zext i32 %ssrc_idx to i64");
    let _ = writeln!(s, "  %sdst64 = zext i32 %sw to i64");
    for (ci, (cty, orig_ty, _)) in col_meta.iter().enumerate() {
        let ctbaa = tbaa.col_suffix(ci, orig_ty);
        let _ = writeln!(s, "  %ss{ci} = getelementptr inbounds {cty}, ptr %c{ci}, i64 %ssrc64");
        let _ = writeln!(s, "  %svx{ci} = load {cty}, ptr %ss{ci}{ctbaa}");
        let _ = writeln!(s, "  %sd{ci} = getelementptr inbounds {cty}, ptr %c{ci}, i64 %sdst64");
        let _ = writeln!(s, "  store {cty} %svx{ci}, ptr %sd{ci}{ctbaa}");
    }
    let _ = writeln!(s, "  %sbit64 = and i64 %sm, 1");
    let _ = writeln!(s, "  %sbit = trunc i64 %sbit64 to i32");
    let _ = writeln!(s, "  %sw_next = add i32 %sw, %sbit");
    let _ = writeln!(s, "  %sm_next = lshr i64 %sm, 1");
    let _ = writeln!(s, "  %sj_next = add nuw nsw i32 %sj, 1");
    let _ = writeln!(s, "  %smore = icmp ult i32 %sj_next, %clen");
    let _ = writeln!(s, "  br i1 %smore, label %scatter_hdr, label %chunk_latch");

    // Contiguous run compaction via cttz (scalar copy for 1-row runs, memmove for multi-row runs).
    let _ = writeln!(s, "run_hdr:");
    let _ = writeln!(s, "  %rm = phi i64 [ %m_start, %cmp_prep ], [ %rm_next, %run_latch ]");
    let _ = writeln!(s, "  %rw = phi i32 [ %w_start, %cmp_prep ], [ %rw_next, %run_latch ]");
    let _ = writeln!(s, "  %roff = phi i32 [ %off_start, %cmp_prep ], [ %roff_next, %run_latch ]");
    let _ = writeln!(s, "  %rm_nz = icmp ne i64 %rm, 0");
    let _ = writeln!(s, "  br i1 %rm_nz, label %run_body, label %chunk_latch");

    let _ = writeln!(s, "run_body:");
    let _ = writeln!(s, "  %skip64 = call i64 @llvm.cttz.i64(i64 %rm, i1 true)");
    let _ = writeln!(s, "  %skip = trunc i64 %skip64 to i32");
    let _ = writeln!(s, "  %rm_sh = lshr i64 %rm, %skip64");
    let _ = writeln!(s, "  %inv_r = xor i64 %rm_sh, -1");
    let _ = writeln!(s, "  %rlen64 = call i64 @llvm.cttz.i64(i64 %inv_r, i1 false)");
    let _ = writeln!(s, "  %rlen = trunc i64 %rlen64 to i32");
    let _ = writeln!(s, "  %src_off = add i32 %roff, %skip");
    let _ = writeln!(s, "  %src_idx = add i32 %base, %src_off");
    let _ = writeln!(s, "  %src64 = zext i32 %src_idx to i64");
    let _ = writeln!(s, "  %dst64 = zext i32 %rw to i64");
    let _ = writeln!(s, "  %is_one = icmp eq i32 %rlen, 1");
    let _ = writeln!(s, "  br i1 %is_one, label %copy_one, label %copy_run");

    let _ = writeln!(s, "copy_one:");
    for (ci, (cty, orig_ty, _)) in col_meta.iter().enumerate() {
        let ctbaa = tbaa.col_suffix(ci, orig_ty);
        let _ = writeln!(s, "  %os{ci} = getelementptr {cty}, ptr %c{ci}, i64 %src64");
        let _ = writeln!(s, "  %ov{ci} = load {cty}, ptr %os{ci}{ctbaa}");
        let _ = writeln!(s, "  %od{ci} = getelementptr {cty}, ptr %c{ci}, i64 %dst64");
        let _ = writeln!(s, "  store {cty} %ov{ci}, ptr %od{ci}{ctbaa}");
    }
    let _ = writeln!(s, "  br label %run_latch");

    let _ = writeln!(s, "copy_run:");
    for (ci, (cty, _, sz)) in col_meta.iter().enumerate() {
        let _ = writeln!(s, "  %rs{ci} = getelementptr {cty}, ptr %c{ci}, i64 %src64");
        let _ = writeln!(s, "  %rd{ci} = getelementptr {cty}, ptr %c{ci}, i64 %dst64");
        let _ = writeln!(s, "  %rb{ci} = mul i64 %rlen64, {sz}");
        let _ = writeln!(s, "  call void @llvm.memmove.p0.p0.i64(ptr %rd{ci}, ptr %rs{ci}, i64 %rb{ci}, i1 false)");
    }
    let _ = writeln!(s, "  br label %run_latch");

    let _ = writeln!(s, "run_latch:");
    let _ = writeln!(s, "  %rw_next = add i32 %rw, %rlen");
    let _ = writeln!(s, "  %step = add i32 %skip, %rlen");
    let _ = writeln!(s, "  %roff_next = add i32 %roff, %step");
    let _ = writeln!(s, "  %step64 = zext i32 %step to i64");
    let _ = writeln!(s, "  %rm_sh2 = lshr i64 %rm, %step64");
    let _ = writeln!(s, "  %step_done = icmp uge i32 %step, 64");
    let _ = writeln!(s, "  %rm_next = select i1 %step_done, i64 0, i64 %rm_sh2");
    let _ = writeln!(s, "  br label %run_hdr");

    let _ = writeln!(s, "chunk_latch:");
    let _ = writeln!(
        s,
        "  %w_after = phi i32 [ %w_alive, %fast_alive ], [ %w, %chk_dead ], [ %sw_next, %scatter_hdr ], [ %rw, %run_hdr ]"
    );
    let _ = writeln!(s, "  %next_base = add nuw i32 %base, %clen");
    let _ = writeln!(s, "  %more = icmp ult i32 %next_base, %orig_len");
    let _ = writeln!(s, "  br i1 %more, label %chunk_hdr, label %exit");

    let _ = writeln!(s, "exit:");
    let _ = writeln!(s, "  ret i32 %w_after");
    let _ = writeln!(s, "}}");
    let _ = writeln!(s);
    s
}

#[allow(clippy::too_many_arguments)]
fn emit_owned_retain_mut(
    em: &mut FnEmitter<'_>,
    cptr: &str,
    len_p: &str,
    orig_len: &str,
    non_empty: &str,
    etid: u32,
    elem_ty: &Type,
    callback: &slime_mir::FuncId,
    extra_vals: &[String],
) -> Result<(), CodegenError> {
    let row_lty = llvm_type(em.m, elem_ty);
    let cb_name = em.m.functions[callback.index()].name.clone();
    let row_buf = em.next_tmp();
    let _ = writeln!(em.scratch, "  {row_buf} = alloca {row_lty}");

    let l_pre = em.next_lbl("cret_own_pre");
    let l_hdr = em.next_lbl("cret_own_hdr");
    let l_keep = em.next_lbl("cret_own_keep");
    let l_drop = em.next_lbl("cret_own_drop");
    let l_latch = em.next_lbl("cret_own_latch");
    let l_commit = em.next_lbl("cret_own_commit");
    let l_done = em.next_lbl("cret_own_done");

    let _ = writeln!(em.out, "  br label %{l_pre}");
    let _ = writeln!(em.out, "{l_pre}:");
    let _ = writeln!(em.out, "  br i1 {non_empty}, label %{l_hdr}, label %{l_done}");
    let _ = writeln!(em.out, "{l_hdr}:");
    let r = em.next_tmp();
    let w = em.next_tmp();
    let rv = em.next_tmp();
    let r_next = em.next_tmp();
    let w_next = em.next_tmp();
    let _ = writeln!(em.out, "  {r} = phi i32 [ 0, %{l_pre} ], [ {r_next}, %{l_latch} ]");
    let _ = writeln!(em.out, "  {w} = phi i32 [ 0, %{l_pre} ], [ {w_next}, %{l_latch} ]");
    let _ = writeln!(em.out, "  {rv} = call {row_lty} @__slime_col{etid}_read_at(ptr {cptr}, i32 {r})");
    let _ = writeln!(em.out, "  store {row_lty} {rv}, ptr {row_buf}");
    let mut cb_args = Vec::with_capacity(1 + extra_vals.len());
    cb_args.push(format!("ptr {row_buf}"));
    cb_args.extend(extra_vals.iter().cloned());
    let keep = em.next_tmp();
    let _ = writeln!(em.out, "  {keep} = call i1 @{cb_name}({})", cb_args.join(", "));
    let _ = writeln!(em.out, "  br i1 {keep}, label %{l_keep}, label %{l_drop}");

    let _ = writeln!(em.out, "{l_keep}:");
    let uv = em.next_tmp();
    let _ = writeln!(em.out, "  {uv} = load {row_lty}, ptr {row_buf}");
    let _ = writeln!(em.out, "  call void @__slime_col{etid}_write_at(ptr {cptr}, i32 {w}, {row_lty} {uv})");
    let w_inc = em.next_tmp();
    let _ = writeln!(em.out, "  {w_inc} = add i32 {w}, 1");
    let _ = writeln!(em.out, "  br label %{l_latch}");

    let _ = writeln!(em.out, "{l_drop}:");
    em.emit_table_drops(&row_buf, elem_ty);
    let _ = writeln!(em.out, "  br label %{l_latch}");

    let _ = writeln!(em.out, "{l_latch}:");
    let more = em.next_tmp();
    let _ = writeln!(em.out, "  {w_next} = phi i32 [ {w_inc}, %{l_keep} ], [ {w}, %{l_drop} ]");
    let _ = writeln!(em.out, "  {r_next} = add nuw i32 {r}, 1");
    let _ = writeln!(em.out, "  {more} = icmp ult i32 {r_next}, {orig_len}");
    let _ = writeln!(em.out, "  br i1 {more}, label %{l_hdr}, label %{l_commit}");

    let _ = writeln!(em.out, "{l_commit}:");
    let _ = writeln!(em.out, "  store i32 {w_next}, ptr {len_p}{}", em.tbaa.hdr_suffix());
    let _ = writeln!(em.out, "  br label %{l_done}");

    let _ = writeln!(em.out, "{l_done}:");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_columns_with_at(
    em: &mut FnEmitter<'_>,
    columns: &Place,
    index: &Operand,
    mutable: bool,
    callback: &slime_mir::FuncId,
    extra_args: &[Operand],
    dst: Option<&Place>,
) -> Result<(), CodegenError> {
    let (cptr, Type::Columns(etid)) = em.emit_place_ptr(columns)? else {
        return Err(CodegenError::new("ColumnsWithAt expects Columns"));
    };
    let elem_ty = em.m.table_types[etid.index()].elem_ty.clone();
    let row_lty = llvm_type(em.m, &elem_ty);
    let cb = &em.m.functions[callback.index()];
    let cb_name = cb.name.clone();
    let ret_ty = cb.ret_ty.clone();
    let (idx, _) = em.eval_operand(index)?;
    let mut cb_args = Vec::with_capacity(1 + extra_args.len());
    let row_buf = em.next_tmp();
    let _ = writeln!(em.scratch, "  {row_buf} = alloca {row_lty}");
    cb_args.push(format!("ptr {row_buf}"));
    for ea in extra_args {
        let (v, t) = em.eval_operand(ea)?;
        cb_args.push(format!("{} {v}", llvm_type(em.m, &t)));
    }
    em.emit_columns_bounds_check(&cptr, &idx);
    let rv = em.next_tmp();
    let _ = writeln!(
        em.out,
        "  {rv} = call {row_lty} @__slime_col{}_read_at(ptr {cptr}, i32 {idx})",
        etid.0
    );
    let _ = writeln!(em.out, "  store {row_lty} {rv}, ptr {row_buf}");
    let res_val = if ret_ty == Type::Unit {
        let _ = writeln!(em.out, "  call void @{cb_name}({})", cb_args.join(", "));
        None
    } else {
        let res = em.next_tmp();
        let ret_lty = llvm_type(em.m, &ret_ty);
        let _ = writeln!(em.out, "  {res} = call {ret_lty} @{cb_name}({})", cb_args.join(", "));
        Some((res, ret_lty))
    };
    if mutable {
        let uv = em.next_tmp();
        let _ = writeln!(em.out, "  {uv} = load {row_lty}, ptr {row_buf}");
        let _ = writeln!(
            em.out,
            "  call void @__slime_col{}_write_at(ptr {cptr}, i32 {idx}, {row_lty} {uv})",
            etid.0
        );
    }
    if let (Some(d), Some((res, ret_lty))) = (dst, res_val) {
        let (dptr, _) = em.emit_place_ptr(d)?;
        let _ = writeln!(em.out, "  store {ret_lty} {res}, ptr {dptr}");
    }
    Ok(())
}
