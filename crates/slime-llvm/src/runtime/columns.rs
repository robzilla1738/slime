//! Handle-free SoA `columns<T>` LLVM IR emission and SIMD-friendly two-cursor
//! `u64` bitmask compactor for `columns<T>.retain_mut`.
//!
//! Layout invariant:
//! - `%slime.Columns = type { ptr, i32, i32 }` (`cols`, `len`, `cap` — 16 B on 64-bit, 12 B on wasm32).
//! - Zero slot map, zero generation array, zero reverse index, zero free list.
//! - Each column buffer `col[i]` is a separate `__slime_alloc` allocation, so
//!   `noalias` column parameters and disjoint `!tbaa !slime_tbl_col_{i}` tags
//!   are sound and let LLVM vectorize `retain_mut` cleanly.

use super::super::*;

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
            let shape = match elem_ty {
                Type::Struct(id) => field_narrow_shape(m, *id, i, target),
                _ => None,
            };
            let (sz, _) = shaped_storage_layout(m, &ty, target, shape.as_ref());
            (shaped_storage_type(m, &ty, shape.as_ref()), ty, sz as u64)
        })
        .collect();
    (row_ty, is_struct, cols)
}

fn field_path(col: &TableCol) -> String {
    match col.vec_lane {
        Some((lane, _)) => format!("{}, {lane}", col.field_idx),
        None => col.field_idx.to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_helpers_for_type(
    out: &mut String,
    m: &Module,
    etid: u32,
    target: Target,
    tbaa: &crate::tbaa::Tbaa,
    emit_table_conv: bool,
    trap_mode: TrapMode,
    layout: &[TableCol],
) -> Result<(), CodegenError> {
    let tt = &m.table_types[etid as usize];
    if tt.buffer.is_some() {
        return Err(CodegenError::new("columns<T> cannot use a contiguous buffer layout"));
    }
    let hdr_tbaa = tbaa.hdr_suffix();
    let cols_tbaa = tbaa.cols_suffix();
    let row_ty = llvm_type(m, &tt.elem_ty);
    let is_struct = matches!(tt.elem_ty, Type::Struct(_));
    let col_meta: Vec<_> = layout.iter().map(|col| {
        let (sz, _) = shaped_storage_layout(m, &col.ty, target, col.shape.as_ref());
        (shaped_storage_type(m, &col.ty, col.shape.as_ref()), col.ty.clone(), sz as u64)
    }).collect();
    let col_count = col_meta.len();
    let has_nonzero_col = col_meta.iter().any(|(_, _, sz)| *sz > 0);
    let ptr_bytes = if target == Target::Wasm32 { 4 } else { 8 };

    // 1. new(i32 %cap) -> %slime.Columns (zero allocations when cap == 0 or all columns are ZST).
    let _ = writeln!(
        out,
        "define internal %slime.Columns @__slime_col{etid}_new(i32 %cap) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    if !has_nonzero_col {
        let _ = writeln!(out, "  %h0 = insertvalue %slime.Columns zeroinitializer, i32 %cap, 2");
        let _ = writeln!(out, "  ret %slime.Columns %h0");
    } else {
        let _ = writeln!(out, "  %is_z = icmp eq i32 %cap, 0");
        let _ = writeln!(out, "  br i1 %is_z, label %empty, label %alloc");
        let _ = writeln!(out, "empty:");
        let _ = writeln!(out, "  ret %slime.Columns zeroinitializer");
        let _ = writeln!(out, "alloc:");
        let _ = writeln!(out, "  %cols = call ptr @__slime_alloc(i64 {})", col_count * ptr_bytes);
        let _ = writeln!(out, "  %cap64 = zext i32 %cap to i64");
        for (ci, (_, _, sz)) in col_meta.iter().enumerate() {
            let _ = writeln!(out, "  %cp{ci} = getelementptr ptr, ptr %cols, i32 {ci}");
            if *sz == 0 {
                let _ = writeln!(out, "  store ptr null, ptr %cp{ci}{cols_tbaa}");
            } else {
                let _ = writeln!(out, "  %cb{ci} = mul i64 %cap64, {sz}");
                let _ = writeln!(out, "  %c{ci} = call ptr @__slime_alloc(i64 %cb{ci})");
                let _ = writeln!(out, "  store ptr %c{ci}, ptr %cp{ci}{cols_tbaa}");
            }
        }
        let _ = writeln!(out, "  %h0 = insertvalue %slime.Columns undef, ptr %cols, 0");
        let _ = writeln!(out, "  %h1 = insertvalue %slime.Columns %h0, i32 0, 1");
        let _ = writeln!(out, "  %h2 = insertvalue %slime.Columns %h1, i32 %cap, 2");
        let _ = writeln!(out, "  ret %slime.Columns %h2");
    }
    let _ = writeln!(out, "}}");

    // 1b. try_reserve(ptr %c, i32 %add) -> i1 (atomic two-phase growth with rollback on OOM).
    let _ = writeln!(
        out,
        "define internal i1 @__slime_col{etid}_try_reserve(ptr %c, i32 %add) nounwind #0 {{"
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
    let _ = writeln!(out, "chk:");
    let _ = writeln!(out, "  %need_grow = icmp ugt i32 %needed, %cap");
    let _ = writeln!(out, "  br i1 %need_grow, label %grow, label %ok");
    let _ = writeln!(out, "grow:");
    let _ = writeln!(out, "  %cap_z = icmp eq i32 %cap, 0");
    let _ = writeln!(out, "  %twice_r = call {{ i32, i1 }} @llvm.umul.with.overflow.i32(i32 %cap, i32 2)");
    let _ = writeln!(out, "  %twice = extractvalue {{ i32, i1 }} %twice_r, 0");
    let _ = writeln!(out, "  %twice_ovf = extractvalue {{ i32, i1 }} %twice_r, 1");
    let _ = writeln!(out, "  %base_cap = select i1 %cap_z, i32 4, i32 %twice");
    let _ = writeln!(out, "  %gt = icmp ugt i32 %base_cap, %needed");
    let _ = writeln!(out, "  %ncap0 = select i1 %gt, i32 %base_cap, i32 %needed");
    let _ = writeln!(out, "  %ncap = select i1 %twice_ovf, i32 %needed, i32 %ncap0");
    if !has_nonzero_col {
        let _ = writeln!(out, "  store i32 %ncap, ptr %cap_p{hdr_tbaa}");
        let _ = writeln!(out, "  br label %ok");
    } else {
        let nz_cols: Vec<(usize, u64)> = col_meta
            .iter()
            .enumerate()
            .filter_map(|(ci, (_, _, sz))| (*sz > 0).then_some((ci, *sz)))
            .collect();
        let _ = writeln!(out, "  %ncap64 = zext i32 %ncap to i64");
        let _ = writeln!(out, "  %cols_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 0");
        let _ = writeln!(out, "  %old_cols = load ptr, ptr %cols_p{hdr_tbaa}");
        let _ = writeln!(out, "  %was_null = icmp eq ptr %old_cols, null");
        let _ = writeln!(out, "  br i1 %was_null, label %fresh_hdr, label %realloc_0");
        let _ = writeln!(out, "fresh_hdr:");
        let _ = writeln!(out, "  %fcols = call ptr @__slime_try_alloc(i64 {})", col_count * ptr_bytes);
        let _ = writeln!(out, "  %fcols_null = icmp eq ptr %fcols, null");
        let _ = writeln!(out, "  br i1 %fcols_null, label %fail, label %fresh_0");
        for (pos, &(ci, sz)) in nz_cols.iter().enumerate() {
            let next_lbl = if pos + 1 < nz_cols.len() {
                format!("fresh_{}", pos + 1)
            } else {
                "fresh_commit".to_owned()
            };
            let _ = writeln!(out, "fresh_{pos}:");
            crate::limits::emit_checked_mul_bytes(
                out,
                &format!("fb_{ci}"),
                "%ncap64",
                sz,
                &format!("%fb{ci}"),
                &format!("fresh_rb_{pos}"),
                &format!("fresh_ok_{pos}"),
            );
            let _ = writeln!(out, "  %fc{ci} = call ptr @__slime_try_alloc(i64 %fb{ci})");
            let _ = writeln!(out, "  %fc_null_{ci} = icmp eq ptr %fc{ci}, null");
            let _ = writeln!(out, "  br i1 %fc_null_{ci}, label %fresh_rb_{pos}, label %{next_lbl}");
            let _ = writeln!(out, "fresh_rb_{pos}:");
            for &(prev_ci, _) in &nz_cols[..pos] {
                let _ = writeln!(out, "  call void @__slime_free(ptr %fc{prev_ci})");
            }
            let _ = writeln!(out, "  call void @__slime_free(ptr %fcols)");
            let _ = writeln!(out, "  br label %fail");
        }
        let _ = writeln!(out, "fresh_commit:");
        for (ci, (_, _, sz)) in col_meta.iter().enumerate() {
            let _ = writeln!(out, "  %fcp{ci} = getelementptr ptr, ptr %fcols, i32 {ci}");
            if *sz == 0 {
                let _ = writeln!(out, "  store ptr null, ptr %fcp{ci}{cols_tbaa}");
            } else {
                let _ = writeln!(out, "  store ptr %fc{ci}, ptr %fcp{ci}{cols_tbaa}");
            }
        }
        let _ = writeln!(out, "  store ptr %fcols, ptr %cols_p{hdr_tbaa}");
        let _ = writeln!(out, "  store i32 %ncap, ptr %cap_p{hdr_tbaa}");
        let _ = writeln!(out, "  br label %ok");

        for (pos, &(ci, sz)) in nz_cols.iter().enumerate() {
            let next_lbl = if pos + 1 < nz_cols.len() {
                format!("realloc_{}", pos + 1)
            } else {
                "realloc_commit".to_owned()
            };
            let _ = writeln!(out, "realloc_{pos}:");
            crate::limits::emit_checked_mul_bytes(
                out,
                &format!("nb_{ci}"),
                "%ncap64",
                sz,
                &format!("%nb{ci}"),
                &format!("realloc_rb_{pos}"),
                &format!("realloc_ok_{pos}"),
            );
            let _ = writeln!(out, "  %new{ci} = call ptr @__slime_try_alloc(i64 %nb{ci})");
            let _ = writeln!(out, "  %new_null_{ci} = icmp eq ptr %new{ci}, null");
            let _ = writeln!(out, "  br i1 %new_null_{ci}, label %realloc_rb_{pos}, label %{next_lbl}");
            let _ = writeln!(out, "realloc_rb_{pos}:");
            for &(prev_ci, _) in &nz_cols[..pos] {
                let _ = writeln!(out, "  call void @__slime_free(ptr %new{prev_ci})");
            }
            let _ = writeln!(out, "  br label %fail");
        }
        let _ = writeln!(out, "realloc_commit:");
        let _ = writeln!(out, "  %len64 = zext i32 %len to i64");
        for &(ci, sz) in &nz_cols {
            let _ = writeln!(out, "  %cp{ci} = getelementptr ptr, ptr %old_cols, i32 {ci}");
            let _ = writeln!(out, "  %old{ci} = load ptr, ptr %cp{ci}{cols_tbaa}");
            let _ = writeln!(out, "  %ob{ci} = mul i64 %len64, {sz}");
            let _ = writeln!(out, "  call void @llvm.memcpy.p0.p0.i64(ptr %new{ci}, ptr %old{ci}, i64 %ob{ci}, i1 false)");
            let _ = writeln!(out, "  call void @__slime_free(ptr %old{ci})");
            let _ = writeln!(out, "  store ptr %new{ci}, ptr %cp{ci}{cols_tbaa}");
        }
        let _ = writeln!(out, "  store i32 %ncap, ptr %cap_p{hdr_tbaa}");
        let _ = writeln!(out, "  br label %ok");
    }
    let _ = writeln!(out, "ok:");
    let _ = writeln!(out, "  ret i1 true");
    let _ = writeln!(out, "fail:");
    let _ = writeln!(out, "  ret i1 false");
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
    if !has_nonzero_col {
        let _ = writeln!(out, "  store i32 %ncap, ptr %cap_p{hdr_tbaa}");
        let _ = writeln!(out, "  br label %done");
    } else {
        let _ = writeln!(out, "  %ncap64 = zext i32 %ncap to i64");
        let _ = writeln!(out, "  %cols_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 0");
        let _ = writeln!(out, "  %old_cols = load ptr, ptr %cols_p{hdr_tbaa}");
        let _ = writeln!(out, "  %was_null = icmp eq ptr %old_cols, null");
        let _ = writeln!(out, "  br i1 %was_null, label %alloc_fresh, label %realloc_cols");
        let _ = writeln!(out, "alloc_fresh:");
        let _ = writeln!(out, "  %fcols = call ptr @__slime_alloc(i64 {})", col_count * ptr_bytes);
        for (ci, (_, _, sz)) in col_meta.iter().enumerate() {
            let _ = writeln!(out, "  %fcp{ci} = getelementptr ptr, ptr %fcols, i32 {ci}");
            if *sz == 0 {
                let _ = writeln!(out, "  store ptr null, ptr %fcp{ci}{cols_tbaa}");
            } else {
                let _ = writeln!(out, "  %fb{ci} = mul i64 %ncap64, {sz}");
                let _ = writeln!(out, "  %fc{ci} = call ptr @__slime_alloc(i64 %fb{ci})");
                let _ = writeln!(out, "  store ptr %fc{ci}, ptr %fcp{ci}{cols_tbaa}");
            }
        }
        let _ = writeln!(out, "  store ptr %fcols, ptr %cols_p{hdr_tbaa}");
        let _ = writeln!(out, "  store i32 %ncap, ptr %cap_p{hdr_tbaa}");
        let _ = writeln!(out, "  br label %done");
        // Phase 1: allocate all replacement buffers before copying, freeing, or mutating headers.
        let _ = writeln!(out, "realloc_cols:");
        let _ = writeln!(out, "  %len64 = zext i32 %len to i64");
        for (ci, (_, _, sz)) in col_meta.iter().enumerate() {
            if *sz == 0 {
                continue;
            }
            let _ = writeln!(out, "  %cp{ci} = getelementptr ptr, ptr %old_cols, i32 {ci}");
            let _ = writeln!(out, "  %old{ci} = load ptr, ptr %cp{ci}{cols_tbaa}");
            let _ = writeln!(out, "  %nb{ci} = mul i64 %ncap64, {sz}");
            let _ = writeln!(out, "  %new{ci} = call ptr @__slime_alloc(i64 %nb{ci})");
        }
        // Phase 2: commit all copies, frees, and pointer updates.
        for (ci, (_, _, sz)) in col_meta.iter().enumerate() {
            if *sz == 0 {
                continue;
            }
            let _ = writeln!(out, "  %ob{ci} = mul i64 %len64, {sz}");
            let _ = writeln!(out, "  call void @llvm.memcpy.p0.p0.i64(ptr %new{ci}, ptr %old{ci}, i64 %ob{ci}, i1 false)");
            let _ = writeln!(out, "  call void @__slime_free(ptr %old{ci})");
            let _ = writeln!(out, "  store ptr %new{ci}, ptr %cp{ci}{cols_tbaa}");
        }
        let _ = writeln!(out, "  store i32 %ncap, ptr %cap_p{hdr_tbaa}");
        let _ = writeln!(out, "  br label %done");
    }
    let _ = writeln!(out, "done:");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");

    // 3. write_at(ptr %c, i32 %idx, row_ty %val)
    let _ = writeln!(
        out,
        "define internal void @__slime_col{etid}_write_at(ptr %c, i32 %idx, {row_ty} %val) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    if has_nonzero_col {
        let _ = writeln!(out, "  %idx64 = zext i32 %idx to i64");
        let _ = writeln!(out, "  %cols_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 0");
        let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p{hdr_tbaa}");
        for (ci, (cty, orig_ty, sz)) in col_meta.iter().enumerate() {
            if *sz == 0 {
                continue;
            }
            let ctbaa = tbaa.col_suffix(ci, orig_ty);
            let _ = writeln!(out, "  %cp{ci} = getelementptr ptr, ptr %cols, i32 {ci}");
            let _ = writeln!(out, "  %c{ci} = load ptr, ptr %cp{ci}{cols_tbaa}");
            let _ = writeln!(out, "  %ep{ci} = getelementptr inbounds {cty}, ptr %c{ci}, i64 %idx64");
            let fv = if is_struct {
                let _ = writeln!(out, "  %f{ci} = extractvalue {row_ty} %val, {}", field_path(&layout[ci]));
                format!("%f{ci}")
            } else {
                "%val".to_owned()
            };
            let _ = writeln!(out, "  store {cty} {fv}, ptr %ep{ci}{ctbaa}");
        }
    }
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");

    // 4. read_at(ptr %c, i32 %idx) -> row_ty
    let _ = writeln!(
        out,
        "define internal {row_ty} @__slime_col{etid}_read_at(ptr %c, i32 %idx) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    if !has_nonzero_col {
        let _ = writeln!(out, "  ret {row_ty} zeroinitializer");
    } else {
        let _ = writeln!(out, "  %idx64 = zext i32 %idx to i64");
        let _ = writeln!(out, "  %cols_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 0");
        let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p{hdr_tbaa}");
        let mut vals = Vec::with_capacity(col_meta.len());
        for (ci, (cty, orig_ty, sz)) in col_meta.iter().enumerate() {
            if *sz == 0 {
                vals.push("zeroinitializer".to_owned());
                continue;
            }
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
                let _ = writeln!(out, "  %agg{ci} = insertvalue {row_ty} {cur}, {} {v}, {}", col_meta[ci].0, field_path(&layout[ci]));
                cur = format!("%agg{ci}");
            }
            let _ = writeln!(out, "  ret {row_ty} {cur}");
        } else {
            let _ = writeln!(out, "  ret {row_ty} {}", vals[0]);
        }
    }
    let _ = writeln!(out, "}}");

    // 5. push(ptr %c, row_ty %val) — frameless fast path for <= 4 non-zero columns (avoids ldp STLF stall);
    // wider structs keep the compact reserve + write_at body to prevent code-size bloat.
    let cold_true = tbaa.cold_trap_true();
    let nonzero_cols = col_meta.iter().filter(|(_, _, sz)| *sz != 0).count();
    if nonzero_cols <= 4 {
        let _ = writeln!(
            out,
            "define internal void @__slime_col{etid}_push_slow(ptr %c, {row_ty} %val) cold noinline nounwind #0 {{"
        );
        let _ = writeln!(out, "entry:");
        let _ = writeln!(out, "  call void @__slime_col{etid}_reserve(ptr %c, i32 1)");
        let _ = writeln!(out, "  %len_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 1");
        let _ = writeln!(out, "  %len = load i32, ptr %len_p{hdr_tbaa}");
        let _ = writeln!(out, "  call void @__slime_col{etid}_write_at(ptr %c, i32 %len, {row_ty} %val)");
        let _ = writeln!(out, "  %nlen = add nuw i32 %len, 1");
        let _ = writeln!(out, "  store i32 %nlen, ptr %len_p{hdr_tbaa}");
        let _ = writeln!(out, "  ret void");
        let _ = writeln!(out, "}}");
        let _ = writeln!(
            out,
            "define internal void @__slime_col{etid}_push(ptr %c, {row_ty} %val) nounwind #0 {{"
        );
        let _ = writeln!(out, "entry:");
        let _ = writeln!(out, "  %len_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 1");
        let _ = writeln!(out, "  %len = load i32, ptr %len_p{hdr_tbaa}");
        let _ = writeln!(out, "  %nlen = add i32 %len, 1");
        let _ = writeln!(out, "  %ov = icmp ult i32 %nlen, %len");
        let _ = writeln!(out, "  br i1 %ov, label %grow, label %chk_cap{cold_true}");
        let _ = writeln!(out, "chk_cap:");
        let _ = writeln!(out, "  %cap_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 2");
        let _ = writeln!(out, "  %cap = load i32, ptr %cap_p{hdr_tbaa}");
        let _ = writeln!(out, "  %full = icmp ugt i32 %nlen, %cap");
        let _ = writeln!(out, "  br i1 %full, label %grow, label %ins{cold_true}");
        let _ = writeln!(out, "grow:");
        let _ = writeln!(out, "  tail call void @__slime_col{etid}_push_slow(ptr %c, {row_ty} %val)");
        let _ = writeln!(out, "  ret void");
        let _ = writeln!(out, "ins:");
        if has_nonzero_col {
            let _ = writeln!(out, "  %cols_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 0");
            let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p{hdr_tbaa}");
            let _ = writeln!(out, "  %idx64 = zext i32 %len to i64");
            for (ci, (cty, orig_ty, sz)) in col_meta.iter().enumerate() {
                if *sz == 0 {
                    continue;
                }
                let ctbaa = tbaa.col_suffix(ci, orig_ty);
                let _ = writeln!(out, "  %cp{ci} = getelementptr inbounds ptr, ptr %cols, i32 {ci}");
                let _ = writeln!(out, "  %c{ci} = load ptr, ptr %cp{ci}{cols_tbaa}");
                let _ = writeln!(out, "  %ep{ci} = getelementptr inbounds {cty}, ptr %c{ci}, i64 %idx64");
                let fv = if is_struct {
                    let _ = writeln!(out, "  %f{ci} = extractvalue {row_ty} %val, {}", field_path(&layout[ci]));
                    format!("%f{ci}")
                } else {
                    "%val".to_owned()
                };
                let _ = writeln!(out, "  store {cty} {fv}, ptr %ep{ci}{ctbaa}");
            }
        }
        let _ = writeln!(out, "  store i32 %nlen, ptr %len_p{hdr_tbaa}");
        let _ = writeln!(out, "  ret void");
        let _ = writeln!(out, "}}");
    } else {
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
    }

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
    if has_nonzero_col {
        let _ = writeln!(out, "  %cols_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 0");
        let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p{hdr_tbaa}");
        let _ = writeln!(
            out,
            "  call void @llvm.assume(i1 true) [ \"nonnull\"(ptr %cols), \"dereferenceable\"(ptr %cols, i64 {}) ]",
            col_count * ptr_bytes
        );
        let _ = writeln!(out, "  %idx64 = zext i32 %len to i64");
        for (ci, (cty, orig_ty, sz)) in col_meta.iter().enumerate() {
            if *sz == 0 {
                continue;
            }
            let ctbaa = tbaa.col_suffix(ci, orig_ty);
            let _ = writeln!(out, "  %cp{ci} = getelementptr inbounds ptr, ptr %cols, i32 {ci}");
            let _ = writeln!(out, "  %c{ci} = load ptr, ptr %cp{ci}{cols_tbaa}");
            let _ = writeln!(out, "  %ep{ci} = getelementptr inbounds {cty}, ptr %c{ci}, i64 %idx64");
            let fv = if is_struct {
                let _ = writeln!(out, "  %f{ci} = extractvalue {row_ty} %val, {}", field_path(&layout[ci]));
                format!("%f{ci}")
            } else {
                "%val".to_owned()
            };
            let _ = writeln!(out, "  store {cty} {fv}, ptr %ep{ci}{ctbaa}");
        }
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
    if has_nonzero_col {
        let _ = writeln!(out, "  %cols_p = getelementptr %slime.Columns, ptr %c, i32 0, i32 0");
        let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p{hdr_tbaa}");
        let _ = writeln!(out, "  %idx64 = zext i32 %idx to i64");
        let _ = writeln!(out, "  %src64 = add i64 %idx64, 1");
        let _ = writeln!(out, "  %tail64 = zext i32 %tail to i64");
        for (ci, (cty, _, sz)) in col_meta.iter().enumerate() {
            if *sz == 0 {
                continue;
            }
            let _ = writeln!(out, "  %cp{ci} = getelementptr ptr, ptr %cols, i32 {ci}");
            let _ = writeln!(out, "  %c{ci} = load ptr, ptr %cp{ci}{cols_tbaa}");
            let _ = writeln!(out, "  %dp{ci} = getelementptr {cty}, ptr %c{ci}, i64 %idx64");
            let _ = writeln!(out, "  %sp{ci} = getelementptr {cty}, ptr %c{ci}, i64 %src64");
            let _ = writeln!(out, "  %mb{ci} = mul i64 %tail64, {sz}");
            let _ = writeln!(out, "  call void @llvm.memmove.p0.p0.i64(ptr %dp{ci}, ptr %sp{ci}, i64 %mb{ci}, i1 false)");
        }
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
        if !has_nonzero_col {
            let _ = writeln!(out, "  br label %have_cols");
            let _ = writeln!(out, "alloc_cols:");
            let _ = writeln!(out, "  br label %have_cols");
            let _ = writeln!(out, "have_cols:");
            let _ = writeln!(out, "  %cols = phi ptr [ null, %entry ], [ null, %alloc_cols ]");
        } else {
            let _ = writeln!(out, "  %null_cols = icmp eq ptr %cols0, null");
            let _ = writeln!(out, "  br i1 %null_cols, label %alloc_cols, label %have_cols");
            let _ = writeln!(out, "alloc_cols:");
            let _ = writeln!(out, "  %fcols = call ptr @__slime_alloc(i64 {})", col_count * ptr_bytes);
            for (ci, (_, _, sz)) in col_meta.iter().enumerate() {
                let _ = writeln!(out, "  %fcp{ci} = getelementptr ptr, ptr %fcols, i32 {ci}");
                if *sz == 0 {
                    let _ = writeln!(out, "  store ptr null, ptr %fcp{ci}{cols_tbaa}");
                } else {
                    let _ = writeln!(out, "  %fb{ci} = mul i64 %cap64, {sz}");
                    let _ = writeln!(out, "  %fc{ci} = call ptr @__slime_alloc(i64 %fb{ci})");
                    let _ = writeln!(out, "  store ptr %fc{ci}, ptr %fcp{ci}{cols_tbaa}");
                }
            }
            let _ = writeln!(out, "  br label %have_cols");
            let _ = writeln!(out, "have_cols:");
            let _ = writeln!(out, "  %cols = phi ptr [ %cols0, %entry ], [ %fcols, %alloc_cols ]");
        }
        let _ = writeln!(out, "  %sb = mul i64 %cap64, 12");
        let _ = writeln!(out, "  %slots = call ptr @__slime_alloc(i64 %sb)");
        let _ = writeln!(out, "  %db = mul i64 %cap64, 4");
        super::tables::emit_new_reverse_index(out);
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
    let touched = slime_mir::analyze_field_usage(em.m, &elem_ty, &[cb]).touched_fields();
    let has_nonzero_col = col_meta.iter().any(|(_, _, sz)| *sz > 0);
    let helper_name = format!("__slime_col{}_retain_{}", etid.0, callback.0);
    if !pending_retain_fns.iter().any(|s| s.starts_with(&format!("define internal i32 @{helper_name}("))) {
        // The owned-row path above always runs destructors. Only skip the
        // rejected rows of a proven, nontrapping, field-local callback.
        let predicate = if is_struct && em.tbaa.column_loops.is_some()
            && em.opts.trap_mode != TrapMode::TrapSite
        {
            table_retain::column_predicate(cb, &col_meta, &extra_params, em.tbaa, pending_retain_fns)
        } else {
            None
        };
        pending_retain_fns.push(build_bitmask_compactor_fn(
            em.m,
            &helper_name,
            predicate.as_deref(),
            &cb_name,
            &elem_ty,
            is_struct,
            &col_meta,
            &dirty,
            &touched,
            &extra_params,
            em.tbaa,
            em.opts.opt_level == OptLevel::O3 && is_aarch64_native(em.opts),
        ));
    }

    let l_call = em.next_lbl("cret_call");
    let l_done = em.next_lbl("cret_done");
    let _ = writeln!(em.out, "  br i1 {non_empty}, label %{l_call}, label %{l_done}");
    let _ = writeln!(em.out, "{l_call}:");
    let mut call_args = Vec::with_capacity(col_meta.len() + 1 + extra_vals.len());
    if has_nonzero_col {
        let cols_p = em.next_tmp();
        let cols = em.next_tmp();
        let _ = writeln!(em.out, "  {cols_p} = getelementptr %slime.Columns, ptr {cptr}, i32 0, i32 0");
        let _ = writeln!(em.out, "  {cols} = load ptr, ptr {cols_p}{hdr_tbaa}");
        for (ci, (_, _, sz)) in col_meta.iter().enumerate() {
            if *sz == 0 {
                call_args.push("ptr null".to_owned());
                continue;
            }
            let cp = em.next_tmp();
            let col = em.next_tmp();
            let _ = writeln!(em.out, "  {cp} = getelementptr ptr, ptr {cols}, i32 {ci}");
            let _ = writeln!(em.out, "  {col} = load ptr, ptr {cp}{cols_tbaa}");
            call_args.push(format!("ptr {col}"));
        }
    } else {
        for _ in 0..col_meta.len() {
            call_args.push("ptr null".to_owned());
        }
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

// Only the outer chunk advance is common to every lowering. Its step
// is bounded by orig_len - base. Leave the interchangeable mask, lane
// and scatter arithmetic plain so vectorization cannot add overflow
// assumptions that the scalar loop did not make.
#[allow(clippy::too_many_arguments)]
fn build_bitmask_compactor_fn(
    m: &Module,
    helper_name: &str,
    predicate: Option<&str>,
    cb_name: &str,
    elem_ty: &Type,
    is_struct: bool,
    col_meta: &[(String, Type, u64)],
    dirty: &[bool],
    touched: &[bool],
    extra_params: &[(String, String)],
    tbaa: &crate::tbaa::Tbaa,
    scan_bits: bool,
) -> String {
    let mut s = String::with_capacity(4096);
    let row_lty = llvm_type(m, elem_ty);
    let mut sig_params: Vec<String> = col_meta
        .iter()
        .enumerate()
        .map(|(ci, (_, _, sz))| {
            if *sz == 0 {
                format!("ptr %c{ci}")
            } else {
                format!("ptr noalias %c{ci}")
            }
        })
        .collect();
    sig_params.push("i32 %orig_len".to_owned());
    for (p, _) in extra_params {
        sig_params.push(p.clone());
    }
    let _ = writeln!(s, "define internal i32 @{helper_name}({}) nounwind #0 {{", sig_params.join(", "));
    let _ = writeln!(s, "entry:");
    let loops = tbaa.column_loops;
    if loops.is_some() && predicate.is_none() {
        let _ = writeln!(s, "  %scratch = alloca [64 x i8], align 16");
    }
    let _ = writeln!(s, "  %row_buf = alloca {row_lty}");
    let mut cb_args = Vec::with_capacity(1 + extra_params.len());
    cb_args.push("ptr %row_buf".to_owned());
    for (_, name) in extra_params {
        cb_args.push(name.clone());
    }
    let cb_args = cb_args.join(", ");
    // Load the whole row before writing any destination. Moving a survivor
    // copies clean fields too, while in-place updates skip cold/clean columns
    // and zero-sized columns never dereference their null buffer.
    let emit_row = |s: &mut String, prefix: &str, src: &str, dst: Option<&str>| {
        for (ci, (cty, orig_ty, sz)) in col_meta.iter().enumerate() {
            if *sz == 0
                || (dst.is_none()
                    && !touched.get(ci).copied().unwrap_or(true)
                    && !dirty.get(ci).copied().unwrap_or(true))
            {
                continue;
            }
            let ctbaa = tbaa.col_suffix(ci, orig_ty);
            let _ = writeln!(s, "  %{prefix}lep{ci} = getelementptr inbounds {cty}, ptr %c{ci}, i64 {src}");
            let _ = writeln!(s, "  %{prefix}lv{ci} = load {cty}, ptr %{prefix}lep{ci}{ctbaa}");
            if is_struct {
                let _ = writeln!(s, "  %{prefix}fp{ci} = getelementptr {row_lty}, ptr %row_buf, i32 0, i32 {ci}");
                let _ = writeln!(s, "  store {cty} %{prefix}lv{ci}, ptr %{prefix}fp{ci}");
            } else {
                let _ = writeln!(s, "  store {cty} %{prefix}lv{ci}, ptr %row_buf");
            }
        }
        let _ = writeln!(s, "  %{prefix}keep = call i1 @{cb_name}({cb_args})");
        for (ci, ((cty, orig_ty, sz), &is_dirty)) in col_meta.iter().zip(dirty.iter()).enumerate() {
            if *sz == 0 {
                continue;
            }
            if dst.is_none() && !is_dirty {
                continue;
            }
            let ctbaa = tbaa.col_suffix(ci, orig_ty);
            if is_struct {
                let _ = writeln!(s, "  %{prefix}sv{ci} = load {cty}, ptr %{prefix}fp{ci}");
            } else {
                let _ = writeln!(s, "  %{prefix}sv{ci} = load {cty}, ptr %row_buf");
            }
            if let Some(index) = dst {
                let _ = writeln!(s, "  %{prefix}out{ci} = getelementptr inbounds {cty}, ptr %c{ci}, i64 {index}");
                let _ = writeln!(s, "  store {cty} %{prefix}sv{ci}, ptr %{prefix}out{ci}{ctbaa}");
            } else {
                let _ = writeln!(s, "  store {cty} %{prefix}sv{ci}, ptr %{prefix}lep{ci}{ctbaa}");
            }
        }
    };
    let _ = writeln!(s, "  br label %chunk_hdr");

    // Outer 64-row chunk loop.
    let _ = writeln!(s, "chunk_hdr:");
    let _ = writeln!(s, "  %base = phi i32 [ 0, %entry ], [ %next_base, %chunk_latch ]");
    let _ = writeln!(s, "  %w = phi i32 [ 0, %entry ], [ %w_after, %chunk_latch ]");
    let _ = writeln!(s, "  %rem_total = sub i32 %orig_len, %base");
    let _ = writeln!(s, "  %is_full = icmp uge i32 %rem_total, 64");
    let _ = writeln!(s, "  %clen = select i1 %is_full, i32 64, i32 %rem_total");
    let _ = writeln!(s, "  %clen64 = zext i32 %clen to i64");
    let projected = predicate.zip(loops);
    if let Some((projection, (id, _))) = projected {
        emit_projected_chunk(&mut s, projection, id, &emit_row);
    } else {
        emit_evaluated_chunk(&mut s, loops.map(|(id, _)| id), &emit_row);
    }
    // Fast path checks for all-alive prefix chunks and all-dead chunks.
    let full_mask = if projected.is_some() { "-1" } else { "%full_mask" };
    let _ = writeln!(s, "  %all_alive = icmp eq i64 %mask_next, {full_mask}");
    let _ = writeln!(s, "  %in_prefix = icmp eq i32 %w, %base");
    let _ = writeln!(s, "  %skip_prefix = and i1 %all_alive, %in_prefix");
    let move_rows = if projected.is_some() { "cmp_prep" } else { "chk_dead" };
    let _ = writeln!(s, "  br i1 %skip_prefix, label %fast_alive, label %{move_rows}");

    let _ = writeln!(s, "fast_alive:");
    let _ = writeln!(s, "  %w_alive = add i32 %w, %clen");
    let _ = writeln!(s, "  br label %chunk_latch");

    let sparse_incoming = if projected.is_some() {
        "[ %w, %sparse_test ], [ %sparse_inc, %sparse_copy ]"
    } else {
        let _ = writeln!(s, "chk_dead:");
        let _ = writeln!(s, "  %all_dead = icmp eq i64 %mask_next, 0");
        let _ = writeln!(s, "  br i1 %all_dead, label %chunk_latch, label %cmp_prep");
        "[ %w, %chk_dead ]"
    };

    // The mask describes already updated rows. ARM64 can enumerate just
    // the set bits in order. Start at the chunk base, even at the first
    // hole: copying an intact prefix onto itself is safe with memmove.
    // Other targets retain the existing prefix skip and linear scatter.
    let _ = writeln!(s, "cmp_prep:");
    let (mask, write, offset, threshold) = if scan_bits {
        ("%mask_next", "%w", "0", 8)
    } else {
        let _ = writeln!(s, "  %inv_p = xor i64 %mask_next, -1");
        let _ = writeln!(s, "  %fz64 = call i64 @llvm.cttz.i64(i64 %inv_p, i1 false)");
        let _ = writeln!(s, "  %fz = trunc i64 %fz64 to i32");
        let _ = writeln!(s, "  %w_pref = add i32 %base, %fz");
        let _ = writeln!(s, "  %m_pref = lshr i64 %mask_next, %fz64");
        let _ = writeln!(s, "  %w_start = select i1 %in_prefix, i32 %w_pref, i32 %w");
        let _ = writeln!(s, "  %off_start = select i1 %in_prefix, i32 %fz, i32 0");
        let _ = writeln!(s, "  %m_start = select i1 %in_prefix, i64 %m_pref, i64 %mask_next");
        ("%m_start", "%w_start", "%off_start", 16)
    };
    let _ = writeln!(s, "  %m_shr1 = lshr i64 {mask}, 1");
    let _ = writeln!(s, "  %m_xor = xor i64 {mask}, %m_shr1");
    let _ = writeln!(s, "  %trans = call i64 @llvm.ctpop.i64(i64 %m_xor)");
    if loops.is_some() {
        // Isolated survivors never benefit from one memmove per column.
        let _ = writeln!(s, "  %irregular = icmp ugt i64 %trans, {threshold}");
        let _ = writeln!(s, "  %pairs = and i64 %mask_next, %m_shr1");
        let _ = writeln!(s, "  %isolated = icmp eq i64 %pairs, 0");
        let _ = writeln!(s, "  %dense_runs = or i1 %irregular, %isolated");
    } else {
        let _ = writeln!(s, "  %dense_runs = icmp ugt i64 %trans, {threshold}");
    }
    let alternating_loop = loops.filter(|_| {
        col_meta.iter().any(|(_, _, size)| *size > 0)
            && col_meta.iter().all(|(_, ty, size)| {
                *size == 0
                    || (matches!(size, 1 | 2 | 4 | 8)
                        && matches!(
                            ty,
                            Type::I32 | Type::U32 | Type::I64 | Type::U64 | Type::F32 | Type::F64 | Type::Vec2
                        ))
            })
    });
    let alternating = alternating_loop.is_some();
    let scatter_entry = if alternating { "scatter_select" } else { "cmp_prep" };
    let dense_target = if alternating { "scatter_select" } else { "scatter_hdr" };
    let _ = writeln!(s, "  br i1 %dense_runs, label %{dense_target}, label %run_hdr");
    if let Some((_, id)) = alternating_loop {
        emit_alternating_compaction(&mut s, col_meta, tbaa, id);
    }

    let _ = writeln!(s, "scatter_hdr:");
    if !scan_bits {
        let _ = writeln!(s, "  %sj = phi i32 [ {offset}, %cmp_prep ], [ %sj_next, %scatter_hdr ]");
    }
    let _ = writeln!(s, "  %sw = phi i32 [ {write}, %{scatter_entry} ], [ %sw_next, %scatter_hdr ]");
    let _ = writeln!(s, "  %sm = phi i64 [ {mask}, %{scatter_entry} ], [ %sm_next, %scatter_hdr ]");
    if scan_bits {
        // The transition test excludes zero. After each store, clearing
        // the lowest set bit leaves only later, still unread survivors.
        let _ = writeln!(s, "  %lane = call i64 @llvm.cttz.i64(i64 %sm, i1 true)");
        let _ = writeln!(s, "  %sj = trunc i64 %lane to i32");
    }
    let _ = writeln!(s, "  %ssrc_idx = add i32 %base, %sj");
    let _ = writeln!(s, "  %ssrc64 = zext i32 %ssrc_idx to i64");
    let _ = writeln!(s, "  %sdst64 = zext i32 %sw to i64");
    for (ci, (cty, orig_ty, sz)) in col_meta.iter().enumerate() {
        if *sz == 0 {
            continue;
        }
        let ctbaa = tbaa.col_suffix(ci, orig_ty);
        let _ = writeln!(s, "  %ss{ci} = getelementptr inbounds {cty}, ptr %c{ci}, i64 %ssrc64");
        let _ = writeln!(s, "  %svx{ci} = load {cty}, ptr %ss{ci}{ctbaa}");
        let _ = writeln!(s, "  %sd{ci} = getelementptr inbounds {cty}, ptr %c{ci}, i64 %sdst64");
        let _ = writeln!(s, "  store {cty} %svx{ci}, ptr %sd{ci}{ctbaa}");
    }
    if scan_bits {
        let _ = writeln!(s, "  %sw_next = add i32 %sw, 1");
        let _ = writeln!(s, "  %prev = sub i64 %sm, 1");
        let _ = writeln!(s, "  %sm_next = and i64 %sm, %prev");
        let _ = writeln!(s, "  %smore = icmp ne i64 %sm_next, 0");
    } else {
        let _ = writeln!(s, "  %sbit64 = and i64 %sm, 1");
        let _ = writeln!(s, "  %sbit = trunc i64 %sbit64 to i32");
        let _ = writeln!(s, "  %sw_next = add i32 %sw, %sbit");
        let _ = writeln!(s, "  %sm_next = lshr i64 %sm, 1");
        let _ = writeln!(s, "  %sj_next = add i32 %sj, 1");
        let _ = writeln!(s, "  %smore = icmp ult i32 %sj_next, %clen");
    }
    let _ = writeln!(s, "  br i1 %smore, label %scatter_hdr, label %chunk_latch");

    // Contiguous run compaction via cttz (scalar copy for 1-row runs, memmove for multi-row runs).
    let _ = writeln!(s, "run_hdr:");
    let _ = writeln!(s, "  %rm = phi i64 [ {mask}, %cmp_prep ], [ %rm_next, %run_latch ]");
    let _ = writeln!(s, "  %rw = phi i32 [ {write}, %cmp_prep ], [ %rw_next, %run_latch ]");
    if loops.is_none() {
        let _ = writeln!(s, "  %roff = phi i32 [ {offset}, %cmp_prep ], [ %roff_next, %run_latch ]");
    }
    let _ = writeln!(s, "  %rm_nz = icmp ne i64 %rm, 0");
    let _ = writeln!(s, "  br i1 %rm_nz, label %run_body, label %chunk_latch");

    let _ = writeln!(s, "run_body:");
    let _ = writeln!(s, "  %skip64 = call i64 @llvm.cttz.i64(i64 %rm, i1 true)");
    let _ = writeln!(s, "  %skip = trunc i64 %skip64 to i32");
    let _ = writeln!(s, "  %rm_sh = lshr i64 %rm, %skip64");
    let _ = writeln!(s, "  %inv_r = xor i64 %rm_sh, -1");
    let _ = writeln!(s, "  %rlen64 = call i64 @llvm.cttz.i64(i64 %inv_r, i1 false)");
    let _ = writeln!(s, "  %rlen = trunc i64 %rlen64 to i32");
    if loops.is_some() {
        let _ = writeln!(s, "  %src_idx = add i32 %base, %skip");
    } else {
        let _ = writeln!(s, "  %src_off = add i32 %roff, %skip");
        let _ = writeln!(s, "  %src_idx = add i32 %base, %src_off");
    }
    let _ = writeln!(s, "  %src64 = zext i32 %src_idx to i64");
    let _ = writeln!(s, "  %dst64 = zext i32 %rw to i64");
    if loops.is_none() {
        let _ = writeln!(s, "  %is_one = icmp eq i32 %rlen, 1");
        let _ = writeln!(s, "  br i1 %is_one, label %copy_one, label %copy_run");

        let _ = writeln!(s, "copy_one:");
        for (ci, (cty, orig_ty, sz)) in col_meta.iter().enumerate() {
            if *sz == 0 {
                continue;
            }
            let ctbaa = tbaa.col_suffix(ci, orig_ty);
            let _ = writeln!(s, "  %os{ci} = getelementptr {cty}, ptr %c{ci}, i64 %src64");
            let _ = writeln!(s, "  %ov{ci} = load {cty}, ptr %os{ci}{ctbaa}");
            let _ = writeln!(s, "  %od{ci} = getelementptr {cty}, ptr %c{ci}, i64 %dst64");
            let _ = writeln!(s, "  store {cty} %ov{ci}, ptr %od{ci}{ctbaa}");
        }
        let _ = writeln!(s, "  br label %run_latch");

        let _ = writeln!(s, "copy_run:");
    }
    for (ci, (cty, _, sz)) in col_meta.iter().enumerate() {
        if *sz == 0 {
            continue;
        }
        let _ = writeln!(s, "  %rs{ci} = getelementptr {cty}, ptr %c{ci}, i64 %src64");
        let _ = writeln!(s, "  %rd{ci} = getelementptr {cty}, ptr %c{ci}, i64 %dst64");
        let _ = writeln!(s, "  %rb{ci} = mul i64 %rlen64, {sz}");
        let _ = writeln!(s, "  call void @llvm.memmove.p0.p0.i64(ptr %rd{ci}, ptr %rs{ci}, i64 %rb{ci}, i1 false)");
    }
    let _ = writeln!(s, "  br label %run_latch");

    let _ = writeln!(s, "run_latch:");
    let _ = writeln!(s, "  %rw_next = add i32 %rw, %rlen");
    if loops.is_some() {
        // Adding the lowest set bit carries through the first run of ones.
        // Intersecting with the original clears that run and keeps all
        // later bit positions absolute, even if the carry wraps at bit 64.
        let _ = writeln!(s, "  %neg_rm = sub i64 0, %rm");
        let _ = writeln!(s, "  %low_bit = and i64 %neg_rm, %rm");
        let _ = writeln!(s, "  %carry = add i64 %rm, %low_bit");
        let _ = writeln!(s, "  %rm_next = and i64 %carry, %rm");
    } else {
        let _ = writeln!(s, "  %step = add i32 %skip, %rlen");
        let _ = writeln!(s, "  %roff_next = add i32 %roff, %step");
        let _ = writeln!(s, "  %step64 = zext i32 %step to i64");
        let _ = writeln!(s, "  %rm_sh2 = lshr i64 %rm, %step64");
        let _ = writeln!(s, "  %step_done = icmp uge i32 %step, 64");
        let _ = writeln!(s, "  %rm_next = select i1 %step_done, i64 0, i64 %rm_sh2");
    }
    let _ = writeln!(s, "  br label %run_hdr");

    let _ = writeln!(s, "chunk_latch:");
    let alternate_incoming = if alternating { ", [ %w_alternating, %alternating_done ]" } else { "" };
    let _ = writeln!(
        s,
        "  %w_after = phi i32 [ %w_alive, %fast_alive ], {sparse_incoming}, [ %sw_next, %scatter_hdr ], [ %rw, %run_hdr ]{alternate_incoming}"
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

/// Pack one bit per predicate without widening every vector lane to i64.
/// Pairwise sums cannot carry across bytes: each group of eight has unique
/// weights. Little-endian lane order places row zero at the low bit.
fn emit_neon_mask(out: &mut String) {
    for i in 0..4 {
        let offset = i * 16;
        let _ = writeln!(out, "  %mp{i} = getelementptr inbounds i8, ptr %scratch, i32 {offset}");
        let _ = writeln!(out, "  %raw{i} = load <16 x i8>, ptr %mp{i}, align 16");
        // Only scratch bytes above clen can be undefined. Freeze each lane
        // before the reduction, then mask those positions out of the result.
        let _ = writeln!(out, "  %fixed{i} = freeze <16 x i8> %raw{i}");
    }
    pack_predicates(out, "fixed", "packed");
    let _ = writeln!(out, "  %mask_next = and i64 %packed, %full_mask");
}

fn pack_predicates(out: &mut String, raw: &str, result: &str) {
    const WEIGHTS: &str = "i8 1, i8 2, i8 4, i8 8, i8 16, i8 32, i8 64, i8 128";
    for i in 0..4 {
        let _ = writeln!(out, "  %mv{i} = and <16 x i8> %{raw}{i}, <{WEIGHTS}, {WEIGHTS}>");
    }
    for (dst, a, b) in [(4, 0, 1), (5, 2, 3), (6, 4, 5), (7, 6, 6)] {
        let _ = writeln!(out, "  %mv{dst} = call <16 x i8> @llvm.aarch64.neon.addp.v16i8(<16 x i8> %mv{a}, <16 x i8> %mv{b})");
    }
    let _ = writeln!(out, "  %both = bitcast <16 x i8> %mv7 to <2 x i64>");
    let _ = writeln!(out, "  %{result} = extractelement <2 x i64> %both, i32 0");
}

fn emit_evaluated_chunk(
    s: &mut String,
    loop_id: Option<usize>,
    emit_row: &impl Fn(&mut String, &str, &str, Option<&str>),
) {
    if loop_id.is_some() {
        // The entry guard and chunk latch guarantee 1 <= clen <= 64.
        let _ = writeln!(s, "  %unused = sub i64 64, %clen64");
        let _ = writeln!(s, "  %full_mask = lshr i64 -1, %unused");
    } else {
        let _ = writeln!(s, "  %sh_full = shl i64 1, %clen64");
        let _ = writeln!(s, "  %part_mask = sub i64 %sh_full, 1");
        let _ = writeln!(s, "  %full_mask = select i1 %is_full, i64 -1, i64 %part_mask");
    }
    let _ = writeln!(s, "  br label %eval_hdr");

    // Inner branchless eval loop: computes 64-bit survival mask and updates dirty columns in place.
    let _ = writeln!(s, "eval_hdr:");
    let _ = writeln!(s, "  %j = phi i32 [ 0, %chunk_hdr ], [ %j_next, %eval_hdr ]");
    if loop_id.is_none() {
        let _ = writeln!(s, "  %mask_acc = phi i64 [ 0, %chunk_hdr ], [ %mask_next, %eval_hdr ]");
    }
    let _ = writeln!(s, "  %r_idx = add i32 %base, %j");
    let _ = writeln!(s, "  %r64 = zext i32 %r_idx to i64");
    emit_row(s, "", "%r64", None);
    if loop_id.is_some() {
        let _ = writeln!(s, "  %kb = sext i1 %keep to i8");
        let _ = writeln!(s, "  %out = getelementptr inbounds i8, ptr %scratch, i32 %j");
        let _ = writeln!(s, "  store i8 %kb, ptr %out");
    } else {
        let _ = writeln!(s, "  %kb = zext i1 %keep to i64");
        let _ = writeln!(s, "  %j64 = zext i32 %j to i64");
        let _ = writeln!(s, "  %kbit = shl i64 %kb, %j64");
        let _ = writeln!(s, "  %mask_next = or i64 %mask_acc, %kbit");
    }
    let _ = writeln!(s, "  %j_next = add i32 %j, 1");
    let _ = writeln!(s, "  %eval_more = icmp ult i32 %j_next, %clen");
    let hint = loop_id.map_or_else(String::new, |id| format!(", !llvm.loop !{id}"));
    let _ = writeln!(s, "  br i1 %eval_more, label %eval_hdr, label %eval_done{hint}");
    let _ = writeln!(s, "eval_done:");
    if loop_id.is_some() {
        emit_neon_mask(s);
    }
}

/// Project a full chunk once. Sparse groups copy just the survivors.
/// Dense groups update in place and feed that same mask to the mover.
fn emit_projected_chunk(
    out: &mut String,
    projection: &str,
    loop_id: usize,
    emit_row: &impl Fn(&mut String, &str, &str, Option<&str>),
) {
    // The short tail never loads a vector past the end of a column.
    // Its output index cannot exceed its input index. A rejected row
    // writes only to the next vacant slot, outside the retained prefix.
    out.push_str("  br i1 %is_full, label %sparse_test, label %tail
tail:
  %tail_idx = phi i32 [ %base, %chunk_hdr ], [ %tail_next, %tail ]
  %tail_dst = phi i32 [ %w, %chunk_hdr ], [ %tail_inc, %tail ]
  %tail_source = zext i32 %tail_idx to i64
  %tail_target = zext i32 %tail_dst to i64
");
    emit_row(out, "tail_", "%tail_source", Some("%tail_target"));
    out.push_str("  %tail_bit = zext i1 %tail_keep to i32
  %tail_inc = add i32 %tail_dst, %tail_bit
  %tail_next = add i32 %tail_idx, 1
  %tail_more = icmp ult i32 %tail_next, %orig_len
  br i1 %tail_more, label %tail, label %tail_exit
tail_exit:
  ret i32 %tail_inc
sparse_test:
  %sparse_base = zext i32 %base to i64
");
    out.push_str(projection);
    pack_predicates(out, "sparse_raw", "mask_next");
    out.push_str("  %empty = icmp eq i64 %mask_next, 0
  br i1 %empty, label %chunk_latch, label %count
count:
  %sparse_population = call i64 @llvm.ctpop.i64(i64 %mask_next)
  %sparse_dense = icmp ugt i64 %sparse_population, 16
  br i1 %sparse_dense, label %alive_rows, label %sparse_copy
sparse_copy:
  %sparse_mask = phi i64 [ %mask_next, %count ], [ %sparse_remaining, %sparse_copy ]
  %sparse_dst = phi i32 [ %w, %count ], [ %sparse_inc, %sparse_copy ]
  %sparse_lane = call i64 @llvm.cttz.i64(i64 %sparse_mask, i1 true)
  %sparse_source = add i64 %sparse_base, %sparse_lane
  %sparse_target = zext i32 %sparse_dst to i64
");
    emit_row(out, "sparse_", "%sparse_source", Some("%sparse_target"));
    out.push_str("  %sparse_inc = add i32 %sparse_dst, 1
  %sparse_prev = sub i64 %sparse_mask, 1
  %sparse_remaining = and i64 %sparse_mask, %sparse_prev
  %sparse_more = icmp ne i64 %sparse_remaining, 0
  br i1 %sparse_more, label %sparse_copy, label %chunk_latch
alive_rows:
  %alive_lane = phi i64 [ 0, %count ], [ %alive_next, %alive_rows ]
  %alive_r64 = add i64 %sparse_base, %alive_lane
");
    emit_row(out, "alive_", "%alive_r64", None);
    let _ = writeln!(out, "  %alive_next = add i64 %alive_lane, 1
  %alive_more = icmp ne i64 %alive_next, 64
  br i1 %alive_more, label %alive_rows, label %alive_done, !llvm.loop !{loop_id}
alive_done:");
}

fn emit_alternating_compaction(
    out: &mut String,
    columns: &[(String, Type, u64)],
    tbaa: &crate::tbaa::Tbaa,
    loop_id: usize,
) {
    // All 63 adjacent pairs must differ. A 63-row tail can match this
    // pattern too, so separately require a complete chunk before loading.
    let _ = writeln!(out, "scatter_select:");
    let _ = writeln!(out, "  %all_changes = and i64 %m_xor, 9223372036854775807");
    let _ = writeln!(out, "  %alt_mask = icmp eq i64 %all_changes, 9223372036854775807");
    let _ = writeln!(out, "  %alt_even = trunc i64 %mask_next to i1");
    let _ = writeln!(out, "  %alt_full = and i1 %alt_mask, %is_full");
    let _ = writeln!(out, "  br i1 %alt_full, label %alternating_prep, label %scatter_hdr");
    let _ = writeln!(out, "alternating_prep:");
    let _ = writeln!(out, "  %alt_src_base = zext i32 %base to i64");
    let _ = writeln!(out, "  %alt_dst_base = zext i32 %w to i64");
    // One group fills a 128-bit output for 32-bit fields. Read all eight
    // inputs before writing four survivors at or before the source.
    let _ = writeln!(out, "  br label %alternating_copy");
    let _ = writeln!(out, "alternating_copy:");
    let _ = writeln!(out, "  %alt_i = phi i64 [ 0, %alternating_prep ], [ %alt_next, %alternating_copy ]");
    let _ = writeln!(out, "  %alt_offset = shl i64 %alt_i, 1");
    // Full chunks start at multiples of 64 and offsets stop at 56.
    // Keeping the lane bits separate avoids carrying column pointers
    // around the outer loop for this uncommon path.
    let _ = writeln!(out, "  %alt_src = or i64 %alt_src_base, %alt_offset");
    let _ = writeln!(out, "  %alt_dst = add i64 %alt_dst_base, %alt_i");
    for (column, (storage, ty, size)) in columns.iter().enumerate() {
        if *size == 0 {
            continue;
        }
        let bits = size * 8;
        let ctbaa = tbaa.col_suffix(column, ty);
        let _ = writeln!(out, "  %alt_from{column} = getelementptr inbounds {storage}, ptr %c{column}, i64 %alt_src");
        let _ = writeln!(out, "  %alt_to{column} = getelementptr inbounds {storage}, ptr %c{column}, i64 %alt_dst");
        let _ = writeln!(out, "  %alt_loaded{column} = load <8 x i{bits}>, ptr %alt_from{column}, align 1{ctbaa}");
        let _ = writeln!(out, "  %alt_even{column} = shufflevector <8 x i{bits}> %alt_loaded{column}, <8 x i{bits}> poison, <4 x i32> <i32 0, i32 2, i32 4, i32 6>");
        let _ = writeln!(out, "  %alt_odd{column} = shufflevector <8 x i{bits}> %alt_loaded{column}, <8 x i{bits}> poison, <4 x i32> <i32 1, i32 3, i32 5, i32 7>");
        let _ = writeln!(out, "  %alt_packed{column} = select i1 %alt_even, <4 x i{bits}> %alt_even{column}, <4 x i{bits}> %alt_odd{column}");
        let _ = writeln!(out, "  store <4 x i{bits}> %alt_packed{column}, ptr %alt_to{column}, align 1{ctbaa}");
    }
    let _ = writeln!(out, "  %alt_next = add i64 %alt_i, 4");
    let _ = writeln!(out, "  %alt_more = icmp ult i64 %alt_next, 32");
    let _ = writeln!(out, "  br i1 %alt_more, label %alternating_copy, label %alternating_done, !llvm.loop !{loop_id}");
    let _ = writeln!(out, "alternating_done:");
    let _ = writeln!(out, "  %w_alternating = add i32 %w, 32");
    let _ = writeln!(out, "  br label %chunk_latch");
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
    let (cptr, storage) = em.emit_place_ptr(columns)?;
    let (index, _) = em.eval_operand(index)?;
    let (etid, prefix, idx) = match storage {
        Type::Columns(id) => {
            em.emit_columns_bounds_check(&cptr, &index);
            (id, "col", index)
        }
        Type::Table(id) => {
            let dense = em.next_tmp();
            let _ = writeln!(em.out, "  {dense} = call i32 @__slime_tbl_resolve(ptr {cptr}, %slime.Handle {index})");
            (id, "tbl", dense)
        }
        _ => return Err(CodegenError::new("ColumnsWithAt expects SoA storage")),
    };
    let elem_ty = em.m.table_types[etid.index()].elem_ty.clone();
    let row_lty = llvm_type(em.m, &elem_ty);
    let cb = &em.m.functions[callback.index()];
    let cb_name = cb.name.clone();
    let ret_ty = cb.ret_ty.clone();
    let mut cb_args = Vec::with_capacity(1 + extra_args.len());
    let row_buf = em.next_tmp();
    let _ = writeln!(em.scratch, "  {row_buf} = alloca {row_lty}");
    cb_args.push(format!("ptr {row_buf}"));
    for ea in extra_args {
        let (v, t) = em.eval_operand(ea)?;
        cb_args.push(format!("{} {v}", llvm_type(em.m, &t)));
    }
    let rv = em.next_tmp();
    let _ = writeln!(
        em.out,
        "  {rv} = call {row_lty} @__slime_{prefix}{}_read_at(ptr {cptr}, i32 {idx})",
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
            "  call void @__slime_{prefix}{}_write_at(ptr {cptr}, i32 {idx}, {row_lty} {uv})",
            etid.0
        );
    }
    if let (Some(d), Some((res, ret_lty))) = (dst, res_val) {
        let (dptr, _) = em.emit_place_ptr(d)?;
        let _ = writeln!(em.out, "  store {ret_lty} {res}, ptr {dptr}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternating_copy_gates_wide_loads_and_preserves_both_phases() {
        let columns = [("float".into(), Type::F32, 4), ("i64".into(), Type::I64, 8)];
        let tbaa = crate::tbaa::Tbaa::new(columns.len(), true, true, None);
        let mut ir = String::new();
        emit_alternating_compaction(&mut ir, &columns, &tbaa, 1);

        // A 63-row tail ending in a live row also has 63 changes
        // against the zero padding. Never issue the final wide load there.
        assert!(ir.contains("%alt_full = and i1 %alt_mask, %is_full"));
        assert!(ir.contains("br i1 %alt_full, label %alternating_prep, label %scatter_hdr"));
        assert!(ir.contains("%alt_loaded0 = load <8 x i32>"));
        assert!(ir.contains("%alt_loaded1 = load <8 x i64>"));
        for phase in ["i32 0, i32 2, i32 4, i32 6", "i32 1, i32 3, i32 5, i32 7"] {
            assert_eq!(ir.matches(phase).count(), columns.len());
        }
        // The vector cursor is absent from the scalar lowering. It must
        // carry neither a signed nor an unsigned overflow assumption.
        assert!(ir.contains("%alt_next = add i64 %alt_i, 4"));
    }
}
