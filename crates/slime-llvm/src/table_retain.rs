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
//! Preserves exact row order, single callback invocation per input row,
//! `gen == u32::MAX` slot exhaustion (`flags = 2`), and RAII drops for
//! ownership-bearing rows (`type_needs_drop`).

use super::*;

struct RowLayout<'a> {
    col_ptrs: &'a [String],
    col_tys: &'a [String],
    is_struct: bool,
    row_lty: &'a str,
    row_buf: &'a str,
    dirty: &'a [bool],
}

struct TableMeta<'a> {
    d2s: &'a str,
    slots: &'a str,
    fl: &'a str,
    scap: &'a str,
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
            let width = match elem_ty {
                Type::Struct(id) => field_width(em.m, id, i, em.opts.target),
                _ => None,
            };
            storage_type(em.m, ty, width)
        })
        .collect();
    let cb = &em.m.functions[callback.index()];
    let dirty = if needs_drop {
        vec![true; col_tys.len()]
    } else {
        dirty_columns(em.m, cb, &elem_ty, col_tys.len())
    };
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
    let _ = writeln!(
        em.out,
        "  {len_p} = getelementptr %slime.Table, ptr {tptr}, i32 0, i32 1"
    );
    let _ = writeln!(em.out, "  {orig_len} = load i32, ptr {len_p}");
    let _ = writeln!(em.out, "  {non_empty} = icmp ne i32 {orig_len}, 0");

    let l_setup = em.next_lbl("ret_setup");
    let l_pre_hdr = em.next_lbl("ret_pre_hdr");
    let l_pre_keep = em.next_lbl("ret_pre_keep");
    let l_pre_latch = em.next_lbl("ret_pre_latch");
    let l_fd = em.next_lbl("ret_first_dead");
    let l_fd_done = em.next_lbl("ret_fd_done");
    let l_cmp_hdr = em.next_lbl("ret_cmp_hdr");
    let l_cmp_keep = em.next_lbl("ret_cmp_keep");
    let l_cmp_drop = em.next_lbl("ret_cmp_drop");
    let l_cmp_drop_join = em.next_lbl("ret_cmp_djoin");
    let l_cmp_latch = em.next_lbl("ret_cmp_latch");
    let l_commit = em.next_lbl("ret_commit");
    let l_done = em.next_lbl("ret_done");

    let _ = writeln!(em.out, "  br i1 {non_empty}, label %{l_setup}, label %{l_done}");

    // Hoist column pointers once for both loops.
    let _ = writeln!(em.out, "{l_setup}:");
    let cols_p = em.next_tmp();
    let cols = em.next_tmp();
    let _ = writeln!(
        em.out,
        "  {cols_p} = getelementptr %slime.Table, ptr {tptr}, i32 0, i32 0"
    );
    let _ = writeln!(em.out, "  {cols} = load ptr, ptr {cols_p}");
    let mut col_ptrs = Vec::with_capacity(col_tys.len());
    for ci in 0..col_tys.len() {
        let cp = em.next_tmp();
        let c = em.next_tmp();
        let _ = writeln!(em.out, "  {cp} = getelementptr ptr, ptr {cols}, i32 {ci}");
        let _ = writeln!(em.out, "  {c} = load ptr, ptr {cp}");
        col_ptrs.push(c);
    }
    let _ = writeln!(em.out, "  br label %{l_pre_hdr}");

    let row = RowLayout {
        col_ptrs: &col_ptrs,
        col_tys: &col_tys,
        is_struct,
        row_lty: &row_lty,
        row_buf: &row_buf,
        dirty: &dirty,
    };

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
    let _ = writeln!(em.out, "  br i1 {keep_p}, label %{l_pre_keep}, label %{l_fd}");

    let _ = writeln!(em.out, "{l_pre_keep}:");
    emit_store_dirty_from_buf(em, &row, &r_p);
    let _ = writeln!(em.out, "  br label %{l_pre_latch}");

    let _ = writeln!(em.out, "{l_pre_latch}:");
    let more_p = em.next_tmp();
    let _ = writeln!(em.out, "  {r_next_p} = add i32 {r_p}, 1");
    let _ = writeln!(em.out, "  {more_p} = icmp ult i32 {r_next_p}, {orig_len}");
    let _ = writeln!(em.out, "  br i1 {more_p}, label %{l_pre_hdr}, label %{l_done}");

    // Lazy metadata load on the first dropped row; 100% survival skips this entirely.
    let _ = writeln!(em.out, "{l_fd}:");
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
    let _ = writeln!(em.out, "  {d2s_p} = getelementptr %slime.Table, ptr {tptr}, i32 0, i32 7");
    let _ = writeln!(em.out, "  {d2s} = load ptr, ptr {d2s_p}");
    let _ = writeln!(em.out, "  {slots_p} = getelementptr %slime.Table, ptr {tptr}, i32 0, i32 6");
    let _ = writeln!(em.out, "  {slots} = load ptr, ptr {slots_p}");
    let _ = writeln!(em.out, "  {fl_p} = getelementptr %slime.Table, ptr {tptr}, i32 0, i32 8");
    let _ = writeln!(em.out, "  {fl} = load ptr, ptr {fl_p}");
    let _ = writeln!(em.out, "  {scap_p} = getelementptr %slime.Table, ptr {tptr}, i32 0, i32 5");
    let _ = writeln!(em.out, "  {scap} = load i32, ptr {scap_p}");
    let _ = writeln!(em.out, "  {tail_p} = getelementptr %slime.Table, ptr {tptr}, i32 0, i32 10");
    let _ = writeln!(em.out, "  {tail0} = load i32, ptr {tail_p}");
    let _ = writeln!(em.out, "  {flen_p} = getelementptr %slime.Table, ptr {tptr}, i32 0, i32 11");
    let _ = writeln!(em.out, "  {flen0} = load i32, ptr {flen_p}");
    let meta = TableMeta { d2s: &d2s, slots: &slots, fl: &fl, scap: &scap };
    if needs_drop {
        em.emit_table_drops(&row_buf, &elem_ty);
    }
    let (tail_fd, flen_fd) = emit_inline_retire(em, &meta, &r_p, &tail0, &flen0, &l_fd_done);
    let r_c0 = em.next_tmp();
    let more_c0 = em.next_tmp();
    let _ = writeln!(em.out, "  {r_c0} = add i32 {r_p}, 1");
    let _ = writeln!(em.out, "  {more_c0} = icmp ult i32 {r_c0}, {orig_len}");
    let _ = writeln!(em.out, "  br i1 {more_c0}, label %{l_cmp_hdr}, label %{l_commit}");

    // Phase 2: compaction loop (write < read strictly; register tail/flen).
    let _ = writeln!(em.out, "{l_cmp_hdr}:");
    let r_c = em.next_tmp();
    let w_c = em.next_tmp();
    let tail_c = em.next_tmp();
    let flen_c = em.next_tmp();
    let r_next_c = em.next_tmp();
    let w_next_c = em.next_tmp();
    let tail_next_c = em.next_tmp();
    let flen_next_c = em.next_tmp();
    let _ = writeln!(em.out, "  {r_c} = phi i32 [ {r_c0}, %{l_fd_done} ], [ {r_next_c}, %{l_cmp_latch} ]");
    let _ = writeln!(em.out, "  {w_c} = phi i32 [ {r_p}, %{l_fd_done} ], [ {w_next_c}, %{l_cmp_latch} ]");
    let _ = writeln!(em.out, "  {tail_c} = phi i32 [ {tail_fd}, %{l_fd_done} ], [ {tail_next_c}, %{l_cmp_latch} ]");
    let _ = writeln!(em.out, "  {flen_c} = phi i32 [ {flen_fd}, %{l_fd_done} ], [ {flen_next_c}, %{l_cmp_latch} ]");
    let loaded = emit_load_row_to_buf(em, &row, &r_c);
    let keep_c = emit_callback_call(em, &cb_name, &row_buf, &extra_vals);
    let _ = writeln!(em.out, "  br i1 {keep_c}, label %{l_cmp_keep}, label %{l_cmp_drop}");

    let _ = writeln!(em.out, "{l_cmp_keep}:");
    emit_store_compacted_row(em, &row, &w_c, &loaded);
    let rs_p = em.next_tmp();
    let slot_k = em.next_tmp();
    let ws_p = em.next_tmp();
    let sep = em.next_tmp();
    let sd_p = em.next_tmp();
    let w_inc = em.next_tmp();
    let _ = writeln!(em.out, "  {rs_p} = getelementptr i32, ptr {d2s}, i32 {r_c}");
    let _ = writeln!(em.out, "  {slot_k} = load i32, ptr {rs_p}");
    let _ = writeln!(em.out, "  {ws_p} = getelementptr i32, ptr {d2s}, i32 {w_c}");
    let _ = writeln!(em.out, "  store i32 {slot_k}, ptr {ws_p}");
    let _ = writeln!(em.out, "  {sep} = getelementptr %slime.Slot, ptr {slots}, i32 {slot_k}");
    let _ = writeln!(em.out, "  {sd_p} = getelementptr %slime.Slot, ptr {sep}, i32 0, i32 1");
    let _ = writeln!(em.out, "  store i32 {w_c}, ptr {sd_p}");
    let _ = writeln!(em.out, "  {w_inc} = add i32 {w_c}, 1");
    let _ = writeln!(em.out, "  br label %{l_cmp_latch}");

    let _ = writeln!(em.out, "{l_cmp_drop}:");
    if needs_drop {
        em.emit_table_drops(&row_buf, &elem_ty);
    }
    let (tail_d, flen_d) = emit_inline_retire(em, &meta, &r_c, &tail_c, &flen_c, &l_cmp_drop_join);
    let _ = writeln!(em.out, "  br label %{l_cmp_latch}");

    let _ = writeln!(em.out, "{l_cmp_latch}:");
    let more_c = em.next_tmp();
    let _ = writeln!(em.out, "  {w_next_c} = phi i32 [ {w_inc}, %{l_cmp_keep} ], [ {w_c}, %{l_cmp_drop_join} ]");
    let _ = writeln!(em.out, "  {tail_next_c} = phi i32 [ {tail_c}, %{l_cmp_keep} ], [ {tail_d}, %{l_cmp_drop_join} ]");
    let _ = writeln!(em.out, "  {flen_next_c} = phi i32 [ {flen_c}, %{l_cmp_keep} ], [ {flen_d}, %{l_cmp_drop_join} ]");
    let _ = writeln!(em.out, "  {r_next_c} = add i32 {r_c}, 1");
    let _ = writeln!(em.out, "  {more_c} = icmp ult i32 {r_next_c}, {orig_len}");
    let _ = writeln!(em.out, "  br i1 {more_c}, label %{l_cmp_hdr}, label %{l_commit}");

    let _ = writeln!(em.out, "{l_commit}:");
    let final_w = em.next_tmp();
    let final_tail = em.next_tmp();
    let final_flen = em.next_tmp();
    let _ = writeln!(em.out, "  {final_w} = phi i32 [ {r_p}, %{l_fd_done} ], [ {w_next_c}, %{l_cmp_latch} ]");
    let _ = writeln!(em.out, "  {final_tail} = phi i32 [ {tail_fd}, %{l_fd_done} ], [ {tail_next_c}, %{l_cmp_latch} ]");
    let _ = writeln!(em.out, "  {final_flen} = phi i32 [ {flen_fd}, %{l_fd_done} ], [ {flen_next_c}, %{l_cmp_latch} ]");
    let _ = writeln!(em.out, "  store i32 {final_w}, ptr {len_p}");
    let _ = writeln!(em.out, "  store i32 {final_tail}, ptr {tail_p}");
    let _ = writeln!(em.out, "  store i32 {final_flen}, ptr {flen_p}");
    let _ = writeln!(em.out, "  br label %{l_done}");

    let _ = writeln!(em.out, "{l_done}:");
    Ok(())
}

