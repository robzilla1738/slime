//! Stable two-phase `TableRetainMut` codegen for generational SoA tables.
//!
//! Splits filtering into:
//! 1. A fast surviving-prefix loop (`write == read`) that never reads or writes
//!    handle maps (`d2s`, `slots`, `fl`) and skips writing columns the callback
//!    never mutates (returning immediately on 100% survival).
//! 2. A compaction loop (`write < read`) entered lazily at the first dropped
//!    row, hoisting all column/handle pointers and `slot_cap` once and keeping
//!    `fl_tail`/`fl_len` in SSA registers across the entire loop (storing
//!    `len`, `fl_tail`, and `fl_len` back once on exit).
//!
//! Batch and free-list cursor updates can be duplicated or omitted by
//! target-specific lowering. Keep that arithmetic free of no-wrap promises
//! so the optimization level cannot add new integer overflow assumptions.
//!
//! Preserves exact row order, single callback invocation per input row,
//! `gen == u32::MAX` slot exhaustion (`flags = 2`), and RAII drops for
//! ownership-bearing rows (`type_needs_drop`).

use super::super::*;

mod retain_prefix;
mod retain_compact;

pub(crate) fn arm64_table_optimizations(options: &CodegenOptions) -> bool {
    is_aarch64_native(options) && matches!(options.opt_level, OptLevel::O2 | OptLevel::O3)
}

/// The caller proves a full 64-row chunk of non-dropping struct elements,
/// with one column per field. %sparse_base is a zero-extended row index.
pub(crate) fn column_predicate(
    cb: &Function,
    col_meta: &[(String, Type, u64)],
    extra_params: &[(String, String)],
    tbaa: &crate::tbaa::Tbaa,
    pending: &mut Vec<String>,
) -> Option<String> {
    let row = cb.param_locals().first()?;
    if !matches!(&row.ty, Type::Ref { mutable: true, inner } if matches!(inner.as_ref(), Type::Struct(_)))
        || !callback_is_table_pure(cb)
    {
        return None;
    }
    let mut predicate = retain_prefix::Predicate::project(
        cb,
        col_meta.iter().map(|(ty, _, _)| ty.as_str()),
        extra_params.iter().map(|(_, arg)| arg.as_str()),
    )?;
    let mut out = String::new();
    predicate.specialize_column_order(&mut out, pending);
    let mut next = 0;
    for group in 0..4 {
        let index = if group == 0 {
            "i64 %sparse_base".to_owned()
        } else {
            let _ = writeln!(out, "  %sparse_pred_idx{group} = add i64 %sparse_base, {}", group * 16);
            format!("i64 %sparse_pred_idx{group}")
        };
        let result = predicate.vector::<16>(
            &index,
            |i| (format!("%c{i}"), tbaa.col_suffix(i, &col_meta[i].1)),
            |rhs| {
                let name = format!("%sparse_pred{next}");
                next += 1;
                let _ = writeln!(out, "  {name} = {rhs}");
                name
            },
        );
        let _ = writeln!(out, "  %sparse_raw{group} = sext <16 x i1> {result} to <16 x i8>");
    }
    Some(out)
}

struct RowLayout<'a> {
    col_ptrs: &'a [String],
    col_tys: &'a [String],
    col_sizes: &'a [u64],
    col_tbaa: &'a [String],
    is_struct: bool,
    row_lty: &'a str,
    row_buf: &'a str,
    dirty: &'a [bool],
}

struct AllDeadEntry {
    lbl: String,
    r_after: String,
    tail: String,
    flen: String,
    d2s: String,
    slots: String,
    fl: String,
    scap: String,
}

struct LoadedTableMeta {
    d2s: String,
    slots: String,
    fl: String,
    scap: String,
    tail_p: String,
    tail0: String,
    flen_p: String,
    flen0: String,
}

struct TableMeta<'a> {
    d2s: &'a str,
    slots: &'a str,
    fl: &'a str,
    scap: &'a str,
    hdr_tbaa: &'a str,
}

