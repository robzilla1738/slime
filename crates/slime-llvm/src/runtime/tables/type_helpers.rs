use super::*;

pub(crate) struct TableCol {
    pub(crate) field_idx: usize,
    pub(crate) vec_lane: Option<(usize, usize)>,
    pub(crate) ty: Type,
    pub(crate) shape: Option<NarrowShape>,
}

pub(crate) fn vec_scalar_len(ty: &Type) -> Option<usize> {
    match ty {
        Type::Vec2 => Some(2),
        Type::Vec3 => Some(3),
        Type::Vec4 => Some(4),
        _ => None,
    }
}

/// Choose one physical layout per element type across every function,
/// including allocation, access, growth, conversions and destruction.
#[derive(Default)]
pub(crate) struct SoaLayouts {
    pub(crate) packed_tables: std::collections::HashSet<u32>,
    pub(crate) packed_columns: std::collections::HashSet<u32>,
}

impl SoaLayouts {
    pub(crate) fn columns(&self, m: &Module, id: u32, target: Target) -> Vec<TableCol> {
        let elem = &m.table_types[id as usize].elem_ty;
        let split = target == Target::Native && !self.packed_columns.contains(&id)
            && matches!(elem, Type::Struct(s) if m.structs[s.index()].is_copy)
            && !m.type_needs_drop(elem);
        physical_columns(m, elem, target, split)
    }
}

/// Expands `vec2`/`vec3`/`vec4` fields into separate unit-stride `f32` columns
/// for private `table<T>` storage that is never converted to `columns<T>` or
/// passed to `TableRetainMut`/`TablePairMut`/`TableForEachPairMut`.
pub(crate) fn table_storage_cols(
    m: &Module,
    etid: u32,
    elem_ty: &Type,
    target: Target,
    layouts: &SoaLayouts,
) -> Vec<TableCol> {
    let flatten = m
        .table_types
        .get(etid as usize)
        .is_some_and(|tt| tt.buffer.is_none())
        && !layouts.packed_tables.contains(&etid);
    physical_columns(m, elem_ty, target, flatten)
}

pub(crate) fn physical_columns(m: &Module, elem_ty: &Type, target: Target, flatten: bool) -> Vec<TableCol> {
    let specs = m.soa_columns_for(elem_ty);
    let mut cols = Vec::with_capacity(specs.len());
    for (fi, (_, ty)) in specs.into_iter().enumerate() {
        if flatten {
            if let Some(n) = vec_scalar_len(&ty) {
                for lane in 0..n {
                    cols.push(TableCol {
                        field_idx: fi,
                        vec_lane: Some((lane, n)),
                        ty: Type::F32,
                        shape: None,
                    });
                }
                continue;
            }
        }
        let shape = match elem_ty {
            Type::Struct(id) => field_narrow_shape(m, *id, fi, target),
            _ => None,
        };
        cols.push(TableCol {
            field_idx: fi,
            vec_lane: None,
            ty,
            shape,
        });
    }
    cols
}

/// Commit a growth event only once allocation succeeds. The counter fits
/// in u32 because increasing capacity always consumes at least one row.
fn emit_advance_growth(out: &mut String) {
    let _ = writeln!(out, "  %prev_cap_ptr = getelementptr %slime.Table, ptr %t, i32 0, i32 2");
    let _ = writeln!(out, "  %prev_cap = load i32, ptr %prev_cap_ptr");
    let _ = writeln!(out, "  %prev_cap64 = zext i32 %prev_cap to i64");
    let _ = writeln!(out, "  %prev_count_ptr = getelementptr i32, ptr %old_d2s, i64 %prev_cap64");
    let _ = writeln!(out, "  %prev_count = load i32, ptr %prev_count_ptr");
    let _ = writeln!(out, "  %next_count = add i32 %prev_count, 1");
    let _ = writeln!(out, "  %next_count_ptr = getelementptr i32, ptr %new_d2s, i64 %ncap64");
    let _ = writeln!(out, "  store i32 %next_count, ptr %next_count_ptr");
}