fn emit_load_row_to_buf(em: &mut FnEmitter<'_>, row: &RowLayout<'_>, idx: &str) -> Vec<String> {
    let mut loaded = Vec::with_capacity(row.col_ptrs.len());
    for (ci, (cptr, cty)) in row.col_ptrs.iter().zip(row.col_tys.iter()).enumerate() {
        let ep = em.next_tmp();
        let val = em.next_tmp();
        let _ = writeln!(em.out, "  {ep} = getelementptr {cty}, ptr {cptr}, i32 {idx}");
        let _ = writeln!(em.out, "  {val} = load {cty}, ptr {ep}");
        if row.is_struct {
            let fp = em.next_tmp();
            let _ = writeln!(
                em.out,
                "  {fp} = getelementptr {}, ptr {}, i32 0, i32 {ci}",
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
    for (ci, ((cptr, cty), &is_dirty)) in row
        .col_ptrs
        .iter()
        .zip(row.col_tys.iter())
        .zip(row.dirty.iter())
        .enumerate()
    {
        if !is_dirty {
            continue;
        }
        let val = em.next_tmp();
        if row.is_struct {
            let fp = em.next_tmp();
            let _ = writeln!(
                em.out,
                "  {fp} = getelementptr {}, ptr {}, i32 0, i32 {ci}",
                row.row_lty, row.row_buf
            );
            let _ = writeln!(em.out, "  {val} = load {cty}, ptr {fp}");
        } else {
            let _ = writeln!(em.out, "  {val} = load {cty}, ptr {}", row.row_buf);
        }
        let ep = em.next_tmp();
        let _ = writeln!(em.out, "  {ep} = getelementptr {cty}, ptr {cptr}, i32 {idx}");
        let _ = writeln!(em.out, "  store {cty} {val}, ptr {ep}");
    }
}

fn emit_store_compacted_row(
    em: &mut FnEmitter<'_>,
    row: &RowLayout<'_>,
    w_idx: &str,
    loaded: &[String],
) {
    for (ci, ((cptr, cty), (&is_dirty, old_val))) in row
        .col_ptrs
        .iter()
        .zip(row.col_tys.iter())
        .zip(row.dirty.iter().zip(loaded.iter()))
        .enumerate()
    {
        let val = if is_dirty {
            let v = em.next_tmp();
            if row.is_struct {
                let fp = em.next_tmp();
                let _ = writeln!(
                    em.out,
                    "  {fp} = getelementptr {}, ptr {}, i32 0, i32 {ci}",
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
        let _ = writeln!(em.out, "  {ep} = getelementptr {cty}, ptr {cptr}, i32 {w_idx}");
        let _ = writeln!(em.out, "  store {cty} {val}, ptr {ep}");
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
    let rs_p = em.next_tmp();
    let slot = em.next_tmp();
    let ep = em.next_tmp();
    let gen_p = em.next_tmp();
    let flg_p = em.next_tmp();
    let gen = em.next_tmp();
    let is_max = em.next_tmp();
    let l_exhaust = em.next_lbl("ret_exhaust");
    let l_push = em.next_lbl("ret_push");
    let _ = writeln!(em.out, "  {rs_p} = getelementptr i32, ptr {}, i32 {r_idx}", meta.d2s);
    let _ = writeln!(em.out, "  {slot} = load i32, ptr {rs_p}");
    let _ = writeln!(em.out, "  {ep} = getelementptr %slime.Slot, ptr {}, i32 {slot}", meta.slots);
    let _ = writeln!(em.out, "  {gen_p} = getelementptr %slime.Slot, ptr {ep}, i32 0, i32 0");
    let _ = writeln!(em.out, "  {flg_p} = getelementptr %slime.Slot, ptr {ep}, i32 0, i32 2");
    let _ = writeln!(em.out, "  {gen} = load i32, ptr {gen_p}");
    let _ = writeln!(em.out, "  {is_max} = icmp eq i32 {gen}, -1");
    let _ = writeln!(em.out, "  br i1 {is_max}, label %{l_exhaust}, label %{l_push}");

    let _ = writeln!(em.out, "{l_exhaust}:");
    let _ = writeln!(em.out, "  store i32 2, ptr {flg_p}");
    let _ = writeln!(em.out, "  br label %{join_lbl}");

    let _ = writeln!(em.out, "{l_push}:");
    let ngen = em.next_tmp();
    let dst = em.next_tmp();
    let t1 = em.next_tmp();
    let wrap = em.next_tmp();
    let ntail = em.next_tmp();
    let nflen = em.next_tmp();
    let _ = writeln!(em.out, "  {ngen} = add i32 {gen}, 1");
    let _ = writeln!(em.out, "  store i32 {ngen}, ptr {gen_p}");
    let _ = writeln!(em.out, "  store i32 0, ptr {flg_p}");
    let _ = writeln!(em.out, "  {dst} = getelementptr i32, ptr {}, i32 {tail}", meta.fl);
    let _ = writeln!(em.out, "  store i32 {slot}, ptr {dst}");
    let _ = writeln!(em.out, "  {t1} = add i32 {tail}, 1");
    let _ = writeln!(em.out, "  {wrap} = icmp eq i32 {t1}, {}", meta.scap);
    let _ = writeln!(em.out, "  {ntail} = select i1 {wrap}, i32 0, i32 {t1}");
    let _ = writeln!(em.out, "  {nflen} = add i32 {flen}, 1");
    let _ = writeln!(em.out, "  br label %{join_lbl}");

    let tail_out = em.next_tmp();
    let flen_out = em.next_tmp();
    let _ = writeln!(em.out, "{join_lbl}:");
    let _ = writeln!(em.out, "  {tail_out} = phi i32 [ {tail}, %{l_exhaust} ], [ {ntail}, %{l_push} ]");
    let _ = writeln!(em.out, "  {flen_out} = phi i32 [ {flen}, %{l_exhaust} ], [ {nflen}, %{l_push} ]");
    (tail_out, flen_out)
}

/// Conservatively determines which top-level struct columns `cb` may mutate
/// through its first `&mut row` parameter. Any escape or non-field access marks
/// every column dirty.
pub(super) fn dirty_columns(m: &Module, cb: &Function, elem_ty: &Type, col_count: usize) -> Vec<bool> {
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
                        Rvalue::Aggregate { operands, .. } => operands.iter().all(op_is_safe),
                        Rvalue::EnumTag(p) | Rvalue::Len(p) => is_pure_field_read(p),
                        Rvalue::Borrow { place: p, .. }
                        | Rvalue::Subslice { place: p, .. }
                        | Rvalue::TableLen { table: p }
                        | Rvalue::BufferView { table: p, .. } => p.local != row_local
                            && !p.projections.iter().any(|pr| matches!(pr, Projection::Index(l) if *l == row_local)),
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
    let bits = em.m.table_types[etid as usize]
        .buffer
        .as_ref()
        .and_then(|b| b.narrow_bits)
        .filter(|_| em.opts.target == Target::Native);
    let row_lty = llvm_type(em.m, elem_ty);
    let stored = storage_type(em.m, elem_ty, bits);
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
    if stored != row_lty {
        let ext = if *elem_ty == Type::I32 { "sext" } else { "zext" };
        let wide = em.next_tmp();
        let _ = writeln!(em.out, "  {wide} = {ext} {stored} {raw} to {row_lty}");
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
    if stored != row_lty {
        let pk = em.next_tmp();
        let _ = writeln!(em.out, "  {pk} = trunc {row_lty} {uv} to {stored}");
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
            gpu_stage: None,
            is_world_ctor: false,
            is_step: false,
            is_render: false,
            needs: CapabilitySet::default(),
            param_count: 1,
            lexical_scopes: vec![],
            narrow_views: Default::default(),
            locals: vec![LocalDecl { id: row, name: "p".into(), ty: row_ref, is_temporary: false, mutable: true, span: Span::synthetic() }],
            ret_ty: Type::Bool,
            blocks: vec![BasicBlock { id: BlockId(0), stmts, terminator: term }],
            entry_block: BlockId(0),
            span: Span::synthetic(),
            gpu_io: vec![],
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
}