pub(crate) fn emit_table_retain_mut(
    em: &mut FnEmitter<'_>,
    table: &Place,
    callback: &slime_mir::FuncId,
    extra_args: &[Operand],
) -> Result<(), CodegenError> {
    let (tptr, Type::Table(etid)) = em.emit_place_ptr(table)? else {
        return Err(CodegenError::new("TableRetainMut expects Table"));
    };
    let tt = &em.m.table_types[etid.index()];
    if tt.buffer.is_some() {
        return emit_buffer_retain_mut(em, &tptr, etid.0, &tt.elem_ty.clone(), callback, extra_args);
    }
    let elem_ty = tt.elem_ty.clone();
    let row_lty = llvm_type(em.m, &elem_ty);
    let is_struct = matches!(elem_ty, Type::Struct(_));
    let needs_drop = em.m.type_needs_drop(&elem_ty);
    let col_specs = em.m.soa_columns_for(&elem_ty);
    let col_tys: Vec<String> = col_specs
        .iter()
        .enumerate()
        .map(|(i, (_, ty))| {
            let shape = match elem_ty {
                Type::Struct(id) => field_narrow_shape(em.m, id, i, em.opts.target),
                _ => None,
            };
            shaped_storage_type(em.m, ty, shape.as_ref())
        })
        .collect();
    let col_sizes: Vec<u64> = col_specs.iter().enumerate().map(|(i, (_, ty))| {
        let shape = match elem_ty { Type::Struct(id) => field_narrow_shape(em.m, id, i, em.opts.target), _ => None };
        shaped_storage_layout(em.m, ty, em.opts.target, shape.as_ref()).0 as u64
    }).collect();
    let has_nonzero_col = col_sizes.iter().any(|&sz| sz > 0);
    let col_tbaa: Vec<String> = col_specs.iter().enumerate().map(|(i, (_, ty))| em.tbaa.col_suffix(i, ty)).collect();
    let hdr_tbaa = em.tbaa.hdr_suffix();
    let cols_tbaa = em.tbaa.cols_suffix();
    let cb = &em.m.functions[callback.index()];
    let dirty = if needs_drop {
        vec![true; col_tys.len()]
    } else {
        dirty_columns(em.m, cb, &elem_ty, col_tys.len())
    };
    let all_dead_pure = !needs_drop && callback_is_table_pure(cb);
    let cb_name = cb.name.clone();

    let mut extra_vals = Vec::with_capacity(extra_args.len());
    for ea in extra_args {
        let (v, t) = em.eval_operand(ea)?;
        extra_vals.push(format!("{} {}", llvm_type(em.m, &t), v));
    }

    let row_buf = em.next_tmp();
    let _ = writeln!(em.scratch, "  {row_buf} = alloca {row_lty}");

    let len_p = em.next_tmp();
    let orig_len = em.next_tmp();
    let non_empty = em.next_tmp();
    let _ = writeln!(em.out, "  {len_p} = getelementptr inbounds %slime.Table, ptr {tptr}, i32 0, i32 1");
    let _ = writeln!(em.out, "  {orig_len} = load i32, ptr {len_p}{hdr_tbaa}");
    let _ = writeln!(em.out, "  {non_empty} = icmp ne i32 {orig_len}, 0");

    let l_setup = em.next_lbl("ret_setup");
    let l_pre_hdr = em.next_lbl("ret_pre_hdr");
    let l_pre_keep = em.next_lbl("ret_pre_keep");
    let l_pre_latch = em.next_lbl("ret_pre_latch");
    let l_fd_check = em.next_lbl("ret_fd_chk");
    let l_fd = em.next_lbl("ret_first_dead");
    let l_fd_done = em.next_lbl("ret_fd_done");
    let l_cmp_hdr = em.next_lbl("ret_cmp_hdr");
    let l_cmp_latch = em.next_lbl("ret_cmp_latch");
    let l_commit = em.next_lbl("ret_commit");
    let l_done = em.next_lbl("ret_done");

    let _ = writeln!(em.out, "  br i1 {non_empty}, label %{l_setup}, label %{l_done}");

    // Hoist column pointers once for both loops (skip null ZST buffers).
    let _ = writeln!(em.out, "{l_setup}:");
    let mut col_ptrs = Vec::with_capacity(col_tys.len());
    if has_nonzero_col {
        let cols_p = em.next_tmp();
        let cols = em.next_tmp();
        let _ = writeln!(em.out, "  {cols_p} = getelementptr inbounds %slime.Table, ptr {tptr}, i32 0, i32 0");
        let _ = writeln!(em.out, "  {cols} = load ptr, ptr {cols_p}{hdr_tbaa}");
        for (ci, &sz) in col_sizes.iter().enumerate() {
            if sz == 0 { col_ptrs.push("null".to_owned()); continue; }
            let cp = em.next_tmp();
            let c = em.next_tmp();
            let _ = writeln!(em.out, "  {cp} = getelementptr inbounds ptr, ptr {cols}, i32 {ci}");
            let _ = writeln!(em.out, "  {c} = load ptr, ptr {cp}{cols_tbaa}");
            col_ptrs.push(c);
        }
    } else {
        col_ptrs.resize(col_tys.len(), "null".to_owned());
    }
    let _ = writeln!(em.out, "  br label %{l_pre_hdr}");
    let row = RowLayout { col_ptrs: &col_ptrs, col_tys: &col_tys, col_sizes: &col_sizes, col_tbaa: &col_tbaa, is_struct, row_lty: &row_lty, row_buf: &row_buf, dirty: &dirty };

    // Phase 1: fast surviving-prefix loop (write == read, zero handle traffic).
    let _ = writeln!(em.out, "{l_pre_hdr}:");
    let r_p = em.next_tmp();
    let r_next_p = em.next_tmp();
    let _ = writeln!(
        em.out,
        "  {r_p} = phi i32 [ 0, %{l_setup} ], [ {r_next_p}, %{l_pre_latch} ]"
    );
    emit_load_row_to_buf(em, &row, &r_p);
    let keep_p = emit_callback_call(em, &cb_name, &row_buf, &extra_vals);
    let _ = writeln!(
        em.out,
        "  br i1 {keep_p}, label %{l_pre_keep}, label %{}",
        if all_dead_pure { &l_fd_check } else { &l_fd }
    );

    let _ = writeln!(em.out, "{l_pre_keep}:");
    emit_store_dirty_from_buf(em, &row, &r_p);
    let _ = writeln!(em.out, "  br label %{l_pre_latch}");

    let _ = writeln!(em.out, "{l_pre_latch}:");
    let more_p = em.next_tmp();
    let _ = writeln!(em.out, "  {r_next_p} = add nuw i32 {r_p}, 1");
    let _ = writeln!(em.out, "  {more_p} = icmp ult i32 {r_next_p}, {orig_len}");
    let _ = writeln!(em.out, "  br i1 {more_p}, label %{l_pre_hdr}, label %{l_done}");

    let predicate = if all_dead_pure && row.is_struct && arm64_table_optimizations(em.opts) {
        retain_prefix::Predicate::project(
            cb,
            row.col_tys.iter().map(String::as_str),
            extra_vals.iter().map(String::as_str),
        )
    } else {
        None
    };
    let mut ad_entry: Option<AllDeadEntry> = None;
    if all_dead_pure {
        let l_ad_start = em.next_lbl("ret_ad_start");
        let l_ad_hdr = em.next_lbl("ret_ad_hdr");
        let l_ad_next = em.next_lbl("ret_ad_next");
        let l_ad_found = em.next_lbl("ret_ad_found");
        let l_ad_retire_hdr = em.next_lbl("ret_ad_ret_hdr");
        let l_ad_retire_join = em.next_lbl("ret_ad_ret_join");
        let l_ad_retire_done = em.next_lbl("ret_ad_ret_done");
        let l_all_dead = em.next_lbl("ret_all_dead");
        let l_ad_bulk_hdr = em.next_lbl("ret_ad_bulk_hdr");
        let l_ad_bulk_done = em.next_lbl("ret_ad_bulk_done");
        let l_ad_exh_fix = em.next_lbl("ret_ad_exh_fix");
        let l_ad_exh_hdr = em.next_lbl("ret_ad_exh_hdr");
        let l_ad_exh_push = em.next_lbl("ret_ad_exh_push");
        let l_ad_exh_latch = em.next_lbl("ret_ad_exh_latch");
        let l_ad_exh_done = em.next_lbl("ret_ad_exh_done");
        let l_ad_fb_hdr = em.next_lbl("ret_ad_fb_hdr");
        let l_ad_fb_join = em.next_lbl("ret_ad_fb_join");
        let l_ad_fb_done = em.next_lbl("ret_ad_fb_done");

        let _ = writeln!(em.out, "{l_fd_check}:");
        let is_row0 = em.next_tmp();
        let _ = writeln!(em.out, "  {is_row0} = icmp eq i32 {r_p}, 0");
        let _ = writeln!(em.out, "  br i1 {is_row0}, label %{l_ad_start}, label %{l_fd}");

        // Phase 1b: pure all-dead prefix scan (zero dirty writes, zero handle traffic).
        let _ = writeln!(em.out, "{l_ad_start}:");
        let (first, incoming) = predicate.as_ref()
            .map(|p| retain_prefix::scan(em, &row, p, &orig_len, &l_ad_start))
            .unwrap_or_else(|| ("1".to_owned(), l_ad_start.clone()));
        let has_more_ad = em.next_tmp();
        let _ = writeln!(em.out, "  {has_more_ad} = icmp ugt i32 {orig_len}, 1");
        let _ = writeln!(em.out, "  br i1 {has_more_ad}, label %{l_ad_hdr}, label %{l_all_dead}");

        let _ = writeln!(em.out, "{l_ad_hdr}:");
        let r_a = em.next_tmp();
        let r_a_next = em.next_tmp();
        let _ = writeln!(
            em.out,
            "  {r_a} = phi i32 [ {first}, %{incoming} ], [ {r_a_next}, %{l_ad_next} ]"
        );
        let ad_loaded = emit_load_row_to_buf(em, &row, &r_a);
        let keep_a = emit_callback_call(em, &cb_name, &row_buf, &extra_vals);
        let _ = writeln!(em.out, "  br i1 {keep_a}, label %{l_ad_found}, label %{l_ad_next}");

        let _ = writeln!(em.out, "{l_ad_next}:");
        let more_a = em.next_tmp();
        let _ = writeln!(em.out, "  {r_a_next} = add nuw i32 {r_a}, 1");
        let _ = writeln!(em.out, "  {more_a} = icmp ult i32 {r_a_next}, {orig_len}");
        let _ = writeln!(em.out, "  br i1 {more_a}, label %{l_ad_hdr}, label %{l_all_dead}");

        // First survivor after dead prefix [0..r_a): bulk-retire [0..r_a), place r_a at 0.
        let _ = writeln!(em.out, "{l_ad_found}:");
        let fm = emit_load_table_meta(em, &tptr, &hdr_tbaa);
        let f_meta = TableMeta {
            d2s: &fm.d2s,
            slots: &fm.slots,
            fl: &fm.fl,
            scap: &fm.scap,
            hdr_tbaa: &hdr_tbaa,
        };
        let _ = writeln!(em.out, "  br label %{l_ad_retire_hdr}");

        let _ = writeln!(em.out, "{l_ad_retire_hdr}:");
        let rk = em.next_tmp();
        let tk = em.next_tmp();
        let fk = em.next_tmp();
        let rk_next = em.next_tmp();
        let _ = writeln!(em.out, "  {rk} = phi i32 [ 0, %{l_ad_found} ], [ {rk_next}, %{l_ad_retire_join} ]");
        let _ = writeln!(em.out, "  {tk} = phi i32 [ {}, %{l_ad_found} ], [ %_ret_t_{}, %{l_ad_retire_join} ]", fm.tail0, em.lbl);
        let _ = writeln!(em.out, "  {fk} = phi i32 [ {}, %{l_ad_found} ], [ %_ret_f_{}, %{l_ad_retire_join} ]", fm.flen0, em.lbl);
        let cur_lbl = em.lbl;
        let (tk_out, fk_out) = emit_inline_retire_named(
            em,
            &f_meta,
            &rk,
            &tk,
            &fk,
            &l_ad_retire_join,
            &format!("%_ret_t_{cur_lbl}"),
            &format!("%_ret_f_{cur_lbl}"),
            TailUpdate::Ring,
        );
        let more_rk = em.next_tmp();
        let _ = writeln!(em.out, "  {rk_next} = add nuw i32 {rk}, 1");
        let _ = writeln!(em.out, "  {more_rk} = icmp ult i32 {rk_next}, {r_a}");
        let _ = writeln!(em.out, "  br i1 {more_rk}, label %{l_ad_retire_hdr}, label %{l_ad_retire_done}");

        let _ = writeln!(em.out, "{l_ad_retire_done}:");
        emit_store_compacted_row(em, &row, "0", &ad_loaded);
        let ars_p = em.next_tmp();
        let aslot = em.next_tmp();
        let asep = em.next_tmp();
        let asd_p = em.next_tmp();
        let r_a_after = em.next_tmp();
        let more_a_after = em.next_tmp();
        let _ = writeln!(em.out, "  {ars_p} = getelementptr inbounds i32, ptr {}, i32 {r_a}", fm.d2s);
        let _ = writeln!(em.out, "  {aslot} = load i32, ptr {ars_p}");
        let _ = writeln!(em.out, "  store i32 {aslot}, ptr {}", fm.d2s);
        let _ = writeln!(em.out, "  {asep} = getelementptr inbounds %slime.Slot, ptr {}, i32 {aslot}", fm.slots);
        let _ = writeln!(em.out, "  {asd_p} = getelementptr inbounds %slime.Slot, ptr {asep}, i32 0, i32 1");
        let _ = writeln!(em.out, "  store i32 0, ptr {asd_p}");
        let _ = writeln!(em.out, "  {r_a_after} = add nuw i32 {r_a}, 1");
        let _ = writeln!(em.out, "  {more_a_after} = icmp ult i32 {r_a_after}, {orig_len}");
        let _ = writeln!(em.out, "  br i1 {more_a_after}, label %{l_cmp_hdr}, label %{l_commit}");
        ad_entry = Some(AllDeadEntry {
            lbl: l_ad_retire_done,
            r_after: r_a_after,
            tail: tk_out,
            flen: fk_out,
            d2s: fm.d2s,
            slots: fm.slots,
            fl: fm.fl,
            scap: fm.scap,
        });

        // All-dead (`live_count == 0`): fast sequential slot reset when `flen == 0 && slen == orig_len`.
        let _ = writeln!(em.out, "{l_all_dead}:");
        let zm = emit_load_table_meta(em, &tptr, &hdr_tbaa);
        let z_slen_p = em.next_tmp();
        let z_slen = em.next_tmp();
        let z_head_p = em.next_tmp();
        let z_no_free = em.next_tmp();
        let z_full_slots = em.next_tmp();
        let z_fast = em.next_tmp();
        let cap_ptr = em.next_tmp();
        let capacity = em.next_tmp();
        let matching_caps = em.next_tmp();
        let full = em.next_tmp();
        let _ = writeln!(em.out, "  {z_slen_p} = getelementptr inbounds %slime.Table, ptr {tptr}, i32 0, i32 4");
        let _ = writeln!(em.out, "  {z_slen} = load i32, ptr {z_slen_p}{hdr_tbaa}");
        let _ = writeln!(em.out, "  {z_head_p} = getelementptr inbounds %slime.Table, ptr {tptr}, i32 0, i32 9");
        let _ = writeln!(em.out, "  {z_no_free} = icmp eq i32 {}, 0", zm.flen0);
        let _ = writeln!(em.out, "  {z_full_slots} = icmp eq i32 {z_slen}, {orig_len}");
        // When the buffers are interchangeable the old dense map is already
        // the exact FIFO of retired slots. Physical slot order is wrong after
        // an earlier removal and reinsertion, even when every slot is live.
        let _ = writeln!(em.out, "  {cap_ptr} = getelementptr inbounds %slime.Table, ptr {tptr}, i32 0, i32 2");
        let _ = writeln!(em.out, "  {capacity} = load i32, ptr {cap_ptr}{hdr_tbaa}");
        let _ = writeln!(em.out, "  {matching_caps} = icmp eq i32 {capacity}, {}", zm.scap);
        let _ = writeln!(em.out, "  {full} = and i1 {z_no_free}, {z_full_slots}");
        let _ = writeln!(em.out, "  {z_fast} = and i1 {full}, {matching_caps}");
        // This path has at least one dead row. Leave 1..=4 slots for the
        // shared scalar loop so it also finishes the exhaustion reduction.
        let (incoming, slots, count, exhausted) = if arm64_table_optimizations(em.opts) {
            let batches = em.next_lbl("retire_batches");
            let last = em.next_tmp();
            let end = em.next_tmp();
            let tail = em.next_tmp();
            let remainder = em.next_tmp();
            let count = em.next_tmp();
            let hit = em.next_tmp();
            let _ = writeln!(em.out, "  br i1 {z_fast}, label %{batches}, label %{l_ad_fb_hdr}");
            let _ = writeln!(em.out, "{batches}:");
            let _ = writeln!(em.out, "  {last} = sub i32 {z_slen}, 1");
            let _ = writeln!(em.out, "  {end} = and i32 {last}, -4");
            let index = row_index(em, &end);
            let _ = writeln!(em.out, "  {tail} = getelementptr inbounds %slime.Slot, ptr {}, {index}", zm.slots);
            let _ = writeln!(em.out, "  {remainder} = and i32 {last}, 3");
            let _ = writeln!(em.out, "  {count} = add i32 {remainder}, 1");
            let _ = writeln!(em.out, "  {hit} = call i1 @__slime_retire_slots4(ptr {}, i32 {end})", zm.slots);
            let _ = writeln!(em.out, "  br label %{l_ad_bulk_hdr}");
            (batches, tail, count, hit)
        } else {
            let _ = writeln!(em.out, "  br i1 {z_fast}, label %{l_ad_bulk_hdr}, label %{l_ad_fb_hdr}");
            (l_all_dead.clone(), zm.slots.clone(), z_slen.clone(), "false".into())
        };

        let _ = writeln!(em.out, "{l_ad_bulk_hdr}:");
        let bs = em.next_tmp();
        let b_exh = em.next_tmp();
        let b_ep = em.next_tmp();
        let b_gen_p = em.next_tmp();
        let b_flg_p = em.next_tmp();
        let b_gen = em.next_tmp();
        let b_is_max = em.next_tmp();
        let b_ngen = em.next_tmp();
        let b_gen_w = em.next_tmp();
        let b_flg_w = em.next_tmp();
        let b_exh_n = em.next_tmp();
        let bs_n = em.next_tmp();
        let b_more = em.next_tmp();
        let _ = writeln!(em.out, "  {bs} = phi i32 [ 0, %{incoming} ], [ {bs_n}, %{l_ad_bulk_hdr} ]");
        let _ = writeln!(em.out, "  {b_exh} = phi i1 [ {exhausted}, %{incoming} ], [ {b_exh_n}, %{l_ad_bulk_hdr} ]");
        let _ = writeln!(em.out, "  {b_ep} = getelementptr inbounds %slime.Slot, ptr {slots}, i32 {bs}");
        let _ = writeln!(em.out, "  {b_gen_p} = getelementptr inbounds %slime.Slot, ptr {b_ep}, i32 0, i32 0");
        let _ = writeln!(em.out, "  {b_flg_p} = getelementptr inbounds %slime.Slot, ptr {b_ep}, i32 0, i32 2");
        let _ = writeln!(em.out, "  {b_gen} = load i32, ptr {b_gen_p}");
        let _ = writeln!(em.out, "  {b_is_max} = icmp eq i32 {b_gen}, -1");
        let _ = writeln!(em.out, "  {b_ngen} = add i32 {b_gen}, 1");
        let _ = writeln!(em.out, "  {b_gen_w} = select i1 {b_is_max}, i32 {b_gen}, i32 {b_ngen}");
        let _ = writeln!(em.out, "  {b_flg_w} = select i1 {b_is_max}, i32 2, i32 0");
        let _ = writeln!(em.out, "  store i32 {b_gen_w}, ptr {b_gen_p}");
        let _ = writeln!(em.out, "  store i32 {b_flg_w}, ptr {b_flg_p}");
        let _ = writeln!(em.out, "  {b_exh_n} = or i1 {b_exh}, {b_is_max}");
        let _ = writeln!(em.out, "  {bs_n} = add nuw i32 {bs}, 1");
        let _ = writeln!(em.out, "  {b_more} = icmp ult i32 {bs_n}, {count}");
        let _ = writeln!(em.out, "  br i1 {b_more}, label %{l_ad_bulk_hdr}, label %{l_ad_bulk_done}");

        let _ = writeln!(em.out, "{l_ad_bulk_done}:");
        let _ = writeln!(
            em.out,
            "  br i1 {b_exh_n}, label %{l_ad_exh_fix}, label %{l_ad_exh_done}{}",
            em.tbaa.cold_trap_true()
        );
        let _ = writeln!(em.out, "{l_ad_exh_fix}:");
        let _ = writeln!(em.out, "  br label %{l_ad_exh_hdr}");
        let _ = writeln!(em.out, "{l_ad_exh_hdr}:");
        let es = em.next_tmp();
        let et = em.next_tmp();
        let e_ep = em.next_tmp();
        let e_flg_p = em.next_tmp();
        let e_flg = em.next_tmp();
        let e_free = em.next_tmp();
        let _ = writeln!(em.out, "  {es} = phi i32 [ 0, %{l_ad_exh_fix} ], [ %_es_n_{cur_lbl}, %{l_ad_exh_latch} ]");
        let _ = writeln!(em.out, "  {et} = phi i32 [ 0, %{l_ad_exh_fix} ], [ %_et_n_{cur_lbl}, %{l_ad_exh_latch} ]");
        let slot_ptr = em.next_tmp();
        let slot_id = em.next_tmp();
        let _ = writeln!(em.out, "  {slot_ptr} = getelementptr inbounds i32, ptr {}, i32 {es}", zm.d2s);
        let _ = writeln!(em.out, "  {slot_id} = load i32, ptr {slot_ptr}");
        let _ = writeln!(em.out, "  {e_ep} = getelementptr inbounds %slime.Slot, ptr {}, i32 {slot_id}", zm.slots);
        let _ = writeln!(em.out, "  {e_flg_p} = getelementptr inbounds %slime.Slot, ptr {e_ep}, i32 0, i32 2");
        let _ = writeln!(em.out, "  {e_flg} = load i32, ptr {e_flg_p}");
        let _ = writeln!(em.out, "  {e_free} = icmp eq i32 {e_flg}, 0");
        let _ = writeln!(em.out, "  br i1 {e_free}, label %{l_ad_exh_push}, label %{l_ad_exh_latch}");
        let _ = writeln!(em.out, "{l_ad_exh_push}:");
        let e_fl_p = em.next_tmp();
        let et_inc = em.next_tmp();
        let _ = writeln!(em.out, "  {e_fl_p} = getelementptr inbounds i32, ptr {}, i32 {et}", zm.d2s);
        let _ = writeln!(em.out, "  store i32 {slot_id}, ptr {e_fl_p}");
        let _ = writeln!(em.out, "  {et_inc} = add nuw i32 {et}, 1");
        let _ = writeln!(em.out, "  br label %{l_ad_exh_latch}");
        let _ = writeln!(em.out, "{l_ad_exh_latch}:");
        let e_more = em.next_tmp();
        let _ = writeln!(em.out, "  %_et_n_{cur_lbl} = phi i32 [ {et_inc}, %{l_ad_exh_push} ], [ {et}, %{l_ad_exh_hdr} ]");
        let _ = writeln!(em.out, "  %_es_n_{cur_lbl} = add nuw i32 {es}, 1");
        let _ = writeln!(em.out, "  {e_more} = icmp ult i32 %_es_n_{cur_lbl}, {z_slen}");
        let _ = writeln!(em.out, "  br i1 {e_more}, label %{l_ad_exh_hdr}, label %{l_ad_exh_done}");
        let _ = writeln!(em.out, "{l_ad_exh_done}:");
        let z_cnt = em.next_tmp();
        let z_wrap = em.next_tmp();
        let z_tail_w = em.next_tmp();
        let _ = writeln!(em.out, "  {z_cnt} = phi i32 [ {z_slen}, %{l_ad_bulk_done} ], [ %_et_n_{cur_lbl}, %{l_ad_exh_latch} ]");
        let dense_addr = em.next_tmp();
        let free_addr = em.next_tmp();
        let _ = writeln!(em.out, "  {dense_addr} = getelementptr inbounds %slime.Table, ptr {tptr}, i32 0, i32 7");
        let _ = writeln!(em.out, "  {free_addr} = getelementptr inbounds %slime.Table, ptr {tptr}, i32 0, i32 8");
        let _ = writeln!(em.out, "  store ptr {}, ptr {dense_addr}{hdr_tbaa}", zm.fl);
        let _ = writeln!(em.out, "  store ptr {}, ptr {free_addr}{hdr_tbaa}", zm.d2s);
        let _ = writeln!(em.out, "  {z_wrap} = icmp eq i32 {z_cnt}, {}", zm.scap);
        let _ = writeln!(em.out, "  {z_tail_w} = select i1 {z_wrap}, i32 0, i32 {z_cnt}");
        let _ = writeln!(em.out, "  store i32 0, ptr {len_p}{hdr_tbaa}");
        let _ = writeln!(em.out, "  store i32 0, ptr {z_head_p}{hdr_tbaa}");
        let _ = writeln!(em.out, "  store i32 {z_tail_w}, ptr {}{hdr_tbaa}", zm.tail_p);
        let _ = writeln!(em.out, "  store i32 {z_cnt}, ptr {}{hdr_tbaa}", zm.flen_p);
        let _ = writeln!(em.out, "  br label %{l_done}");

        // All-dead fallback (`flen != 0 || slen != orig_len`): tight un-interleaved `d2s` retire loop.
        let z_meta = TableMeta {
            d2s: &zm.d2s,
            slots: &zm.slots,
            fl: &zm.fl,
            scap: &zm.scap,
            hdr_tbaa: &hdr_tbaa,
        };
        let _ = writeln!(em.out, "{l_ad_fb_hdr}:");
        let zr = em.next_tmp();
        let zt = em.next_tmp();
        let zf = em.next_tmp();
        let zr_n = em.next_tmp();
        let z_lbl = em.lbl;
        let _ = writeln!(em.out, "  {zr} = phi i32 [ 0, %{l_all_dead} ], [ {zr_n}, %{l_ad_fb_join} ]");
        let _ = writeln!(em.out, "  {zt} = phi i32 [ {}, %{l_all_dead} ], [ %_zret_t_{z_lbl}, %{l_ad_fb_join} ]", zm.tail0);
        let _ = writeln!(em.out, "  {zf} = phi i32 [ {}, %{l_all_dead} ], [ %_zret_f_{z_lbl}, %{l_ad_fb_join} ]", zm.flen0);
        let (zt_out, zf_out) = emit_inline_retire_named(
            em,
            &z_meta,
            &zr,
            &zt,
            &zf,
            &l_ad_fb_join,
            &format!("%_zret_t_{z_lbl}"),
            &format!("%_zret_f_{z_lbl}"),
            TailUpdate::Ring,
        );
        let z_more = em.next_tmp();
        let _ = writeln!(em.out, "  {zr_n} = add nuw i32 {zr}, 1");
        let _ = writeln!(em.out, "  {z_more} = icmp ult i32 {zr_n}, {orig_len}");
        let _ = writeln!(em.out, "  br i1 {z_more}, label %{l_ad_fb_hdr}, label %{l_ad_fb_done}");
        let _ = writeln!(em.out, "{l_ad_fb_done}:");
        let _ = writeln!(em.out, "  store i32 0, ptr {len_p}{hdr_tbaa}");
        let _ = writeln!(em.out, "  store i32 {zt_out}, ptr {}{hdr_tbaa}", zm.tail_p);
        let _ = writeln!(em.out, "  store i32 {zf_out}, ptr {}{hdr_tbaa}", zm.flen_p);
        let _ = writeln!(em.out, "  br label %{l_done}");
    }

    // Lazy metadata load on the first dropped row; 100% survival skips this entirely.
    let _ = writeln!(em.out, "{l_fd}:");
    let m = emit_load_table_meta(em, &tptr, &hdr_tbaa);
    let meta = TableMeta { d2s: &m.d2s, slots: &m.slots, fl: &m.fl, scap: &m.scap, hdr_tbaa: &hdr_tbaa };
    if needs_drop {
        em.emit_table_drops(&row_buf, &elem_ty);
    }
    let (tail_fd, flen_fd) = emit_inline_retire(em, &meta, &r_p, &m.tail0, &m.flen0, &l_fd_done);
    let r_c0 = em.next_tmp();
    let more_c0 = em.next_tmp();
    let _ = writeln!(em.out, "  {r_c0} = add nuw i32 {r_p}, 1");
    let _ = writeln!(em.out, "  {more_c0} = icmp ult i32 {r_c0}, {orig_len}");
    let _ = writeln!(em.out, "  br i1 {more_c0}, label %{l_cmp_hdr}, label %{l_commit}");

    // Phase 2: compaction loop (write < read strictly; register tail/flen).
    let _ = writeln!(em.out, "{l_cmp_hdr}:");
    let initial = [&r_c0, &r_p, &tail_fd, &flen_fd];
    let current: [String; 4] = std::array::from_fn(|_| em.next_tmp());
    let next: [String; 4] = std::array::from_fn(|_| em.next_tmp());
    let alternate = ad_entry.as_ref().map(|ad| [
        ad.r_after.as_str(), "1", ad.tail.as_str(), ad.flen.as_str(),
    ]);
    let incoming = |i: usize| match (&ad_entry, alternate) {
        (Some(ad), Some(values)) => format!("[ {}, %{} ], ", values[i], ad.lbl),
        _ => String::new(),
    };
    for i in 0..4 {
        let _ = writeln!(em.out, "  {} = phi i32 [ {}, %{l_fd_done} ], {}[ {}, %{l_cmp_latch} ]",
            current[i], initial[i], incoming(i), next[i]);
    }
    let merged;
    let c_meta = if let Some(ad) = &ad_entry {
        let mut phi = |ty: &str, first: &str, other: &str| {
            let value = em.next_tmp();
            let _ = writeln!(em.out, "  {value} = phi {ty} [ {first}, %{l_fd_done} ], [ {other}, %{} ], [ {value}, %{l_cmp_latch} ]", ad.lbl);
            value
        };
        merged = [
            phi("ptr", &m.d2s, &ad.d2s), phi("ptr", &m.slots, &ad.slots),
            phi("ptr", &m.fl, &ad.fl), phi("i32", &m.scap, &ad.scap),
        ];
        TableMeta { d2s: &merged[0], slots: &merged[1], fl: &merged[2], scap: &merged[3], hdr_tbaa: &hdr_tbaa }
    } else {
        meta
    };
    let compact = retain_compact::Compaction {
        row: &row, meta: &c_meta, callback: &cb_name, args: &extra_vals,
        drop_ty: needs_drop.then_some(&elem_ty),
    };
    // Bound speculative store traffic. Wide rows keep the scalar compactor.
    if let Some(predicate) = predicate.as_ref().filter(|_| {
        llvm_type_size_align(em.m, &elem_ty, em.opts.target).0 <= 32
    }) {
        compact.adaptive(em, &current, &next, &l_cmp_latch, &orig_len, predicate);
    } else {
        compact.scalar(em, &current, &next, &l_cmp_latch, TailUpdate::Ring);
    }
    let more = em.next_tmp();
    let _ = writeln!(em.out, "  {more} = icmp ult i32 {}, {orig_len}", next[0]);
    let _ = writeln!(em.out, "  br i1 {more}, label %{l_cmp_hdr}, label %{l_commit}");

    let _ = writeln!(em.out, "{l_commit}:");
    let mut finish = |i: usize| {
        let value = em.next_tmp();
        let _ = writeln!(em.out, "  {value} = phi i32 [ {}, %{l_fd_done} ], {}[ {}, %{l_cmp_latch} ]",
            initial[i], incoming(i), next[i]);
        value
    };
    let final_w = finish(1);
    let final_tail = finish(2);
    let final_flen = finish(3);
    let tail_ptr = em.next_tmp();
    let flen_ptr = em.next_tmp();
    let _ = writeln!(em.out, "  {tail_ptr} = getelementptr inbounds %slime.Table, ptr {tptr}, i32 0, i32 10");
    let _ = writeln!(em.out, "  {flen_ptr} = getelementptr inbounds %slime.Table, ptr {tptr}, i32 0, i32 11");
    let _ = writeln!(em.out, "  store i32 {final_w}, ptr {len_p}{hdr_tbaa}");
    let _ = writeln!(em.out, "  store i32 {final_tail}, ptr {tail_ptr}{hdr_tbaa}");
    let _ = writeln!(em.out, "  store i32 {final_flen}, ptr {flen_ptr}{hdr_tbaa}");
    let _ = writeln!(em.out, "  br label %{l_done}");

    let _ = writeln!(em.out, "{l_done}:");
    Ok(())
}