pub(crate) fn emit_table_helpers_for_type(
    out: &mut String,
    m: &Module,
    etid: u32,
    target: Target,
    tbaa: &crate::tbaa::Tbaa,
    layouts: &SoaLayouts,
    trap_mode: TrapMode,
) -> Result<(), CodegenError> {
    let tt = &m.table_types[etid as usize];
    if tt.buffer.is_some() {
        buffer::emit(
            out,
            m,
            etid,
            target,
            m.buffer_narrow_shape(slime_mir::ElemTypeId(etid)).as_ref(),
            tbaa,
        );
        return Ok(());
    }
    if !out.contains("@__slime_next_table_id") {
        let is_wasm = target == Target::Wasm32;
        let _ = writeln!(out, "@__slime_next_table_id = weak global i32 1, align 4");
        let _ = writeln!(out, "define linkonce_odr i32 @__slime_alloc_table_id() nounwind #0 {{");
        let _ = writeln!(out, "entry:");
        if is_wasm {
            let _ = writeln!(out, "  %cur = load i32, ptr @__slime_next_table_id, align 4");
            let _ = writeln!(out, "  %nxt = add i32 %cur, 1");
            let _ = writeln!(out, "  store i32 %nxt, ptr @__slime_next_table_id, align 4");
            let _ = writeln!(out, "  ret i32 %cur");
        } else {
            let _ = writeln!(out, "  %cur = atomicrmw add ptr @__slime_next_table_id, i32 1 monotonic, align 4");
            let _ = writeln!(out, "  ret i32 %cur");
        }
        let _ = writeln!(out, "}}");
    }
    let hdr_tbaa = tbaa.hdr_suffix();
    let cols_tbaa = tbaa.cols_suffix();
    let col_specs = table_storage_cols(m, etid, &tt.elem_ty, target, layouts);
    let col_count = col_specs.len();
    let row_ty = llvm_type(m, &tt.elem_ty);
    let is_struct = matches!(tt.elem_ty, Type::Struct(_));
    let col_meta: Vec<(String, u64)> = col_specs
        .iter()
        .map(|col| {
            let (sz, _) = shaped_storage_layout(m, &col.ty, target, col.shape.as_ref());
            (shaped_storage_type(m, &col.ty, col.shape.as_ref()), sz as u64)
        })
        .collect();
    let has_nonzero_col = col_meta.iter().any(|(_, sz)| *sz > 0);
    let nz_cols: Vec<(usize, u64)> = col_meta
        .iter()
        .enumerate()
        .filter_map(|(ci, (_, sz))| (*sz > 0).then_some((ci, *sz)))
        .collect();

    // 1. new(table_id, cap) -> %slime.Table
    let _ = writeln!(
        out,
        "define internal %slime.Table @__slime_tbl{}_new(i32 %tid, i32 %cap) nounwind #0 {{",
        etid
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %cap64 = zext i32 %cap to i64");
    if has_nonzero_col {
        let _ = writeln!(out, "  %cols = call ptr @__slime_alloc(i64 {})", col_count * 8);
        for (ci, (_, sz)) in col_meta.iter().enumerate() {
            let _ = writeln!(out, "  %cp{} = getelementptr ptr, ptr %cols, i32 {}", ci, ci);
            if *sz == 0 {
                let _ = writeln!(out, "  store ptr null, ptr %cp{}{}", ci, cols_tbaa);
            } else {
                let _ = writeln!(out, "  %cb{} = mul i64 %cap64, {}", ci, sz);
                let _ = writeln!(out, "  %c{} = call ptr @__slime_alloc(i64 %cb{})", ci, ci);
                let _ = writeln!(out, "  store ptr %c{}, ptr %cp{}{}", ci, ci, cols_tbaa);
            }
        }
    }
    let cols_val = if has_nonzero_col { "%cols" } else { "null" };
    let _ = writeln!(out, "  %sb = mul i64 %cap64, 12");
    let _ = writeln!(out, "  %slots = call ptr @__slime_alloc(i64 %sb)");
    let _ = writeln!(out, "  %db = mul i64 %cap64, 4");
    super::emit_new_reverse_index(out);
    let _ = writeln!(out, "  %fl = call ptr @__slime_alloc(i64 %db)");
    let _ = writeln!(out, "  %t0 = insertvalue %slime.Table undef, ptr {cols_val}, 0");
    let _ = writeln!(out, "  %t1 = insertvalue %slime.Table %t0, i32 0, 1");
    let _ = writeln!(out, "  %t2 = insertvalue %slime.Table %t1, i32 %cap, 2");
    let _ = writeln!(out, "  %t3 = insertvalue %slime.Table %t2, i32 %tid, 3");
    let _ = writeln!(out, "  %t4 = insertvalue %slime.Table %t3, i32 0, 4");
    let _ = writeln!(out, "  %t5 = insertvalue %slime.Table %t4, i32 %cap, 5");
    let _ = writeln!(out, "  %t6 = insertvalue %slime.Table %t5, ptr %slots, 6");
    let _ = writeln!(out, "  %t7 = insertvalue %slime.Table %t6, ptr %d2s, 7");
    let _ = writeln!(out, "  %t8 = insertvalue %slime.Table %t7, ptr %fl, 8");
    let _ = writeln!(out, "  %t9 = insertvalue %slime.Table %t8, i32 0, 9");
    let _ = writeln!(out, "  %t10 = insertvalue %slime.Table %t9, i32 0, 10");
    let _ = writeln!(out, "  %t11 = insertvalue %slime.Table %t10, i32 0, 11");
    let _ = writeln!(out, "  ret %slime.Table %t11");
    let _ = writeln!(out, "}}");

    // 2. grow_cols(ptr %t, i32 %new_cap) — atomic two-phase allocation.
    let _ = writeln!(
        out,
        "define internal void @__slime_tbl{}_grow(ptr %t, i32 %ncap) nounwind #0 {{",
        etid
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Table, ptr %t, i32 0, i32 1");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p{hdr_tbaa}");
    let _ = writeln!(out, "  %len64 = zext i32 %len to i64");
    let _ = writeln!(out, "  %ncap64 = zext i32 %ncap to i64");
    // Phase 1: allocate all replacement buffers before copying, freeing, or mutating header.
    if has_nonzero_col {
        let _ = writeln!(out, "  %cols_p = getelementptr %slime.Table, ptr %t, i32 0, i32 0");
        let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p{hdr_tbaa}");
        for &(ci, sz) in &nz_cols {
            let _ = writeln!(out, "  %cp{} = getelementptr ptr, ptr %cols, i32 {}", ci, ci);
            let _ = writeln!(out, "  %old{} = load ptr, ptr %cp{}{}", ci, ci, cols_tbaa);
            let _ = writeln!(out, "  %nb{} = mul i64 %ncap64, {}", ci, sz);
            let _ = writeln!(out, "  %new{} = call ptr @__slime_alloc(i64 %nb{})", ci, ci);
        }
    }
    let _ = writeln!(out, "  %d2s_p = getelementptr %slime.Table, ptr %t, i32 0, i32 7");
    let _ = writeln!(out, "  %old_d2s = load ptr, ptr %d2s_p{hdr_tbaa}");
    let _ = writeln!(out, "  %index_bytes = mul i64 %ncap64, 4");
    let _ = writeln!(out, "  %ndb = add i64 %index_bytes, 4");
    let _ = writeln!(out, "  %new_d2s = call ptr @__slime_alloc(i64 %ndb)");
    // Phase 2: commit copies, frees, and pointer updates.
    for &(ci, sz) in &nz_cols {
        let _ = writeln!(out, "  %ob{} = mul i64 %len64, {}", ci, sz);
        let _ = writeln!(
            out,
            "  call void @__slime_memcpy(ptr %new{}, ptr %old{}, i64 %ob{})",
            ci, ci, ci
        );
        let _ = writeln!(out, "  call void @__slime_free(ptr %old{})", ci);
        let _ = writeln!(out, "  store ptr %new{}, ptr %cp{}{}", ci, ci, cols_tbaa);
    }
    let _ = writeln!(out, "  %odb = mul i64 %len64, 4");
    let _ = writeln!(
        out,
        "  call void @__slime_memcpy(ptr %new_d2s, ptr %old_d2s, i64 %odb)"
    );
    emit_advance_growth(out);
    let _ = writeln!(out, "  call void @__slime_free(ptr %old_d2s)");
    let _ = writeln!(out, "  store ptr %new_d2s, ptr %d2s_p{hdr_tbaa}");
    let _ = writeln!(out, "  %cap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 2");
    let _ = writeln!(out, "  store i32 %ncap, ptr %cap_p{hdr_tbaa}");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");

    // 2b. try_reserve(ptr %t, i32 %add) -> i1 — atomic fallible growth with rollback.
    let _ = writeln!(
        out,
        "define internal i1 @__slime_tbl{etid}_try_reserve(ptr %t, i32 %add) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Table, ptr %t, i32 0, i32 1");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p{hdr_tbaa}");
    let _ = writeln!(out, "  %cap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 2");
    let _ = writeln!(out, "  %cap = load i32, ptr %cap_p{hdr_tbaa}");
    let _ = writeln!(out, "  %nr = call {{ i32, i1 }} @llvm.uadd.with.overflow.i32(i32 %len, i32 %add)");
    let _ = writeln!(out, "  %needed = extractvalue {{ i32, i1 }} %nr, 0");
    let _ = writeln!(out, "  %ovf = extractvalue {{ i32, i1 }} %nr, 1");
    let _ = writeln!(out, "  br i1 %ovf, label %fail, label %chk");
    let _ = writeln!(out, "chk:");
    let _ = writeln!(out, "  %need_g = icmp ugt i32 %needed, %cap");
    let _ = writeln!(out, "  br i1 %need_g, label %alloc_start, label %ok");
    let _ = writeln!(out, "alloc_start:");
    let _ = writeln!(out, "  %ncap64 = zext i32 %needed to i64");
    if has_nonzero_col {
        let _ = writeln!(out, "  %cols_p = getelementptr %slime.Table, ptr %t, i32 0, i32 0");
        let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p{hdr_tbaa}");
    }
    let _ = writeln!(out, "  br label %alloc_col_0");
    for (pos, &(ci, sz)) in nz_cols.iter().enumerate() {
        let _ = writeln!(out, "alloc_col_{pos}:");
        crate::limits::emit_checked_mul_bytes(
            out,
            &format!("nb_{ci}"),
            "%ncap64",
            sz,
            &format!("%nb{ci}"),
            &format!("rb_col_{pos}"),
            &format!("alloc_col_ok_{pos}"),
        );
        let _ = writeln!(out, "  %new{ci} = call ptr @__slime_try_alloc(i64 %nb{ci})");
        let _ = writeln!(out, "  %null_{ci} = icmp eq ptr %new{ci}, null");
        let next = if pos + 1 < nz_cols.len() {
            format!("alloc_col_{}", pos + 1)
        } else {
            "alloc_d2s".to_owned()
        };
        let _ = writeln!(out, "  br i1 %null_{ci}, label %rb_col_{pos}, label %{next}");
        let _ = writeln!(out, "rb_col_{pos}:");
        for &(prev_ci, _) in &nz_cols[..pos] {
            let _ = writeln!(out, "  call void @__slime_free(ptr %new{prev_ci})");
        }
        let _ = writeln!(out, "  br label %fail");
    }
    if !has_nonzero_col {
        let _ = writeln!(out, "alloc_col_0:");
        let _ = writeln!(out, "  br label %alloc_d2s");
    }
    let _ = writeln!(out, "alloc_d2s:");
    let _ = writeln!(out, "  %index_bytes = mul i64 %ncap64, 4");
    let _ = writeln!(out, "  %ndb = add i64 %index_bytes, 4");
    let _ = writeln!(out, "  %new_d2s = call ptr @__slime_try_alloc(i64 %ndb)");
    let _ = writeln!(out, "  %null_d2s = icmp eq ptr %new_d2s, null");
    let _ = writeln!(out, "  br i1 %null_d2s, label %rb_d2s, label %commit");
    let _ = writeln!(out, "rb_d2s:");
    for &(prev_ci, _) in &nz_cols {
        let _ = writeln!(out, "  call void @__slime_free(ptr %new{prev_ci})");
    }
    let _ = writeln!(out, "  br label %fail");
    let _ = writeln!(out, "commit:");
    let _ = writeln!(out, "  %len64 = zext i32 %len to i64");
    for &(ci, sz) in &nz_cols {
        let _ = writeln!(out, "  %cp{ci} = getelementptr ptr, ptr %cols, i32 {ci}");
        let _ = writeln!(out, "  %old{ci} = load ptr, ptr %cp{ci}{cols_tbaa}");
        let _ = writeln!(out, "  %ob{ci} = mul i64 %len64, {sz}");
        let _ = writeln!(out, "  call void @__slime_memcpy(ptr %new{ci}, ptr %old{ci}, i64 %ob{ci})");
        let _ = writeln!(out, "  call void @__slime_free(ptr %old{ci})");
        let _ = writeln!(out, "  store ptr %new{ci}, ptr %cp{ci}{cols_tbaa}");
    }
    let _ = writeln!(out, "  %d2s_p = getelementptr %slime.Table, ptr %t, i32 0, i32 7");
    let _ = writeln!(out, "  %old_d2s = load ptr, ptr %d2s_p{hdr_tbaa}");
    let _ = writeln!(out, "  %odb = mul i64 %len64, 4");
    let _ = writeln!(out, "  call void @__slime_memcpy(ptr %new_d2s, ptr %old_d2s, i64 %odb)");
    emit_advance_growth(out);
    let _ = writeln!(out, "  call void @__slime_free(ptr %old_d2s)");
    let _ = writeln!(out, "  store ptr %new_d2s, ptr %d2s_p{hdr_tbaa}");
    let _ = writeln!(out, "  store i32 %needed, ptr %cap_p{hdr_tbaa}");
    let _ = writeln!(out, "  br label %ok");
    let _ = writeln!(out, "ok:");
    let _ = writeln!(out, "  ret i1 true");
    let _ = writeln!(out, "fail:");
    let _ = writeln!(out, "  ret i1 false");
    let _ = writeln!(out, "}}");

    // 3. grow_slots(ptr %t, i32 %minimum) — atomic two-phase allocation of slots and free list.
    let _ = writeln!(
        out,
        "define internal void @__slime_tbl{}_grow_slots(ptr %t, i32 %minimum) nounwind #0 {{",
        etid
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %scap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 5");
    let _ = writeln!(out, "  %scap = load i32, ptr %scap_p");
    let _ = writeln!(out, "  %sc_res = call {{ i32, i1 }} @llvm.umul.with.overflow.i32(i32 %scap, i32 2)");
    let _ = writeln!(out, "  %double = extractvalue {{ i32, i1 }} %sc_res, 0");
    let _ = writeln!(out, "  %sc_ovf = extractvalue {{ i32, i1 }} %sc_res, 1");
    let _ = writeln!(out, "  %automatic = icmp eq i32 %minimum, 0");
    let _ = writeln!(out, "  %first_slots = icmp eq i32 %scap, 0");
    let _ = writeln!(out, "  %next_slots = select i1 %first_slots, i32 4, i32 %double");
    let _ = writeln!(out, "  %nscap = select i1 %automatic, i32 %next_slots, i32 %minimum");
    let _ = writeln!(out, "  %failed = and i1 %automatic, %sc_ovf");
    let _ = writeln!(out, "  br i1 %failed, label %gs_oom, label %gs_ok");
    let _ = writeln!(out, "gs_oom:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %gs_s64 = zext i32 %scap to i64");
        let _ = writeln!(out, "  %gs_req = mul i64 %gs_s64, 24");
        emit_helper_trap(out, trap_mode, TrapCode::OutOfMemory, "%gs_req", "0");
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::OutOfMemory as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "gs_ok:");
    let _ = writeln!(out, "  %slen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 4");
    let _ = writeln!(out, "  %slen = load i32, ptr %slen_p");
    let _ = writeln!(out, "  %slots_p = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %old_s = load ptr, ptr %slots_p");
    let _ = writeln!(out, "  %fl_p = getelementptr %slime.Table, ptr %t, i32 0, i32 8");
    let _ = writeln!(out, "  %old_fl = load ptr, ptr %fl_p");
    let _ = writeln!(out, "  %nscap64 = zext i32 %nscap to i64");
    let _ = writeln!(out, "  %slen64 = zext i32 %slen to i64");
    // Phase 1: allocate both replacement buffers fallibly so OOM never leaks `%new_s`.
    crate::limits::emit_checked_mul_bytes(out, "nsb", "%nscap64", 12, "%nsb", "gs_oom", "gs_nsb_ok");
    let _ = writeln!(out, "  %new_s = call ptr @__slime_try_alloc(i64 %nsb)");
    let _ = writeln!(out, "  %new_s_null = icmp eq ptr %new_s, null");
    let _ = writeln!(out, "  br i1 %new_s_null, label %gs_oom, label %gs_alloc_fl");
    let _ = writeln!(out, "gs_alloc_fl:");
    crate::limits::emit_checked_mul_bytes(out, "nfb", "%nscap64", 4, "%nfb", "gs_oom_free_s", "gs_nfb_ok");
    let _ = writeln!(out, "  %new_fl = call ptr @__slime_try_alloc(i64 %nfb)");
    let _ = writeln!(out, "  %new_fl_null = icmp eq ptr %new_fl, null");
    let _ = writeln!(out, "  br i1 %new_fl_null, label %gs_oom_free_s, label %gs_copy");
    let _ = writeln!(out, "gs_oom_free_s:");
    let _ = writeln!(out, "  call void @__slime_free(ptr %new_s)");
    let _ = writeln!(out, "  br label %gs_oom");
    let _ = writeln!(out, "gs_copy:");
    // Phase 2: copy slots and rebuild free list linearly, then swap & free old buffers.
    let _ = writeln!(out, "  %osb = mul i64 %slen64, 12");
    let _ = writeln!(
        out,
        "  call void @__slime_memcpy(ptr %new_s, ptr %old_s, i64 %osb)"
    );
    let _ = writeln!(out, "  %head_p = getelementptr %slime.Table, ptr %t, i32 0, i32 9");
    let _ = writeln!(out, "  %head = load i32, ptr %head_p");
    let _ = writeln!(out, "  %flen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 11");
    let _ = writeln!(out, "  %flen = load i32, ptr %flen_p");
    let _ = writeln!(out, "  br label %fl_loop");
    let _ = writeln!(out, "fl_loop:");
    let _ = writeln!(out, "  %i = phi i32 [ 0, %gs_copy ], [ %ni, %fl_body ]");
    let _ = writeln!(out, "  %done = icmp uge i32 %i, %flen");
    let _ = writeln!(out, "  br i1 %done, label %fl_done, label %fl_body");
    let _ = writeln!(out, "fl_body:");
    let _ = writeln!(out, "  %hi = add i32 %head, %i");
    let _ = writeln!(out, "  %src_i = urem i32 %hi, %scap");
    let _ = writeln!(out, "  %sp = getelementptr i32, ptr %old_fl, i32 %src_i");
    let _ = writeln!(out, "  %sv = load i32, ptr %sp");
    let _ = writeln!(out, "  %dp = getelementptr i32, ptr %new_fl, i32 %i");
    let _ = writeln!(out, "  store i32 %sv, ptr %dp");
    let _ = writeln!(out, "  %ni = add i32 %i, 1");
    let _ = writeln!(out, "  br label %fl_loop");
    let _ = writeln!(out, "fl_done:");
    let _ = writeln!(out, "  call void @__slime_free(ptr %old_s)");
    let _ = writeln!(out, "  call void @__slime_free(ptr %old_fl)");
    let _ = writeln!(out, "  store ptr %new_s, ptr %slots_p");
    let _ = writeln!(out, "  store ptr %new_fl, ptr %fl_p");
    let _ = writeln!(out, "  store i32 0, ptr %head_p");
    let _ = writeln!(out, "  %tail_p = getelementptr %slime.Table, ptr %t, i32 0, i32 10");
    let _ = writeln!(out, "  store i32 %flen, ptr %tail_p");
    let _ = writeln!(out, "  store i32 %nscap, ptr %scap_p");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");

    // 4. write_row(ptr %t, i32 %didx, row_ty %val)
    let _ = writeln!(
        out,
        "define internal void @__slime_tbl{}_write_at(ptr %t, i32 %didx, {} %val) nounwind #0 {{",
        etid, row_ty
    );
    let _ = writeln!(out, "entry:");
    if has_nonzero_col {
        let _ = writeln!(out, "  %didx64 = zext i32 %didx to i64");
        let _ = writeln!(out, "  %cols_p = getelementptr %slime.Table, ptr %t, i32 0, i32 0");
        let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p{hdr_tbaa}");
        for (ci, (cty, sz)) in col_meta.iter().enumerate() {
            if *sz == 0 {
                continue;
            }
            let col = &col_specs[ci];
            let col_tbaa = tbaa.col_suffix(ci, &col.ty);
            let _ = writeln!(out, "  %cp{} = getelementptr ptr, ptr %cols, i32 {}", ci, ci);
            let _ = writeln!(out, "  %c{} = load ptr, ptr %cp{}{}", ci, ci, cols_tbaa);
            let _ = writeln!(out, "  %ep{} = getelementptr inbounds {}, ptr %c{}, i64 %didx64", ci, cty, ci);
            if is_struct {
                if let Some((lane, n)) = col.vec_lane {
                    if lane == 0 {
                        let _ = writeln!(out, "  %vf{} = extractvalue {} %val, {}", col.field_idx, row_ty, col.field_idx);
                    }
                    let _ = writeln!(out, "  %fv{} = extractvalue [{} x float] %vf{}, {}", ci, n, col.field_idx, lane);
                    let _ = writeln!(out, "  store {} %fv{}, ptr %ep{}{}", cty, ci, ci, col_tbaa);
                } else {
                    let _ = writeln!(out, "  %fv{} = extractvalue {} %val, {}", ci, row_ty, col.field_idx);
                    let _ = writeln!(out, "  store {} %fv{}, ptr %ep{}{}", cty, ci, ci, col_tbaa);
                }
            } else if let Some((lane, _)) = col.vec_lane {
                let _ = writeln!(out, "  %fv{} = extractvalue {} %val, {}", ci, row_ty, lane);
                let _ = writeln!(out, "  store {} %fv{}, ptr %ep{}{}", cty, ci, ci, col_tbaa);
            } else {
                let _ = writeln!(out, "  store {} %val, ptr %ep{}{}", cty, ci, col_tbaa);
            }
        }
    }
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");

    // 5. read_row(ptr %t, i32 %didx) -> row_ty
    let _ = writeln!(
        out,
        "define internal {} @__slime_tbl{}_read_at(ptr %t, i32 %didx) nounwind #0 {{",
        row_ty, etid
    );
    let _ = writeln!(out, "entry:");
    if !has_nonzero_col {
        let _ = writeln!(out, "  ret {} zeroinitializer", row_ty);
    } else {
        let _ = writeln!(out, "  %didx64 = zext i32 %didx to i64");
        let _ = writeln!(out, "  %cols_p = getelementptr %slime.Table, ptr %t, i32 0, i32 0");
        let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p{hdr_tbaa}");
        if is_struct {
            let mut prev = "undef".to_string();
            let mut vec_prev = String::new();
            for (ci, (cty, sz)) in col_meta.iter().enumerate() {
                let col = &col_specs[ci];
                if *sz == 0 {
                    let cur = format!("%acc{}", ci);
                    let _ = writeln!(out, "  {} = insertvalue {} {}, {} zeroinitializer, {}", cur, row_ty, prev, cty, col.field_idx);
                    prev = cur;
                    continue;
                }
                let col_tbaa = tbaa.col_suffix(ci, &col.ty);
                let _ = writeln!(out, "  %cp{} = getelementptr ptr, ptr %cols, i32 {}", ci, ci);
                let _ = writeln!(out, "  %c{} = load ptr, ptr %cp{}{}", ci, ci, cols_tbaa);
                let _ = writeln!(out, "  %ep{} = getelementptr inbounds {}, ptr %c{}, i64 %didx64", ci, cty, ci);
                let _ = writeln!(out, "  %fv{} = load {}, ptr %ep{}{}", ci, cty, ci, col_tbaa);
                if let Some((lane, n)) = col.vec_lane {
                    let base = if lane == 0 { "undef" } else { &vec_prev };
                    let vcur = format!("%vacc{}", ci);
                    let _ = writeln!(out, "  {} = insertvalue [{} x float] {}, float %fv{}, {}", vcur, n, base, ci, lane);
                    vec_prev = vcur;
                    if lane + 1 == n {
                        let cur = format!("%acc{}", ci);
                        let _ = writeln!(out, "  {} = insertvalue {} {}, [{} x float] {}, {}", cur, row_ty, prev, n, vec_prev, col.field_idx);
                        prev = cur;
                    }
                } else {
                    let cur = format!("%acc{}", ci);
                    let _ = writeln!(out, "  {} = insertvalue {} {}, {} %fv{}, {}", cur, row_ty, prev, cty, ci, col.field_idx);
                    prev = cur;
                }
            }
            let _ = writeln!(out, "  ret {} {}", row_ty, prev);
        } else if col_specs.len() > 1 {
            let mut prev = "undef".to_string();
            for (ci, (cty, sz)) in col_meta.iter().enumerate() {
                let col = &col_specs[ci];
                if *sz == 0 {
                    let cur = format!("%acc{}", ci);
                    let _ = writeln!(out, "  {} = insertvalue {} {}, {} zeroinitializer, {}", cur, row_ty, prev, cty, ci);
                    prev = cur;
                    continue;
                }
                let col_tbaa = tbaa.col_suffix(ci, &col.ty);
                let _ = writeln!(out, "  %cp{} = getelementptr ptr, ptr %cols, i32 {}", ci, ci);
                let _ = writeln!(out, "  %c{} = load ptr, ptr %cp{}{}", ci, ci, cols_tbaa);
                let _ = writeln!(out, "  %ep{} = getelementptr inbounds {}, ptr %c{}, i64 %didx64", ci, cty, ci);
                let _ = writeln!(out, "  %fv{} = load {}, ptr %ep{}{}", ci, cty, ci, col_tbaa);
                let cur = format!("%acc{}", ci);
                let _ = writeln!(out, "  {} = insertvalue {} {}, {} %fv{}, {}", cur, row_ty, prev, cty, ci, ci);
                prev = cur;
            }
            let _ = writeln!(out, "  ret {} {}", row_ty, prev);
        } else {
            let cty = &col_meta[0].0;
            let col_tbaa = tbaa.col_suffix(0, &col_specs[0].ty);
            let _ = writeln!(out, "  %cp0 = getelementptr ptr, ptr %cols, i32 0");
            let _ = writeln!(out, "  %c0 = load ptr, ptr %cp0{cols_tbaa}");
            let _ = writeln!(out, "  %ep0 = getelementptr inbounds {}, ptr %c0, i64 %didx64", cty);
            let _ = writeln!(out, "  %v = load {}, ptr %ep0{}", cty, col_tbaa);
            let _ = writeln!(out, "  ret {} %v", cty);
        }
    }
    let _ = writeln!(out, "}}");

    // 6. insert(ptr %t, row_ty %val) -> %slime.Handle
    let _ = writeln!(
        out,
        "define internal %slime.Handle @__slime_tbl{}_insert(ptr %t, {} %val) nounwind #0 {{",
        etid, row_ty
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Table, ptr %t, i32 0, i32 1");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p");
    let _ = writeln!(out, "  %cap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 2");
    let _ = writeln!(out, "  %cap = load i32, ptr %cap_p");
    let _ = writeln!(out, "  %need_g = icmp uge i32 %len, %cap");
    let _ = writeln!(out, "  br i1 %need_g, label %do_grow, label %write");
    let _ = writeln!(out, "do_grow:");
    let _ = writeln!(out, "  %nc_res = call {{ i32, i1 }} @llvm.umul.with.overflow.i32(i32 %cap, i32 2)");
    let _ = writeln!(out, "  %double_cap = extractvalue {{ i32, i1 }} %nc_res, 0");
    let _ = writeln!(out, "  %first = icmp eq i32 %cap, 0");
    let _ = writeln!(out, "  %ncap = select i1 %first, i32 4, i32 %double_cap");
    let _ = writeln!(out, "  %nc_ovf = extractvalue {{ i32, i1 }} %nc_res, 1");
    let _ = writeln!(out, "  br i1 %nc_ovf, label %ins_oom, label %ins_grow");
    let _ = writeln!(out, "ins_oom:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %ins_c64 = zext i32 %cap to i64");
        emit_helper_trap(out, trap_mode, TrapCode::OutOfMemory, "%ins_c64", "0");
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::OutOfMemory as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "ins_grow:");
    let _ = writeln!(out, "  call void @__slime_tbl{}_grow(ptr %t, i32 %ncap)", etid);
    let _ = writeln!(out, "  br label %write");
    let _ = writeln!(out, "write:");
    let _ = writeln!(out, "  call void @__slime_tbl{}_write_at(ptr %t, i32 %len, {} %val)", etid, row_ty);
    let _ = writeln!(out, "  %flen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 11");
    let _ = writeln!(out, "  %flen = load i32, ptr %flen_p");
    let _ = writeln!(out, "  %has_free = icmp ne i32 %flen, 0");
    let _ = writeln!(out, "  br i1 %has_free, label %pop_free, label %new_slot");
    let _ = writeln!(out, "pop_free:");
    let _ = writeln!(out, "  %fl_p = getelementptr %slime.Table, ptr %t, i32 0, i32 8");
    let _ = writeln!(out, "  %fl = load ptr, ptr %fl_p");
    let _ = writeln!(out, "  %head_p = getelementptr %slime.Table, ptr %t, i32 0, i32 9");
    let _ = writeln!(out, "  %head = load i32, ptr %head_p");
    let _ = writeln!(out, "  %scap_p0 = getelementptr %slime.Table, ptr %t, i32 0, i32 5");
    let _ = writeln!(out, "  %scap0 = load i32, ptr %scap_p0");
    let _ = writeln!(out, "  %fsp = getelementptr i32, ptr %fl, i32 %head");
    let _ = writeln!(out, "  %fslot = load i32, ptr %fsp");
    let _ = writeln!(out, "  %h1 = add i32 %head, 1");
    let _ = writeln!(out, "  %hwrap = icmp eq i32 %h1, %scap0");
    let _ = writeln!(out, "  %nhead = select i1 %hwrap, i32 0, i32 %h1");
    let _ = writeln!(out, "  store i32 %nhead, ptr %head_p");
    let _ = writeln!(out, "  %nflen = sub i32 %flen, 1");
    let _ = writeln!(out, "  store i32 %nflen, ptr %flen_p");
    let _ = writeln!(out, "  %slots_p0 = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots0 = load ptr, ptr %slots_p0");
    let _ = writeln!(out, "  %ep0 = getelementptr %slime.Slot, ptr %slots0, i32 %fslot");
    let _ = writeln!(out, "  %ep0_gen = getelementptr %slime.Slot, ptr %ep0, i32 0, i32 0");
    let _ = writeln!(out, "  %fgen = load i32, ptr %ep0_gen");
    let _ = writeln!(out, "  %ep0_d = getelementptr %slime.Slot, ptr %ep0, i32 0, i32 1");
    let _ = writeln!(out, "  store i32 %len, ptr %ep0_d");
    let _ = writeln!(out, "  %ep0_f = getelementptr %slime.Slot, ptr %ep0, i32 0, i32 2");
    let _ = writeln!(out, "  store i32 1, ptr %ep0_f");
    let _ = writeln!(out, "  br label %finish");
    let _ = writeln!(out, "new_slot:");
    let _ = writeln!(out, "  %slen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 4");
    let _ = writeln!(out, "  %slen = load i32, ptr %slen_p");
    let _ = writeln!(out, "  %scap_p1 = getelementptr %slime.Table, ptr %t, i32 0, i32 5");
    let _ = writeln!(out, "  %scap1 = load i32, ptr %scap_p1");
    let _ = writeln!(out, "  %need_sg = icmp uge i32 %slen, %scap1");
    let _ = writeln!(out, "  br i1 %need_sg, label %gs, label %ns_ok");
    let _ = writeln!(out, "gs:");
    let _ = writeln!(out, "  call void @__slime_tbl{}_grow_slots(ptr %t, i32 0)", etid);
    let _ = writeln!(out, "  br label %ns_ok");
    let _ = writeln!(out, "ns_ok:");
    let _ = writeln!(out, "  %slots_p1 = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots1 = load ptr, ptr %slots_p1");
    let _ = writeln!(out, "  %ep1 = getelementptr %slime.Slot, ptr %slots1, i32 %slen");
    let _ = writeln!(out, "  %ep1_gen = getelementptr %slime.Slot, ptr %ep1, i32 0, i32 0");
    let _ = writeln!(out, "  store i32 1, ptr %ep1_gen");
    let _ = writeln!(out, "  %ep1_d = getelementptr %slime.Slot, ptr %ep1, i32 0, i32 1");
    let _ = writeln!(out, "  store i32 %len, ptr %ep1_d");
    let _ = writeln!(out, "  %ep1_f = getelementptr %slime.Slot, ptr %ep1, i32 0, i32 2");
    let _ = writeln!(out, "  store i32 1, ptr %ep1_f");
    let _ = writeln!(out, "  %nslen = add i32 %slen, 1");
    let _ = writeln!(out, "  store i32 %nslen, ptr %slen_p");
    let _ = writeln!(out, "  br label %finish");
    let _ = writeln!(out, "finish:");
    let _ = writeln!(out, "  %out_slot = phi i32 [ %fslot, %pop_free ], [ %slen, %ns_ok ]");
    let _ = writeln!(out, "  %out_gen = phi i32 [ %fgen, %pop_free ], [ 1, %ns_ok ]");
    let _ = writeln!(out, "  %d2s_p = getelementptr %slime.Table, ptr %t, i32 0, i32 7");
    let _ = writeln!(out, "  %d2s = load ptr, ptr %d2s_p");
    let _ = writeln!(out, "  %dp = getelementptr i32, ptr %d2s, i32 %len");
    let _ = writeln!(out, "  store i32 %out_slot, ptr %dp");
    let _ = writeln!(out, "  %nlen = add i32 %len, 1");
    let _ = writeln!(out, "  store i32 %nlen, ptr %len_p");
    let _ = writeln!(out, "  %tid_p = getelementptr %slime.Table, ptr %t, i32 0, i32 3");
    let _ = writeln!(out, "  %tid = load i32, ptr %tid_p");
    let _ = writeln!(out, "  %hr0 = insertvalue %slime.Handle undef, i32 %tid, 0");
    let _ = writeln!(out, "  %hr1 = insertvalue %slime.Handle %hr0, i32 %out_slot, 1");
    let _ = writeln!(out, "  %hr2 = insertvalue %slime.Handle %hr1, i32 %out_gen, 2");
    let _ = writeln!(out, "  ret %slime.Handle %hr2");
    let _ = writeln!(out, "}}");

    // 6b. try_insert(ptr %t, row_ty %val) -> { i1, %slime.Handle } (fixed capacity, zero allocation)
    let _ = writeln!(
        out,
        "define internal {{ i1, %slime.Handle }} @__slime_tbl{}_try_insert(ptr %t, {} %val) nounwind #0 {{",
        etid, row_ty
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Table, ptr %t, i32 0, i32 1");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p");
    let _ = writeln!(out, "  %cap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 2");
    let _ = writeln!(out, "  %cap = load i32, ptr %cap_p");
    let _ = writeln!(out, "  %full_dense = icmp uge i32 %len, %cap");
    let _ = writeln!(out, "  br i1 %full_dense, label %full, label %chk_slot_cap");
    let _ = writeln!(out, "chk_slot_cap:");
    let _ = writeln!(out, "  %flen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 11");
    let _ = writeln!(out, "  %flen = load i32, ptr %flen_p");
    let _ = writeln!(out, "  %has_free = icmp ne i32 %flen, 0");
    let _ = writeln!(out, "  br i1 %has_free, label %pop_free, label %chk_new_slot");
    let _ = writeln!(out, "chk_new_slot:");
    let _ = writeln!(out, "  %slen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 4");
    let _ = writeln!(out, "  %slen = load i32, ptr %slen_p");
    let _ = writeln!(out, "  %scap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 5");
    let _ = writeln!(out, "  %scap = load i32, ptr %scap_p");
    let _ = writeln!(out, "  %full_slots = icmp uge i32 %slen, %scap");
    let _ = writeln!(out, "  br i1 %full_slots, label %full, label %new_slot");
    let _ = writeln!(out, "pop_free:");
    let _ = writeln!(out, "  call void @__slime_tbl{}_write_at(ptr %t, i32 %len, {} %val)", etid, row_ty);
    let _ = writeln!(out, "  %fl_p = getelementptr %slime.Table, ptr %t, i32 0, i32 8");
    let _ = writeln!(out, "  %fl = load ptr, ptr %fl_p");
    let _ = writeln!(out, "  %head_p = getelementptr %slime.Table, ptr %t, i32 0, i32 9");
    let _ = writeln!(out, "  %head = load i32, ptr %head_p");
    let _ = writeln!(out, "  %scap_p0 = getelementptr %slime.Table, ptr %t, i32 0, i32 5");
    let _ = writeln!(out, "  %scap0 = load i32, ptr %scap_p0");
    let _ = writeln!(out, "  %fsp = getelementptr i32, ptr %fl, i32 %head");
    let _ = writeln!(out, "  %fslot = load i32, ptr %fsp");
    let _ = writeln!(out, "  %h1 = add i32 %head, 1");
    let _ = writeln!(out, "  %hwrap = icmp eq i32 %h1, %scap0");
    let _ = writeln!(out, "  %nhead = select i1 %hwrap, i32 0, i32 %h1");
    let _ = writeln!(out, "  store i32 %nhead, ptr %head_p");
    let _ = writeln!(out, "  %nflen = sub i32 %flen, 1");
    let _ = writeln!(out, "  store i32 %nflen, ptr %flen_p");
    let _ = writeln!(out, "  %slots_p0 = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots0 = load ptr, ptr %slots_p0");
    let _ = writeln!(out, "  %ep0 = getelementptr %slime.Slot, ptr %slots0, i32 %fslot");
    let _ = writeln!(out, "  %ep0_gen = getelementptr %slime.Slot, ptr %ep0, i32 0, i32 0");
    let _ = writeln!(out, "  %fgen = load i32, ptr %ep0_gen");
    let _ = writeln!(out, "  %ep0_d = getelementptr %slime.Slot, ptr %ep0, i32 0, i32 1");
    let _ = writeln!(out, "  store i32 %len, ptr %ep0_d");
    let _ = writeln!(out, "  %ep0_f = getelementptr %slime.Slot, ptr %ep0, i32 0, i32 2");
    let _ = writeln!(out, "  store i32 1, ptr %ep0_f");
    let _ = writeln!(out, "  br label %finish");
    let _ = writeln!(out, "new_slot:");
    let _ = writeln!(out, "  call void @__slime_tbl{}_write_at(ptr %t, i32 %len, {} %val)", etid, row_ty);
    let _ = writeln!(out, "  %slots_p1 = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots1 = load ptr, ptr %slots_p1");
    let _ = writeln!(out, "  %ep1 = getelementptr %slime.Slot, ptr %slots1, i32 %slen");
    let _ = writeln!(out, "  %ep1_gen = getelementptr %slime.Slot, ptr %ep1, i32 0, i32 0");
    let _ = writeln!(out, "  store i32 1, ptr %ep1_gen");
    let _ = writeln!(out, "  %ep1_d = getelementptr %slime.Slot, ptr %ep1, i32 0, i32 1");
    let _ = writeln!(out, "  store i32 %len, ptr %ep1_d");
    let _ = writeln!(out, "  %ep1_f = getelementptr %slime.Slot, ptr %ep1, i32 0, i32 2");
    let _ = writeln!(out, "  store i32 1, ptr %ep1_f");
    let _ = writeln!(out, "  %nslen = add i32 %slen, 1");
    let _ = writeln!(out, "  store i32 %nslen, ptr %slen_p");
    let _ = writeln!(out, "  br label %finish");
    let _ = writeln!(out, "finish:");
    let _ = writeln!(out, "  %out_slot = phi i32 [ %fslot, %pop_free ], [ %slen, %new_slot ]");
    let _ = writeln!(out, "  %out_gen = phi i32 [ %fgen, %pop_free ], [ 1, %new_slot ]");
    let _ = writeln!(out, "  %d2s_p = getelementptr %slime.Table, ptr %t, i32 0, i32 7");
    let _ = writeln!(out, "  %d2s = load ptr, ptr %d2s_p");
    let _ = writeln!(out, "  %dp = getelementptr i32, ptr %d2s, i32 %len");
    let _ = writeln!(out, "  store i32 %out_slot, ptr %dp");
    let _ = writeln!(out, "  %nlen = add i32 %len, 1");
    let _ = writeln!(out, "  store i32 %nlen, ptr %len_p");
    let _ = writeln!(out, "  %tid_p = getelementptr %slime.Table, ptr %t, i32 0, i32 3");
    let _ = writeln!(out, "  %tid = load i32, ptr %tid_p");
    let _ = writeln!(out, "  %hr0 = insertvalue %slime.Handle undef, i32 %tid, 0");
    let _ = writeln!(out, "  %hr1 = insertvalue %slime.Handle %hr0, i32 %out_slot, 1");
    let _ = writeln!(out, "  %hr2 = insertvalue %slime.Handle %hr1, i32 %out_gen, 2");
    let _ = writeln!(out, "  %ok0 = insertvalue {{ i1, %slime.Handle }} undef, i1 true, 0");
    let _ = writeln!(out, "  %ok1 = insertvalue {{ i1, %slime.Handle }} %ok0, %slime.Handle %hr2, 1");
    let _ = writeln!(out, "  ret {{ i1, %slime.Handle }} %ok1");
    let _ = writeln!(out, "full:");
    let _ = writeln!(out, "  ret {{ i1, %slime.Handle }} zeroinitializer");
    let _ = writeln!(out, "}}");

    let needs_drop = m.type_needs_drop(&tt.elem_ty);
    // 7. remove_stable(ptr %t, %slime.Handle %h[, i1 %do_drop]) -> i1
    let drop_param = if needs_drop { ", i1 %do_drop" } else { "" };
    let _ = writeln!(
        out,
        "define internal i1 @__slime_tbl{}_remove(ptr %t, %slime.Handle %h{drop_param}) nounwind #0 {{",
        etid
    );
    let _ = writeln!(out, "entry:");
    if needs_drop {
        let _ = writeln!(out, "  %rm_buf = alloca {row_ty}");
    }
    let _ = writeln!(out, "  %tid_p = getelementptr %slime.Table, ptr %t, i32 0, i32 3");
    let _ = writeln!(out, "  %tid = load i32, ptr %tid_p");
    let _ = writeln!(out, "  %htid = extractvalue %slime.Handle %h, 0");
    let _ = writeln!(out, "  %same_t = icmp eq i32 %tid, %htid");
    let _ = writeln!(out, "  br i1 %same_t, label %chk, label %wrong_tbl");
    let _ = writeln!(out, "chk:");
    let _ = writeln!(out, "  %has = call i1 @__slime_tbl_contains(ptr %t, %slime.Handle %h)");
    let _ = writeln!(out, "  br i1 %has, label %do_rm, label %ret_false");
    let _ = writeln!(out, "do_rm:");
    let _ = writeln!(out, "  %hslot = extractvalue %slime.Handle %h, 1");
    let _ = writeln!(out, "  %slots_p = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots = load ptr, ptr %slots_p");
    let _ = writeln!(out, "  %ep = getelementptr %slime.Slot, ptr %slots, i32 %hslot");
    let _ = writeln!(out, "  %didx_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 1");
    let _ = writeln!(out, "  %didx = load i32, ptr %didx_p");
    if needs_drop {
        let _ = writeln!(out, "  br i1 %do_drop, label %drop_rm, label %after_drop_rm");
        let _ = writeln!(out, "drop_rm:");
        let _ = writeln!(out, "  %rm_val = call {row_ty} @__slime_tbl{etid}_read_at(ptr %t, i32 %didx)");
        let _ = writeln!(out, "  store {row_ty} %rm_val, ptr %rm_buf");
        let _ = writeln!(out, "  call void @__slime_drop_elem_tbl_{etid}(ptr %rm_buf)");
        let _ = writeln!(out, "  br label %after_drop_rm");
        let _ = writeln!(out, "after_drop_rm:");
    }
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Table, ptr %t, i32 0, i32 1");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p");
    let _ = writeln!(out, "  %nlen = sub i32 %len, 1");
    let _ = writeln!(out, "  %tail_cnt = sub i32 %nlen, %didx");
    let _ = writeln!(out, "  %has_tail = icmp ne i32 %tail_cnt, 0");
    let _ = writeln!(out, "  br i1 %has_tail, label %shift, label %finish");
    let _ = writeln!(out, "shift:");
    let _ = writeln!(out, "  %cols_p = getelementptr %slime.Table, ptr %t, i32 0, i32 0");
    let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p");
    let _ = writeln!(out, "  %tc64 = zext i32 %tail_cnt to i64");
    let _ = writeln!(out, "  %d1 = add i32 %didx, 1");
    for (ci, (cty, sz)) in col_meta.iter().enumerate() {
        let _ = writeln!(out, "  %cp{} = getelementptr ptr, ptr %cols, i32 {}", ci, ci);
        let _ = writeln!(out, "  %c{} = load ptr, ptr %cp{}", ci, ci);
        let _ = writeln!(out, "  %dst{} = getelementptr {}, ptr %c{}, i32 %didx", ci, cty, ci);
        let _ = writeln!(out, "  %src{} = getelementptr {}, ptr %c{}, i32 %d1", ci, cty, ci);
        let _ = writeln!(out, "  %mb{} = mul i64 %tc64, {}", ci, sz);
        let _ = writeln!(
            out,
            "  call void @__slime_memmove(ptr %dst{}, ptr %src{}, i64 %mb{})",
            ci, ci, ci
        );
    }
    let _ = writeln!(out, "  %d2s_p = getelementptr %slime.Table, ptr %t, i32 0, i32 7");
    let _ = writeln!(out, "  %d2s = load ptr, ptr %d2s_p");
    let _ = writeln!(out, "  %ddst = getelementptr i32, ptr %d2s, i32 %didx");
    let _ = writeln!(out, "  %dsrc = getelementptr i32, ptr %d2s, i32 %d1");
    let _ = writeln!(out, "  %dmb = mul i64 %tc64, 4");
    let _ = writeln!(
        out,
        "  call void @__slime_memmove(ptr %ddst, ptr %dsrc, i64 %dmb)"
    );
    let _ = writeln!(out, "  br label %fix_loop");
    let _ = writeln!(out, "fix_loop:");
    let _ = writeln!(out, "  %fi = phi i32 [ %didx, %shift ], [ %nfi, %fix_body ]");
    let _ = writeln!(out, "  %fdone = icmp uge i32 %fi, %nlen");
    let _ = writeln!(out, "  br i1 %fdone, label %finish, label %fix_body");
    let _ = writeln!(out, "fix_body:");
    let _ = writeln!(out, "  %fsp = getelementptr i32, ptr %d2s, i32 %fi");
    let _ = writeln!(out, "  %fs = load i32, ptr %fsp");
    let _ = writeln!(out, "  %fep = getelementptr %slime.Slot, ptr %slots, i32 %fs");
    let _ = writeln!(out, "  %fep_d = getelementptr %slime.Slot, ptr %fep, i32 0, i32 1");
    let _ = writeln!(out, "  store i32 %fi, ptr %fep_d");
    let _ = writeln!(out, "  %nfi = add i32 %fi, 1");
    let _ = writeln!(out, "  br label %fix_loop");
    let _ = writeln!(out, "finish:");
    let _ = writeln!(out, "  store i32 %nlen, ptr %len_p");
    let _ = writeln!(out, "  call void @__slime_tbl_retire(ptr %t, i32 %hslot)");
    let _ = writeln!(out, "  ret i1 true");
    let _ = writeln!(out, "ret_false:");
    let _ = writeln!(out, "  ret i1 false");
    let _ = writeln!(out, "wrong_tbl:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %wt_tid64 = zext i32 %tid to i64");
        let _ = writeln!(out, "  %wt_htid64 = zext i32 %htid to i64");
        emit_helper_trap(out, trap_mode, TrapCode::WrongTable, "%wt_tid64", "%wt_htid64");
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::WrongTable as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "}}");

    // 8. swap_remove(ptr %t, %slime.Handle %h[, i1 %do_drop]) -> i1
    let _ = writeln!(
        out,
        "define internal i1 @__slime_tbl{}_swap_remove(ptr %t, %slime.Handle %h{drop_param}) nounwind #0 {{",
        etid
    );
    let _ = writeln!(out, "entry:");
    if needs_drop {
        let _ = writeln!(out, "  %rm_buf = alloca {row_ty}");
    }
    let _ = writeln!(out, "  %tid_p = getelementptr %slime.Table, ptr %t, i32 0, i32 3");
    let _ = writeln!(out, "  %tid = load i32, ptr %tid_p");
    let _ = writeln!(out, "  %htid = extractvalue %slime.Handle %h, 0");
    let _ = writeln!(out, "  %same_t = icmp eq i32 %tid, %htid");
    let _ = writeln!(out, "  br i1 %same_t, label %chk, label %wrong_tbl");
    let _ = writeln!(out, "chk:");
    let _ = writeln!(out, "  %has = call i1 @__slime_tbl_contains(ptr %t, %slime.Handle %h)");
    let _ = writeln!(out, "  br i1 %has, label %do_rm, label %ret_false");
    let _ = writeln!(out, "do_rm:");
    let _ = writeln!(out, "  %hslot = extractvalue %slime.Handle %h, 1");
    let _ = writeln!(out, "  %slots_p = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots = load ptr, ptr %slots_p");
    let _ = writeln!(out, "  %ep = getelementptr %slime.Slot, ptr %slots, i32 %hslot");
    let _ = writeln!(out, "  %didx_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 1");
    let _ = writeln!(out, "  %didx = load i32, ptr %didx_p");
    if needs_drop {
        let _ = writeln!(out, "  br i1 %do_drop, label %drop_rm, label %after_drop_rm");
        let _ = writeln!(out, "drop_rm:");
        let _ = writeln!(out, "  %rm_val = call {row_ty} @__slime_tbl{etid}_read_at(ptr %t, i32 %didx)");
        let _ = writeln!(out, "  store {row_ty} %rm_val, ptr %rm_buf");
        let _ = writeln!(out, "  call void @__slime_drop_elem_tbl_{etid}(ptr %rm_buf)");
        let _ = writeln!(out, "  br label %after_drop_rm");
        let _ = writeln!(out, "after_drop_rm:");
    }
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Table, ptr %t, i32 0, i32 1");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p");
    let _ = writeln!(out, "  %last = sub i32 %len, 1");
    let _ = writeln!(out, "  %need_sw = icmp ne i32 %didx, %last");
    let _ = writeln!(out, "  br i1 %need_sw, label %sw, label %finish");
    let _ = writeln!(out, "sw:");
    let _ = writeln!(
        out,
        "  %lv = call {} @__slime_tbl{}_read_at(ptr %t, i32 %last)",
        row_ty, etid
    );
    let _ = writeln!(
        out,
        "  call void @__slime_tbl{}_write_at(ptr %t, i32 %didx, {} %lv)",
        etid, row_ty
    );
    let _ = writeln!(out, "  %d2s_p = getelementptr %slime.Table, ptr %t, i32 0, i32 7");
    let _ = writeln!(out, "  %d2s = load ptr, ptr %d2s_p");
    let _ = writeln!(out, "  %lsp = getelementptr i32, ptr %d2s, i32 %last");
    let _ = writeln!(out, "  %ms = load i32, ptr %lsp");
    let _ = writeln!(out, "  %dsp = getelementptr i32, ptr %d2s, i32 %didx");
    let _ = writeln!(out, "  store i32 %ms, ptr %dsp");
    let _ = writeln!(out, "  %mep = getelementptr %slime.Slot, ptr %slots, i32 %ms");
    let _ = writeln!(out, "  %mep_d = getelementptr %slime.Slot, ptr %mep, i32 0, i32 1");
    let _ = writeln!(out, "  store i32 %didx, ptr %mep_d");
    let _ = writeln!(out, "  br label %finish");
    let _ = writeln!(out, "finish:");
    let _ = writeln!(out, "  store i32 %last, ptr %len_p");
    let _ = writeln!(out, "  call void @__slime_tbl_retire(ptr %t, i32 %hslot)");
    let _ = writeln!(out, "  ret i1 true");
    let _ = writeln!(out, "ret_false:");
    let _ = writeln!(out, "  ret i1 false");
    let _ = writeln!(out, "wrong_tbl:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %wt_tid64 = zext i32 %tid to i64");
        let _ = writeln!(out, "  %wt_htid64 = zext i32 %htid to i64");
        emit_helper_trap(out, trap_mode, TrapCode::WrongTable, "%wt_tid64", "%wt_htid64");
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::WrongTable as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "}}");

    // 9. reserve(ptr %t, i32 %add)
    let _ = writeln!(
        out,
        "define internal void @__slime_tbl{}_reserve(ptr %t, i32 %add) nounwind #0 {{",
        etid
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Table, ptr %t, i32 0, i32 1");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p");
    let _ = writeln!(out, "  %cap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 2");
    let _ = writeln!(out, "  %cap = load i32, ptr %cap_p");
    let _ = writeln!(out, "  %nr = call {{ i32, i1 }} @llvm.uadd.with.overflow.i32(i32 %len, i32 %add)");
    let _ = writeln!(out, "  %needed = extractvalue {{ i32, i1 }} %nr, 0");
    let _ = writeln!(out, "  %ovf = extractvalue {{ i32, i1 }} %nr, 1");
    let _ = writeln!(out, "  br i1 %ovf, label %oom, label %chk");
    let _ = writeln!(out, "chk:");
    let _ = writeln!(out, "  %need_g = icmp ugt i32 %needed, %cap");
    let _ = writeln!(out, "  br i1 %need_g, label %grow, label %slots");
    let _ = writeln!(out, "grow:");
    let _ = writeln!(out, "  call void @__slime_tbl{}_grow(ptr %t, i32 %needed)", etid);
    let _ = writeln!(out, "  br label %slots");
    // A retired slot cannot be reused. Only live and permanently retired
    // slots count against a new reservation, never entries on the free list.
    let _ = writeln!(out, "slots:");
    let _ = writeln!(out, "  %slen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 4");
    let _ = writeln!(out, "  %slen = load i32, ptr %slen_p");
    let _ = writeln!(out, "  %free_p = getelementptr %slime.Table, ptr %t, i32 0, i32 11");
    let _ = writeln!(out, "  %free = load i32, ptr %free_p");
    let _ = writeln!(out, "  %occupied = sub i32 %slen, %free");
    let _ = writeln!(out, "  %sr = call {{ i32, i1 }} @llvm.uadd.with.overflow.i32(i32 %occupied, i32 %add)");
    let _ = writeln!(out, "  %required = extractvalue {{ i32, i1 }} %sr, 0");
    let _ = writeln!(out, "  %sover = extractvalue {{ i32, i1 }} %sr, 1");
    let _ = writeln!(out, "  br i1 %sover, label %oom, label %check_slots");
    let _ = writeln!(out, "check_slots:");
    let _ = writeln!(out, "  %scap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 5");
    let _ = writeln!(out, "  %scap = load i32, ptr %scap_p");
    let _ = writeln!(out, "  %more = icmp ugt i32 %required, %scap");
    let _ = writeln!(out, "  br i1 %more, label %grow_slots, label %done");
    let _ = writeln!(out, "grow_slots:");
    let _ = writeln!(out, "  call void @__slime_tbl{etid}_grow_slots(ptr %t, i32 %required)");
    let _ = writeln!(out, "  br label %done");
    let _ = writeln!(out, "oom:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %r_l64 = zext i32 %len to i64");
        let _ = writeln!(out, "  %r_a64 = zext i32 %add to i64");
        let _ = writeln!(out, "  %r_req = add i64 %r_l64, %r_a64");
        emit_helper_trap(out, trap_mode, TrapCode::OutOfMemory, "%r_req", "0");
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::OutOfMemory as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "done:");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
    Ok(())
}
