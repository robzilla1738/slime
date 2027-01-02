//! Row-by-row callback helpers for owned `columns<T>.retain_mut` and
//! `columns<T>.with_at` / `table<T>.with_at`.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_owned_retain_mut(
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