fn emit_load_table_meta(
    em: &mut FnEmitter<'_>,
    tptr: &str,
    hdr_tbaa: &str,
) -> LoadedTableMeta {
    let d2s_p = em.next_tmp();
    let d2s = em.next_tmp();
    let slots_p = em.next_tmp();
    let slots = em.next_tmp();
    let fl_p = em.next_tmp();
    let fl = em.next_tmp();
    let scap_p = em.next_tmp();
    let scap = em.next_tmp();
    let tail_p = em.next_tmp();
    let tail0 = em.next_tmp();
    let flen_p = em.next_tmp();
    let flen0 = em.next_tmp();
    let _ = writeln!(em.out, "  {d2s_p} = getelementptr inbounds %slime.Table, ptr {tptr}, i32 0, i32 7");
    let _ = writeln!(em.out, "  {d2s} = load ptr, ptr {d2s_p}{hdr_tbaa}");
    let _ = writeln!(em.out, "  {slots_p} = getelementptr inbounds %slime.Table, ptr {tptr}, i32 0, i32 6");
    let _ = writeln!(em.out, "  {slots} = load ptr, ptr {slots_p}{hdr_tbaa}");
    let _ = writeln!(em.out, "  {fl_p} = getelementptr inbounds %slime.Table, ptr {tptr}, i32 0, i32 8");
    let _ = writeln!(em.out, "  {fl} = load ptr, ptr {fl_p}{hdr_tbaa}");
    let _ = writeln!(em.out, "  {scap_p} = getelementptr inbounds %slime.Table, ptr {tptr}, i32 0, i32 5");
    let _ = writeln!(em.out, "  {scap} = load i32, ptr {scap_p}{hdr_tbaa}");
    let _ = writeln!(em.out, "  {tail_p} = getelementptr inbounds %slime.Table, ptr {tptr}, i32 0, i32 10");
    let _ = writeln!(em.out, "  {tail0} = load i32, ptr {tail_p}{hdr_tbaa}");
    let _ = writeln!(em.out, "  {flen_p} = getelementptr inbounds %slime.Table, ptr {tptr}, i32 0, i32 11");
    let _ = writeln!(em.out, "  {flen0} = load i32, ptr {flen_p}{hdr_tbaa}");
    LoadedTableMeta { d2s, slots, fl, scap, tail_p, tail0, flen_p, flen0 }
}

// GEP sign-extends narrow operands. Row positions are unsigned, and
// AArch64 can use a zero-extended register directly in an address.
fn row_index(em: &mut FnEmitter<'_>, idx: &str) -> String {
    if !arm64_table_optimizations(em.opts) {
        return format!("i32 {idx}");
    }
    let wide = em.next_tmp();
    let _ = writeln!(em.out, "  {wide} = zext i32 {idx} to i64");
    format!("i64 {wide}")
}

fn emit_load_row_to_buf(em: &mut FnEmitter<'_>, row: &RowLayout<'_>, idx: &str) -> Vec<String> {
    let mut loaded = Vec::with_capacity(row.col_ptrs.len());
    let index = row_index(em, idx);
    for (ci, ((cptr, cty), tbaa)) in row
        .col_ptrs
        .iter()
        .zip(row.col_tys.iter())
        .zip(row.col_tbaa.iter())
        .enumerate()
    {
        if row.col_sizes[ci] == 0 {
            loaded.push("zeroinitializer".to_owned());
            continue;
        }
        let ep = em.next_tmp();
        let val = em.next_tmp();
        let _ = writeln!(em.out, "  {ep} = getelementptr inbounds {cty}, ptr {cptr}, {index}");
        let _ = writeln!(em.out, "  {val} = load {cty}, ptr {ep}{tbaa}");
        if row.is_struct {
            let fp = em.next_tmp();
            let _ = writeln!(
                em.out,
                "  {fp} = getelementptr inbounds {}, ptr {}, i32 0, i32 {ci}",
                row.row_lty, row.row_buf
            );
            let _ = writeln!(em.out, "  store {cty} {val}, ptr {fp}");
        } else {
            let _ = writeln!(em.out, "  store {cty} {val}, ptr {}", row.row_buf);
        }
        loaded.push(val);
    }
    loaded
}

fn emit_store_dirty_from_buf(em: &mut FnEmitter<'_>, row: &RowLayout<'_>, idx: &str) {
    let index = row_index(em, idx);
    for (ci, (((cptr, cty), tbaa), &is_dirty)) in row
        .col_ptrs
        .iter()
        .zip(row.col_tys.iter())
        .zip(row.col_tbaa.iter())
        .zip(row.dirty.iter())
        .enumerate()
    {
        if !is_dirty || row.col_sizes[ci] == 0 {
            continue;
        }
        let val = em.next_tmp();
        if row.is_struct {
            let fp = em.next_tmp();
            let _ = writeln!(
                em.out,
                "  {fp} = getelementptr inbounds {}, ptr {}, i32 0, i32 {ci}",
                row.row_lty, row.row_buf
            );
            let _ = writeln!(em.out, "  {val} = load {cty}, ptr {fp}");
        } else {
            let _ = writeln!(em.out, "  {val} = load {cty}, ptr {}", row.row_buf);
        }
        let ep = em.next_tmp();
        let _ = writeln!(em.out, "  {ep} = getelementptr inbounds {cty}, ptr {cptr}, {index}");
        let _ = writeln!(em.out, "  store {cty} {val}, ptr {ep}{tbaa}");
    }
}

fn emit_store_compacted_row(
    em: &mut FnEmitter<'_>,
    row: &RowLayout<'_>,
    w_idx: &str,
    loaded: &[String],
) {
    let index = row_index(em, w_idx);
    for (ci, (((cptr, cty), tbaa), (&is_dirty, old_val))) in row
        .col_ptrs
        .iter()
        .zip(row.col_tys.iter())
        .zip(row.col_tbaa.iter())
        .zip(row.dirty.iter().zip(loaded.iter()))
        .enumerate()
    {
        if row.col_sizes[ci] == 0 {
            continue;
        }
        let val = if is_dirty {
            let v = em.next_tmp();
            if row.is_struct {
                let fp = em.next_tmp();
                let _ = writeln!(
                    em.out,
                    "  {fp} = getelementptr inbounds {}, ptr {}, i32 0, i32 {ci}",
                    row.row_lty, row.row_buf
                );
                let _ = writeln!(em.out, "  {v} = load {cty}, ptr {fp}");
            } else {
                let _ = writeln!(em.out, "  {v} = load {cty}, ptr {}", row.row_buf);
            }
            v
        } else {
            old_val.clone()
        };
        let ep = em.next_tmp();
        let _ = writeln!(em.out, "  {ep} = getelementptr inbounds {cty}, ptr {cptr}, {index}");
        let _ = writeln!(em.out, "  store {cty} {val}, ptr {ep}{tbaa}");
    }
}

fn emit_callback_call(
    em: &mut FnEmitter<'_>,
    cb_name: &str,
    row_buf: &str,
    extra_vals: &[String],
) -> String {
    let keep = em.next_tmp();
    let mut call_args = Vec::with_capacity(1 + extra_vals.len());
    call_args.push(format!("ptr {row_buf}"));
    call_args.extend(extra_vals.iter().cloned());
    let _ = writeln!(em.out, "  {keep} = call i1 @{cb_name}({})", call_args.join(", "));
    keep
}

enum TailUpdate {
    Ring,
    // The caller bounds the iteration count by capacity minus tail and
    // normalizes the one-past-end cursor before re-entry or publication.
    Contiguous,
}

/// Inline slot retirement keeping `fl_tail` and `fl_len` in SSA registers.
/// Emits `{join_lbl}:` and returns `(tail_after, flen_after)` defined via phi.
fn emit_inline_retire(
    em: &mut FnEmitter<'_>,
    meta: &TableMeta<'_>,
    r_idx: &str,
    tail: &str,
    flen: &str,
    join_lbl: &str,
) -> (String, String) {
    let tail_out = em.next_tmp();
    let flen_out = em.next_tmp();
    emit_inline_retire_named(em, meta, r_idx, tail, flen, join_lbl, &tail_out, &flen_out, TailUpdate::Ring)
}

#[allow(clippy::too_many_arguments)]
fn emit_inline_retire_named(
    em: &mut FnEmitter<'_>,
    meta: &TableMeta<'_>,
    r_idx: &str,
    tail: &str,
    flen: &str,
    join_lbl: &str,
    tail_out: &str,
    flen_out: &str,
    tail_update: TailUpdate,
) -> (String, String) {
    let _ = meta.hdr_tbaa;
    let rs_p = em.next_tmp();
    let slot = em.next_tmp();
    let ep = em.next_tmp();
    let gen_p = em.next_tmp();
    let flg_p = em.next_tmp();
    let gen = em.next_tmp();
    let is_max = em.next_tmp();
    let l_exhaust = em.next_lbl("ret_exhaust");
    let l_push = em.next_lbl("ret_push");
    let index = row_index(em, r_idx);
    let _ = writeln!(em.out, "  {rs_p} = getelementptr inbounds i32, ptr {}, {index}", meta.d2s);
    let _ = writeln!(em.out, "  {slot} = load i32, ptr {rs_p}");
    let _ = writeln!(em.out, "  {ep} = getelementptr inbounds %slime.Slot, ptr {}, i32 {slot}", meta.slots);
    let _ = writeln!(em.out, "  {gen_p} = getelementptr inbounds %slime.Slot, ptr {ep}, i32 0, i32 0");
    let _ = writeln!(em.out, "  {flg_p} = getelementptr inbounds %slime.Slot, ptr {ep}, i32 0, i32 2");
    let _ = writeln!(em.out, "  {gen} = load i32, ptr {gen_p}");
    let _ = writeln!(em.out, "  {is_max} = icmp eq i32 {gen}, -1");
    let _ = writeln!(
        em.out,
        "  br i1 {is_max}, label %{l_exhaust}, label %{l_push}{}",
        em.tbaa.cold_trap_true()
    );

    let _ = writeln!(em.out, "{l_exhaust}:");
    let _ = writeln!(em.out, "  store i32 2, ptr {flg_p}");
    let _ = writeln!(em.out, "  br label %{join_lbl}");

    let _ = writeln!(em.out, "{l_push}:");
    let ngen = em.next_tmp();
    let dst = em.next_tmp();
    let t1 = em.next_tmp();
    let nflen = em.next_tmp();
    let _ = writeln!(em.out, "  {ngen} = add i32 {gen}, 1");
    let _ = writeln!(em.out, "  store i32 {ngen}, ptr {gen_p}");
    let _ = writeln!(em.out, "  store i32 0, ptr {flg_p}");
    let _ = writeln!(em.out, "  {dst} = getelementptr inbounds i32, ptr {}, i32 {tail}", meta.fl);
    let _ = writeln!(em.out, "  store i32 {slot}, ptr {dst}");
    let _ = writeln!(em.out, "  {t1} = add i32 {tail}, 1");
    let ntail = match tail_update {
        TailUpdate::Contiguous => t1,
        TailUpdate::Ring => {
            let wrap = em.next_tmp();
            let ntail = em.next_tmp();
            let _ = writeln!(em.out, "  {wrap} = icmp eq i32 {t1}, {}", meta.scap);
            let _ = writeln!(em.out, "  {ntail} = select i1 {wrap}, i32 0, i32 {t1}");
            ntail
        }
    };
    let _ = writeln!(em.out, "  {nflen} = add i32 {flen}, 1");
    let _ = writeln!(em.out, "  br label %{join_lbl}");

    let _ = writeln!(em.out, "{join_lbl}:");
    let _ = writeln!(em.out, "  {tail_out} = phi i32 [ {tail}, %{l_exhaust} ], [ {ntail}, %{l_push} ]");
    let _ = writeln!(em.out, "  {flen_out} = phi i32 [ {flen}, %{l_exhaust} ], [ {nflen}, %{l_push} ]");
    (tail_out.to_owned(), flen_out.to_owned())
}

/// Returns `true` when `cb` cannot observe or mutate any table, columns,
/// global, allocation, or external call state (only reading/writing its
/// `&mut row` parameter and local/scalar state).
fn callback_is_table_pure(cb: &Function) -> bool {
    for bb in &cb.blocks {
        if matches!(&bb.terminator, Terminator::Call { .. }) {
            return false;
        }
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assign {
                    rvalue:
                        Rvalue::Use(_)
                        | Rvalue::UnaryOp { .. }
                        | Rvalue::BinaryOp { .. }
                        | Rvalue::Cast { .. }
                        | Rvalue::Aggregate { .. }
                        | Rvalue::EnumTag(_)
                        | Rvalue::HandleParts(_)
                        | Rvalue::Len(_)
                        | Rvalue::Borrow { .. }
                        | Rvalue::Subslice { .. }
                        | Rvalue::StaticBytes(_),
                    ..
                }
                | Statement::Assert { .. }
                | Statement::StorageLive { .. }
                | Statement::StorageDead { .. }
                | Statement::Nop { .. } => {}
                _ => return false,
            }
        }
    }
    true
}

/// Conservatively determines which top-level struct columns `cb` may mutate
/// through its first `&mut row` parameter. Any escape or non-field access marks
/// every column dirty.
pub(crate) fn dirty_columns(m: &Module, cb: &Function, elem_ty: &Type, col_count: usize) -> Vec<bool> {
    let mut dirty = vec![false; col_count];
    let Type::Struct(sid) = elem_ty else {
        return vec![true; col_count];
    };
    let Some(def) = m.structs.get(sid.index()) else {
        return vec![true; col_count];
    };
    if def.fields.len() != col_count {
        return vec![true; col_count];
    }
    let Some(row_local) = cb.param_locals().first().map(|l| l.id) else {
        return vec![true; col_count];
    };
    let all_dirty = || vec![true; col_count];

    let is_pure_field_read = |p: &Place| -> bool {
        if p.local != row_local {
            return !p.projections.iter().any(|pr| matches!(pr, Projection::Index(l) if *l == row_local));
        }
        matches!(p.projections.as_slice(), [Projection::Deref, Projection::Field(fi), rest @ ..]
            if (*fi as usize) < col_count
                && !rest.iter().any(|pr| matches!(pr, Projection::Index(l) if *l == row_local)))
    };
    let op_is_safe = |op: &Operand| -> bool {
        match op {
            Operand::Copy(p) | Operand::Move(p) => is_pure_field_read(p),
            Operand::Const(_) | Operand::FuncRef(_) => true,
        }
    };

    for bb in &cb.blocks {
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assign { place, rvalue, .. } => {
                    if place.local == row_local {
                        let [Projection::Deref, Projection::Field(fi), rest @ ..] = place.projections.as_slice() else {
                            return all_dirty();
                        };
                        if (*fi as usize) >= col_count
                            || rest.iter().any(|pr| matches!(pr, Projection::Index(l) if *l == row_local))
                        {
                            return all_dirty();
                        }
                        dirty[*fi as usize] = true;
                    } else if place.projections.iter().any(|pr| matches!(pr, Projection::Index(l) if *l == row_local)) {
                        return all_dirty();
                    }
                    let rhs_ok = match rvalue {
                        Rvalue::Use(op) | Rvalue::UnaryOp { operand: op, .. } | Rvalue::Cast { operand: op, .. } => {
                            op_is_safe(op)
                        }
                        Rvalue::BinaryOp { lhs, rhs, .. } => op_is_safe(lhs) && op_is_safe(rhs),
                        Rvalue::HandleParts(op) => op_is_safe(op),
                        Rvalue::Aggregate { operands, .. } => operands.iter().all(op_is_safe),
                        Rvalue::EnumTag(p) | Rvalue::Len(p) => is_pure_field_read(p),
                        Rvalue::Borrow { place: p, .. }
                        | Rvalue::Subslice { place: p, .. }
                        | Rvalue::TableLen { table: p }
                        | Rvalue::BufferView { table: p, .. }
                        | Rvalue::FreezeBuffer { table: p } => p.local != row_local
                            && !p.projections.iter().any(|pr| matches!(pr, Projection::Index(l) if *l == row_local)),
                        Rvalue::SliceOffset { base, sub } => {
                            base.local != row_local
                                && sub.local != row_local
                                && !base.projections.iter().any(|pr| matches!(pr, Projection::Index(l) if *l == row_local))
                                && !sub.projections.iter().any(|pr| matches!(pr, Projection::Index(l) if *l == row_local))
                        }
                        Rvalue::TableContains { table, handle }
                        | Rvalue::TableInsert { table, value: handle }
                        | Rvalue::TableTryInsert { table, value: handle, .. }
                        | Rvalue::TableGet { table, handle }
                        | Rvalue::TableGetMut { table, handle }
                        | Rvalue::TableGetAt { table, dense_index: handle }
                        | Rvalue::TableHandleAt { table, dense_index: handle } => {
                            table.local != row_local && op_is_safe(handle)
                        }
                        Rvalue::TableNew { capacity, .. }
                        | Rvalue::ColumnsNew { capacity, .. }
                        | Rvalue::Alloc { count: capacity, .. } => op_is_safe(capacity),
                        Rvalue::ColumnsLen { columns: p }
                        | Rvalue::ColumnsCap { columns: p }
                        | Rvalue::ColumnsProject { columns: p, .. }
                        | Rvalue::ColumnsViewLen { view: p }
                        | Rvalue::ColumnsViewField { view: p, .. }
                        | Rvalue::TableIntoColumns { table: p }
                        | Rvalue::ColumnsIntoTable { columns: p, .. } => {
                            p.local != row_local
                                && !p.projections.iter().any(|pr| matches!(pr, Projection::Index(l) if *l == row_local))
                        }
                        Rvalue::ColumnsTryPush { columns: table, value: handle, .. }
                        | Rvalue::ColumnsGetAt { columns: table, index: handle } => {
                            table.local != row_local && op_is_safe(handle)
                        }
                        Rvalue::StaticBytes(_) | Rvalue::ReadGlobal(_) => true,
                    };
                    if !rhs_ok {
                        return all_dirty();
                    }
                }
                Statement::WriteGlobal { value, .. } => {
                    if !op_is_safe(value) {
                        return all_dirty();
                    }
                }
                Statement::TableReserve { table, additional, .. } => {
                    if table.local == row_local || !op_is_safe(additional) {
                        return all_dirty();
                    }
                }
                Statement::TableSet { table, handle, value, .. }
                | Statement::TableSetAt { table, dense_index: handle, value, .. } => {
                    if table.local == row_local || !op_is_safe(handle) || !op_is_safe(value) {
                        return all_dirty();
                    }
                }
                Statement::TableRemove { table, handle, dst, .. }
                | Statement::TableSwapRemove { table, handle, dst, .. } => {
                    if table.local == row_local
                        || !op_is_safe(handle)
                        || dst.as_ref().is_some_and(|p| p.local == row_local)
                    {
                        return all_dirty();
                    }
                }
                Statement::TableTake { table, handle, dst, .. } => {
                    if table.local == row_local || !op_is_safe(handle) || dst.local == row_local {
                        return all_dirty();
                    }
                }
                Statement::TableRetainMut { table, extra_args, .. }
                | Statement::TableForEachPairMut { table, extra_args, .. } => {
                    if table.local == row_local || !extra_args.iter().all(op_is_safe) {
                        return all_dirty();
                    }
                }
                Statement::TablePairMut { table, handle_a, handle_b, extra_args, .. } => {
                    if table.local == row_local
                        || !op_is_safe(handle_a)
                        || !op_is_safe(handle_b)
                        || !extra_args.iter().all(op_is_safe)
                    {
                        return all_dirty();
                    }
                }
                Statement::CapabilityCall { args, dst, .. } => {
                    if !args.iter().all(op_is_safe) || dst.as_ref().is_some_and(|p| p.local == row_local) {
                        return all_dirty();
                    }
                }
                Statement::Print { value, .. } => {
                    if let Some(op) = value {
                        if !op_is_safe(op) {
                            return all_dirty();
                        }
                    }
                }
                Statement::Drop { place, .. } => {
                    if place.local == row_local {
                        return all_dirty();
                    }
                }
                Statement::Assert { cond, .. } => {
                    if !op_is_safe(cond) {
                        return all_dirty();
                    }
                }
                Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => {
                    if *local == row_local {
                        return all_dirty();
                    }
                }
                Statement::Nop { .. } => {}
                Statement::ColumnsReserve { columns, additional, .. } => {
                    if columns.local == row_local || !op_is_safe(additional) {
                        return all_dirty();
                    }
                }
                Statement::ColumnsClear { columns, .. } => {
                    if columns.local == row_local {
                        return all_dirty();
                    }
                }
                Statement::ColumnsPush { columns, value, .. } => {
                    if columns.local == row_local || !op_is_safe(value) {
                        return all_dirty();
                    }
                }
                Statement::ColumnsSetAt { columns, index, value, .. } => {
                    if columns.local == row_local || !op_is_safe(index) || !op_is_safe(value) {
                        return all_dirty();
                    }
                }
                Statement::ColumnsPop { columns, dst, .. } => {
                    if columns.local == row_local || dst.as_ref().is_some_and(|p| p.local == row_local) {
                        return all_dirty();
                    }
                }
                Statement::ColumnsRemove { columns, index, dst, .. }
                | Statement::ColumnsSwapRemove { columns, index, dst, .. } => {
                    if columns.local == row_local
                        || !op_is_safe(index)
                        || dst.as_ref().is_some_and(|p| p.local == row_local)
                    {
                        return all_dirty();
                    }
                }
                Statement::ColumnsRetainMut { columns, extra_args, .. } => {
                    if columns.local == row_local || !extra_args.iter().all(op_is_safe) {
                        return all_dirty();
                    }
                }
                Statement::ColumnsWithAt { columns, index, extra_args, dst, .. } => {
                    if columns.local == row_local
                        || !op_is_safe(index)
                        || !extra_args.iter().all(op_is_safe)
                        || dst.as_ref().is_some_and(|p| p.local == row_local)
                    {
                        return all_dirty();
                    }
                }
                Statement::Swap { a, b, .. } => {
                    if a.local == row_local || b.local == row_local {
                        return all_dirty();
                    }
                }
            }
        }
        let term_ok = match &bb.terminator {
            Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => true,
            Terminator::Branch { cond, .. } => op_is_safe(cond),
            Terminator::SwitchInt { discr, .. } => op_is_safe(discr),
            Terminator::Call { callee, args, dst, .. } => {
                op_is_safe(callee)
                    && args.iter().all(op_is_safe)
                    && dst.as_ref().is_none_or(|p| p.local != row_local)
            }
            Terminator::Return { value, .. } => op_is_safe(value),
        };
        if !term_ok {
            return all_dirty();
        }
    }
    dirty
}

#[allow(clippy::too_many_arguments)]
fn emit_buffer_retain_mut(
    em: &mut FnEmitter<'_>,
    tptr: &str,
    etid: u32,
    elem_ty: &Type,
    callback: &slime_mir::FuncId,
    extra_args: &[Operand],
) -> Result<(), CodegenError> {
    let shape = (em.opts.target == Target::Native)
        .then(|| em.m.buffer_narrow_shape(slime_mir::ElemTypeId(etid)))
        .flatten();
    let row_lty = llvm_type(em.m, elem_ty);
    let stored = shaped_storage_type(em.m, elem_ty, shape.as_ref());
    let needs_drop = em.m.type_needs_drop(elem_ty);
    let cb_name = em.m.functions[callback.index()].name.clone();
    let mut extra_vals = Vec::with_capacity(extra_args.len());
    for ea in extra_args {
        let (v, t) = em.eval_operand(ea)?;
        extra_vals.push(format!("{} {}", llvm_type(em.m, &t), v));
    }
    let row_buf = em.next_tmp();
    let _ = writeln!(em.scratch, "  {row_buf} = alloca {row_lty}");
    let len_p = em.next_tmp();
    let orig_len = em.next_tmp();
    let non_empty = em.next_tmp();
    let _ = writeln!(em.out, "  {len_p} = getelementptr %slime.Table, ptr {tptr}, i32 0, i32 1");
    let _ = writeln!(em.out, "  {orig_len} = load i32, ptr {len_p}");
    let _ = writeln!(em.out, "  {non_empty} = icmp ne i32 {orig_len}, 0");
    let l_pre = em.next_lbl("bret_pre");
    let l_hdr = em.next_lbl("bret_hdr");
    let l_keep = em.next_lbl("bret_keep");
    let l_drop = em.next_lbl("bret_drop");
    let l_latch = em.next_lbl("bret_latch");
    let l_commit = em.next_lbl("bret_commit");
    let l_done = em.next_lbl("bret_done");
    let _ = writeln!(em.out, "  br i1 {non_empty}, label %{l_pre}, label %{l_done}");
    let _ = writeln!(em.out, "{l_pre}:");
    let data = em.next_tmp();
    let _ = writeln!(em.out, "  {data} = load ptr, ptr {tptr}");
    let _ = writeln!(em.out, "  br label %{l_hdr}");
    let _ = writeln!(em.out, "{l_hdr}:");
    let r = em.next_tmp();
    let w = em.next_tmp();
    let r64 = em.next_tmp();
    let rp = em.next_tmp();
    let raw = em.next_tmp();
    let r_next = em.next_tmp();
    let w_next = em.next_tmp();
    let _ = writeln!(em.out, "  {r} = phi i32 [ 0, %{l_pre} ], [ {r_next}, %{l_latch} ]");
    let _ = writeln!(em.out, "  {w} = phi i32 [ 0, %{l_pre} ], [ {w_next}, %{l_latch} ]");
    let _ = writeln!(em.out, "  {r64} = zext i32 {r} to i64");
    let _ = writeln!(em.out, "  {rp} = getelementptr {stored}, ptr {data}, i64 {r64}");
    let _ = writeln!(em.out, "  {raw} = load {stored}, ptr {rp}");
    if let Some(s) = shape.as_ref().filter(|_| stored != row_lty) {
        let mut tmp = em.tmp;
        let mut next = || {
            let id = tmp;
            tmp += 1;
            format!("%t{id}")
        };
        let wide = buffer::emit_convert(&mut em.out, &mut next, em.m, &raw, elem_ty, s, true);
        em.tmp = tmp;
        let _ = writeln!(em.out, "  store {row_lty} {wide}, ptr {row_buf}");
    } else {
        let _ = writeln!(em.out, "  store {row_lty} {raw}, ptr {row_buf}");
    }
    let mut cb_args = Vec::with_capacity(1 + extra_vals.len());
    cb_args.push(format!("ptr {row_buf}"));
    cb_args.extend(extra_vals);
    let keep = em.next_tmp();
    let _ = writeln!(em.out, "  {keep} = call i1 @{cb_name}({})", cb_args.join(", "));
    let _ = writeln!(em.out, "  br i1 {keep}, label %{l_keep}, label %{l_drop}");
    let _ = writeln!(em.out, "{l_keep}:");
    let uv = em.next_tmp();
    let w64 = em.next_tmp();
    let wp = em.next_tmp();
    let _ = writeln!(em.out, "  {uv} = load {row_lty}, ptr {row_buf}");
    let _ = writeln!(em.out, "  {w64} = zext i32 {w} to i64");
    let _ = writeln!(em.out, "  {wp} = getelementptr {stored}, ptr {data}, i64 {w64}");
    if let Some(s) = shape.as_ref().filter(|_| stored != row_lty) {
        let mut tmp = em.tmp;
        let mut next = || {
            let id = tmp;
            tmp += 1;
            format!("%t{id}")
        };
        let pk = buffer::emit_convert(&mut em.out, &mut next, em.m, &uv, elem_ty, s, false);
        em.tmp = tmp;
        let _ = writeln!(em.out, "  store {stored} {pk}, ptr {wp}");
    } else {
        let _ = writeln!(em.out, "  store {row_lty} {uv}, ptr {wp}");
    }
    let w_inc = em.next_tmp();
    let _ = writeln!(em.out, "  {w_inc} = add i32 {w}, 1");
    let _ = writeln!(em.out, "  br label %{l_latch}");
    let _ = writeln!(em.out, "{l_drop}:");
    if needs_drop {
        let _ = writeln!(em.out, "  call void @__slime_drop_elem_tbl_{etid}(ptr {row_buf})");
    }
    let _ = writeln!(em.out, "  br label %{l_latch}");
    let _ = writeln!(em.out, "{l_latch}:");
    let more = em.next_tmp();
    let _ = writeln!(em.out, "  {w_next} = phi i32 [ {w_inc}, %{l_keep} ], [ {w}, %{l_drop} ]");
    let _ = writeln!(em.out, "  {r_next} = add i32 {r}, 1");
    let _ = writeln!(em.out, "  {more} = icmp ult i32 {r_next}, {orig_len}");
    let _ = writeln!(em.out, "  br i1 {more}, label %{l_hdr}, label %{l_commit}");
    let _ = writeln!(em.out, "{l_commit}:");
    if em.m.contains_secrets {
        let elem_sz = shaped_storage_layout(em.m, elem_ty, em.opts.target, shape.as_ref()).0;
        if elem_sz > 0 {
            let tail_cnt = em.next_tmp();
            let has_tail = em.next_tmp();
            let l_wipe = em.next_lbl("bret_wipe");
            let l_store_len = em.next_lbl("bret_store_len");
            let _ = writeln!(em.out, "  {tail_cnt} = sub i32 {orig_len}, {w_next}");
            let _ = writeln!(em.out, "  {has_tail} = icmp ne i32 {tail_cnt}, 0");
            let _ = writeln!(em.out, "  br i1 {has_tail}, label %{l_wipe}, label %{l_store_len}");
            let _ = writeln!(em.out, "{l_wipe}:");
            let wt64 = em.next_tmp();
            let tail_ptr = em.next_tmp();
            let _ = writeln!(em.out, "  {wt64} = zext i32 {w_next} to i64");
            let _ = writeln!(em.out, "  {tail_ptr} = getelementptr {stored}, ptr {data}, i64 {wt64}");
            let _ = writeln!(
                em.out,
                "  call void @__slime_secret_buf_wipe(ptr {tptr}, ptr {tail_ptr}, i32 {tail_cnt}, i64 {elem_sz})"
            );
            let _ = writeln!(em.out, "  br label %{l_store_len}");
            let _ = writeln!(em.out, "{l_store_len}:");
        }
    }
    let _ = writeln!(em.out, "  store i32 {w_next}, ptr {len_p}");
    let _ = writeln!(em.out, "  br label %{l_done}");
    let _ = writeln!(em.out, "{l_done}:");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use slime_mir::{BasicBlock, BlockId, CapabilitySet, FieldDef, LocalDecl, Span, StructDef, StructId};

    fn make_particle_module() -> (Module, StructId) {
        let mut m = Module::new("t");
        let sid = m.add_struct(StructDef {
            id: StructId(0),
            name: "Particle".into(),
            is_copy: true,
            is_world: false,
            fields: vec![
                FieldDef { name: "pos".into(), ty: Type::Vec2, default_value: None, span: Span::synthetic() },
                FieldDef { name: "vel".into(), ty: Type::Vec2, default_value: None, span: Span::synthetic() },
                FieldDef { name: "life".into(), ty: Type::F32, default_value: None, span: Span::synthetic() },
            ],
            span: Span::synthetic(),
        });
        (m, sid)
    }

    fn make_cb(sid: StructId, stmts: Vec<Statement>, term: Terminator) -> Function {
        let row = LocalId(0);
        let row_ref = Type::Ref { mutable: true, inner: Box::new(Type::Struct(sid)) };
        Function {
            id: slime_mir::FuncId(0),
            name: "cb".into(),
            is_pub: false,
            is_no_alloc: true,
            is_real_time: false,
            is_may_park: false,
            is_worker_blocking: false,
            gpu_stage: None,
            is_world_ctor: false,
            is_step: false,
            is_render: false,
            needs: CapabilitySet::default(),
            param_count: 1,
            param_takes: vec![],
            carried_transfer: vec![],
            lexical_scopes: vec![],
            narrow_views: Default::default(),
            narrow_local_shapes: Default::default(),
            secret_locals: Default::default(),
            call_cleanup: Default::default(),
            trap_cleanup: Default::default(),
            locals: vec![LocalDecl { id: row, name: "p".into(), ty: row_ref, is_temporary: false, mutable: true, span: Span::synthetic() }],
            ret_ty: Type::Bool,
            blocks: vec![BasicBlock { id: BlockId(0), stmts, terminator: term }],
            entry_block: BlockId(0),
            span: Span::synthetic(),
            gpu_io: vec![],
            return_loan_shared_mask: 0,
            return_loan_mut_mask: 0,
            is_fast_math: false,
            extern_c: None,
            intrinsic: None,
        }
    }

    #[test]
    fn dirty_columns_skips_read_only_field_and_widens_on_escape() {
        let (m, sid) = make_particle_module();
        let row = LocalId(0);
        let span = Span::synthetic();
        // Write field 0 (`pos`) using field 1 (`vel`), leave field 1 clean, write field 2 (`life`).
        let clean_cb = make_cb(
            sid,
            vec![
                Statement::Assign {
                    place: Place::local(row).deref().field(0),
                    rvalue: Rvalue::Use(Operand::Copy(Place::local(row).deref().field(1))),
                    span,
                },
                Statement::Assign {
                    place: Place::local(row).deref().field(2),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(1.0))),
                    span,
                },
            ],
            Terminator::Return { value: Operand::Const(ConstValue::Bool(true)), span },
        );
        assert_eq!(dirty_columns(&m, &clean_cb, &Type::Struct(sid), 3), vec![true, false, true]);

        // Borrow of whole row forces all columns dirty.
        let esc_cb = make_cb(
            sid,
            vec![Statement::Assign {
                place: Place::local(row).deref().field(0),
                rvalue: Rvalue::Borrow { mutable: false, place: Place::local(row).deref().field(1) },
                span,
            }],
            Terminator::Return { value: Operand::Const(ConstValue::Bool(true)), span },
        );
        assert_eq!(dirty_columns(&m, &esc_cb, &Type::Struct(sid), 3), vec![true, true, true]);
    }

    #[test]
    fn projected_columns_use_the_updated_field_and_reject_observable_callbacks() {
        let (_, sid) = make_particle_module();
        let span = Span::synthetic();
        let mut cb = make_cb(sid, vec![], Terminator::Unreachable { span });
        let dt = cb.add_param("dt", Type::F32, false, span);
        let keep = cb.add_local("keep", Type::Bool, false, span);
        let life = Place::local(LocalId(0)).deref().field(2);
        cb.blocks[0].stmts = vec![
            Statement::Assign {
                place: life.clone(),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::FSub,
                    lhs: Operand::Copy(life.clone()),
                    rhs: Operand::copy_local(dt),
                },
                span,
            },
            Statement::Assign {
                place: Place::local(keep),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::Gt,
                    lhs: Operand::Copy(life),
                    rhs: Operand::Const(ConstValue::F32(0.0)),
                },
                span,
            },
        ];
        cb.blocks[0].terminator = Terminator::Return { value: Operand::copy_local(keep), span };
        let columns = [
            ("[2 x float]".to_owned(), Type::Vec2, 8),
            ("[2 x float]".to_owned(), Type::Vec2, 8),
            ("float".to_owned(), Type::F32, 4),
        ];
        let params = [("float %ex0".to_owned(), "float %ex0".to_owned())];
        let tags = crate::tbaa::Tbaa::new(3, true, true, None);
        let project = |f: &Function| column_predicate(f, &columns, &params, &tags, &mut Vec::new());
        let ir = project(&cb).expect("project a pure f32 comparison");
        assert_eq!(ir.matches("load <16 x float>").count(), 4);
        assert_eq!(ir.matches("ptr %c2, i64").count(), 4);
        assert_eq!(ir.matches("poison, float %ex0").count(), 4);
        assert_eq!(ir.matches("select i1 %order_direct").count(), 4);
        for group in 0..4 {
            assert!(ir.contains(&format!("%sparse_raw{group} = sext <16 x i1>")));
            if group != 0 {
                assert!(ir.contains(&format!("%sparse_pred_idx{group} = add i64 %sparse_base, {}", group * 16)));
            }
        }
        for sub in ir.lines().filter(|s| s.contains(" = fsub ")) {
            let result = sub.split_whitespace().next().expect("subtraction result");
            assert!(ir.contains(&format!("fcmp ogt <16 x float> {result},")));
        }
        assert_eq!(ir.matches(" = fsub ").count(), 4);
        assert!(column_predicate(&cb, &columns, &[], &tags, &mut Vec::new()).is_none());
        cb.is_fast_math = true;
        assert!(project(&cb).is_none());
        cb.is_fast_math = false;
        let scratch = cb.add_local("scratch", Type::I32, false, span);
        cb.blocks[0].stmts.push(Statement::Assign {
            place: Place::local(scratch),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::Const(ConstValue::I32(i32::MAX)),
                rhs: Operand::Const(ConstValue::I32(1)),
            },
            span,
        });
        assert!(project(&cb).is_none());
        cb.blocks[0].stmts[2] = Statement::WriteGlobal {
            global: slime_mir::GlobalId(0),
            value: Operand::copy_local(keep),
            span,
        };
        assert!(project(&cb).is_none());
    }

    #[test]
    fn callback_is_table_pure_accepts_field_math_and_rejects_calls_or_globals() {
        let (_, sid) = make_particle_module();
        let row = LocalId(0);
        let span = Span::synthetic();
        let pure_cb = make_cb(
            sid,
            vec![Statement::Assign {
                place: Place::local(row).deref().field(2),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.0))),
                span,
            }],
            Terminator::Return { value: Operand::Const(ConstValue::Bool(false)), span },
        );
        assert!(callback_is_table_pure(&pure_cb));

        let call_cb = make_cb(
            sid,
            vec![],
            Terminator::Call {
                callee: Operand::FuncRef(slime_mir::FuncId(0)),
                args: vec![],
                dst: None,
                next: BlockId(0),
                span,
            },
        );
        assert!(!callback_is_table_pure(&call_cb));

        let global_cb = make_cb(
            sid,
            vec![Statement::WriteGlobal {
                global: slime_mir::GlobalId(0),
                value: Operand::Const(ConstValue::U32(1)),
                span,
            }],
            Terminator::Return { value: Operand::Const(ConstValue::Bool(false)), span },
        );
        assert!(!callback_is_table_pure(&global_cb));
    }
}
