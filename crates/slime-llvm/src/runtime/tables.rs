use super::super::*;

pub(crate) fn emit_helper_trap(out: &mut String, trap_mode: TrapMode, code: TrapCode, v0: &str, v1: &str) {
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(
            out,
            "  call void @__slime_trap_site(i32 {}, i32 -1, i64 {v0}, i64 {v1})",
            code as u32
        );
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", code as u32);
    }
}

pub(crate) fn emit_table_runtime_common(out: &mut String, trap_mode: TrapMode) {
    // Self-contained memcpy/memmove so freestanding wasm32 never emits undefined libc symbols.
    let _ = writeln!(
        out,
        "define internal void @__slime_memcpy(ptr %dst, ptr %src, i64 %len) nounwind nobuiltin #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "loop:");
    let _ = writeln!(out, "  %i = phi i64 [ 0, %entry ], [ %ni, %body ]");
    let _ = writeln!(out, "  %done = icmp uge i64 %i, %len");
    let _ = writeln!(out, "  br i1 %done, label %exit, label %body");
    let _ = writeln!(out, "body:");
    let _ = writeln!(out, "  %sp = getelementptr i8, ptr %src, i64 %i");
    let _ = writeln!(out, "  %b = load i8, ptr %sp");
    let _ = writeln!(out, "  %dp = getelementptr i8, ptr %dst, i64 %i");
    let _ = writeln!(out, "  store i8 %b, ptr %dp");
    let _ = writeln!(out, "  %ni = add nuw i64 %i, 1");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "exit:");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");

    let _ = writeln!(
        out,
        "define internal void @__slime_memmove(ptr %dst, ptr %src, i64 %len) nounwind nobuiltin #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %di = ptrtoint ptr %dst to i64");
    let _ = writeln!(out, "  %si = ptrtoint ptr %src to i64");
    let _ = writeln!(out, "  %fwd = icmp ule i64 %di, %si");
    let _ = writeln!(out, "  br i1 %fwd, label %fwd_call, label %bwd_loop");
    let _ = writeln!(out, "fwd_call:");
    let _ = writeln!(out, "  call void @__slime_memcpy(ptr %dst, ptr %src, i64 %len) nobuiltin");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "bwd_loop:");
    let _ = writeln!(out, "  %rem = phi i64 [ %len, %entry ], [ %nrem, %bwd_body ]");
    let _ = writeln!(out, "  %z = icmp eq i64 %rem, 0");
    let _ = writeln!(out, "  br i1 %z, label %exit, label %bwd_body");
    let _ = writeln!(out, "bwd_body:");
    let _ = writeln!(out, "  %nrem = sub i64 %rem, 1");
    let _ = writeln!(out, "  %sp = getelementptr i8, ptr %src, i64 %nrem");
    let _ = writeln!(out, "  %b = load i8, ptr %sp");
    let _ = writeln!(out, "  %dp = getelementptr i8, ptr %dst, i64 %nrem");
    let _ = writeln!(out, "  store i8 %b, ptr %dp");
    let _ = writeln!(out, "  br label %bwd_loop");
    let _ = writeln!(out, "exit:");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");

    // Common handle validation, slot retirement (FIFO free list + never wrap u32::MAX!), and drop.
    let _ = writeln!(
        out,
        "define internal i32 @__slime_tbl_resolve(ptr %t, %slime.Handle %h) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %tid_p = getelementptr %slime.Table, ptr %t, i32 0, i32 3");
    let _ = writeln!(out, "  %tid = load i32, ptr %tid_p");
    let _ = writeln!(out, "  %htid = extractvalue %slime.Handle %h, 0");
    let _ = writeln!(out, "  %same_t = icmp eq i32 %tid, %htid");
    let _ = writeln!(out, "  br i1 %same_t, label %chk_gen, label %wrong_tbl");
    let _ = writeln!(out, "chk_gen:");
    let _ = writeln!(out, "  %hgen = extractvalue %slime.Handle %h, 2");
    let _ = writeln!(out, "  %gen_z = icmp eq i32 %hgen, 0");
    let _ = writeln!(out, "  br i1 %gen_z, label %stale, label %chk_slot");
    let _ = writeln!(out, "chk_slot:");
    let _ = writeln!(out, "  %hslot = extractvalue %slime.Handle %h, 1");
    let _ = writeln!(out, "  %slen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 4");
    let _ = writeln!(out, "  %slen = load i32, ptr %slen_p");
    let _ = writeln!(out, "  %in_b = icmp ult i32 %hslot, %slen");
    let _ = writeln!(out, "  br i1 %in_b, label %chk_entry, label %stale");
    let _ = writeln!(out, "chk_entry:");
    let _ = writeln!(out, "  %slots_p = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots = load ptr, ptr %slots_p");
    let _ = writeln!(out, "  %ep = getelementptr %slime.Slot, ptr %slots, i32 %hslot");
    let _ = writeln!(out, "  %egen_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 0");
    let _ = writeln!(out, "  %egen = load i32, ptr %egen_p");
    let _ = writeln!(out, "  %eflg_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 2");
    let _ = writeln!(out, "  %eflg = load i32, ptr %eflg_p");
    let _ = writeln!(out, "  %alive_b = and i32 %eflg, 1");
    let _ = writeln!(out, "  %is_alive = icmp ne i32 %alive_b, 0");
    let _ = writeln!(out, "  %gen_eq = icmp eq i32 %egen, %hgen");
    let _ = writeln!(out, "  %ok = and i1 %is_alive, %gen_eq");
    let _ = writeln!(out, "  br i1 %ok, label %ret_ok, label %stale");
    let _ = writeln!(out, "ret_ok:");
    let _ = writeln!(out, "  %didx_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 1");
    let _ = writeln!(out, "  %didx = load i32, ptr %didx_p");
    let _ = writeln!(out, "  ret i32 %didx");
    let _ = writeln!(out, "wrong_tbl:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %wt_tid64 = zext i32 %tid to i64");
        let _ = writeln!(out, "  %wt_htid64 = zext i32 %htid to i64");
        emit_helper_trap(out, trap_mode, TrapCode::WrongTable, "%wt_tid64", "%wt_htid64");
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::WrongTable as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "stale:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %st_egen = phi i32 [ 0, %chk_gen ], [ 0, %chk_slot ], [ %egen, %chk_entry ]");
        let _ = writeln!(out, "  %st_slot = extractvalue %slime.Handle %h, 1");
        let _ = writeln!(out, "  %st_hgen = extractvalue %slime.Handle %h, 2");
        let _ = writeln!(out, "  %st_tid64 = zext i32 %tid to i64");
        let _ = writeln!(out, "  %st_tid_hi = shl i64 %st_tid64, 32");
        let _ = writeln!(out, "  %st_slot64 = zext i32 %st_slot to i64");
        let _ = writeln!(out, "  %st_v0 = or i64 %st_tid_hi, %st_slot64");
        let _ = writeln!(out, "  %st_egen64 = zext i32 %st_egen to i64");
        let _ = writeln!(out, "  %st_egen_hi = shl i64 %st_egen64, 32");
        let _ = writeln!(out, "  %st_hgen64 = zext i32 %st_hgen to i64");
        let _ = writeln!(out, "  %st_v1 = or i64 %st_egen_hi, %st_hgen64");
        emit_helper_trap(out, trap_mode, TrapCode::StaleHandle, "%st_v0", "%st_v1");
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::StaleHandle as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "}}");

    let _ = writeln!(
        out,
        "define internal i1 @__slime_tbl_contains(ptr %t, %slime.Handle %h) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %tid_p = getelementptr %slime.Table, ptr %t, i32 0, i32 3");
    let _ = writeln!(out, "  %tid = load i32, ptr %tid_p");
    let _ = writeln!(out, "  %htid = extractvalue %slime.Handle %h, 0");
    let _ = writeln!(out, "  %hgen = extractvalue %slime.Handle %h, 2");
    let _ = writeln!(out, "  %same_t = icmp eq i32 %tid, %htid");
    let _ = writeln!(out, "  %gen_nz = icmp ne i32 %hgen, 0");
    let _ = writeln!(out, "  %ok0 = and i1 %same_t, %gen_nz");
    let _ = writeln!(out, "  br i1 %ok0, label %chk_slot, label %no");
    let _ = writeln!(out, "chk_slot:");
    let _ = writeln!(out, "  %hslot = extractvalue %slime.Handle %h, 1");
    let _ = writeln!(out, "  %slen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 4");
    let _ = writeln!(out, "  %slen = load i32, ptr %slen_p");
    let _ = writeln!(out, "  %in_b = icmp ult i32 %hslot, %slen");
    let _ = writeln!(out, "  br i1 %in_b, label %chk_entry, label %no");
    let _ = writeln!(out, "chk_entry:");
    let _ = writeln!(out, "  %slots_p = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots = load ptr, ptr %slots_p");
    let _ = writeln!(out, "  %ep = getelementptr %slime.Slot, ptr %slots, i32 %hslot");
    let _ = writeln!(out, "  %egen_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 0");
    let _ = writeln!(out, "  %egen = load i32, ptr %egen_p");
    let _ = writeln!(out, "  %eflg_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 2");
    let _ = writeln!(out, "  %eflg = load i32, ptr %eflg_p");
    let _ = writeln!(out, "  %alive_b = and i32 %eflg, 1");
    let _ = writeln!(out, "  %is_alive = icmp ne i32 %alive_b, 0");
    let _ = writeln!(out, "  %gen_eq = icmp eq i32 %egen, %hgen");
    let _ = writeln!(out, "  %ok = and i1 %is_alive, %gen_eq");
    let _ = writeln!(out, "  ret i1 %ok");
    let _ = writeln!(out, "no:");
    let _ = writeln!(out, "  ret i1 false");
    let _ = writeln!(out, "}}");

    let _ = writeln!(
        out,
        "define internal void @__slime_tbl_retire(ptr %t, i32 %slot) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %slots_p = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots = load ptr, ptr %slots_p");
    let _ = writeln!(out, "  %ep = getelementptr %slime.Slot, ptr %slots, i32 %slot");
    let _ = writeln!(out, "  %gen_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 0");
    let _ = writeln!(out, "  %flg_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 2");
    let _ = writeln!(out, "  %gen = load i32, ptr %gen_p");
    let _ = writeln!(out, "  %is_max = icmp eq i32 %gen, -1");
    let _ = writeln!(out, "  br i1 %is_max, label %exhaust, label %push_free");
    let _ = writeln!(out, "exhaust:");
    let _ = writeln!(out, "  store i32 2, ptr %flg_p"); // alive=0, exhausted=1
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "push_free:");
    let _ = writeln!(out, "  %ngen = add i32 %gen, 1");
    let _ = writeln!(out, "  store i32 %ngen, ptr %gen_p");
    let _ = writeln!(out, "  store i32 0, ptr %flg_p");
    let _ = writeln!(out, "  %fl_p = getelementptr %slime.Table, ptr %t, i32 0, i32 8");
    let _ = writeln!(out, "  %fl = load ptr, ptr %fl_p");
    let _ = writeln!(out, "  %scap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 5");
    let _ = writeln!(out, "  %scap = load i32, ptr %scap_p");
    let _ = writeln!(out, "  %tail_p = getelementptr %slime.Table, ptr %t, i32 0, i32 10");
    let _ = writeln!(out, "  %tail = load i32, ptr %tail_p");
    let _ = writeln!(out, "  %flen_p = getelementptr %slime.Table, ptr %t, i32 0, i32 11");
    let _ = writeln!(out, "  %flen = load i32, ptr %flen_p");
    let _ = writeln!(out, "  %dst = getelementptr i32, ptr %fl, i32 %tail");
    let _ = writeln!(out, "  store i32 %slot, ptr %dst");
    let _ = writeln!(out, "  %t1 = add i32 %tail, 1");
    let _ = writeln!(out, "  %wrap = icmp eq i32 %t1, %scap");
    let _ = writeln!(out, "  %ntail = select i1 %wrap, i32 0, i32 %t1");
    let _ = writeln!(out, "  store i32 %ntail, ptr %tail_p");
    let _ = writeln!(out, "  %nflen = add i32 %flen, 1");
    let _ = writeln!(out, "  store i32 %nflen, ptr %flen_p");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");

    let _ = writeln!(
        out,
        "define internal %slime.Handle @__slime_tbl_handle_at(ptr %t, i32 %didx) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %len_p = getelementptr %slime.Table, ptr %t, i32 0, i32 1");
    let _ = writeln!(out, "  %len = load i32, ptr %len_p");
    let _ = writeln!(out, "  %oob = icmp uge i32 %didx, %len");
    let _ = writeln!(out, "  br i1 %oob, label %bad, label %ok");
    let _ = writeln!(out, "ok:");
    let _ = writeln!(out, "  %d2s_p = getelementptr %slime.Table, ptr %t, i32 0, i32 7");
    let _ = writeln!(out, "  %d2s = load ptr, ptr %d2s_p");
    let _ = writeln!(out, "  %sp = getelementptr i32, ptr %d2s, i32 %didx");
    let _ = writeln!(out, "  %slot = load i32, ptr %sp");
    let _ = writeln!(out, "  %slots_p = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots = load ptr, ptr %slots_p");
    let _ = writeln!(out, "  %ep = getelementptr %slime.Slot, ptr %slots, i32 %slot");
    let _ = writeln!(out, "  %gen_p = getelementptr %slime.Slot, ptr %ep, i32 0, i32 0");
    let _ = writeln!(out, "  %gen = load i32, ptr %gen_p");
    let _ = writeln!(out, "  %tid_p = getelementptr %slime.Table, ptr %t, i32 0, i32 3");
    let _ = writeln!(out, "  %tid = load i32, ptr %tid_p");
    let _ = writeln!(out, "  %h0 = insertvalue %slime.Handle undef, i32 %tid, 0");
    let _ = writeln!(out, "  %h1 = insertvalue %slime.Handle %h0, i32 %slot, 1");
    let _ = writeln!(out, "  %h2 = insertvalue %slime.Handle %h1, i32 %gen, 2");
    let _ = writeln!(out, "  ret %slime.Handle %h2");
    let _ = writeln!(out, "bad:");
    if trap_mode == TrapMode::TrapSite {
        let _ = writeln!(out, "  %b_idx64 = zext i32 %didx to i64");
        let _ = writeln!(out, "  %b_len64 = zext i32 %len to i64");
        emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "%b_idx64", "%b_len64");
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::OutOfBounds as u32);
    }
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "}}");

    let _ = writeln!(
        out,
        "define internal void @__slime_tbl_drop(ptr %t, i32 %col_count) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %cols_p = getelementptr %slime.Table, ptr %t, i32 0, i32 0");
    let _ = writeln!(out, "  %cols = load ptr, ptr %cols_p");
    let _ = writeln!(out, "  %null_c = icmp eq ptr %cols, null");
    let _ = writeln!(out, "  br i1 %null_c, label %free_meta, label %loop_init");
    let _ = writeln!(out, "loop_init:");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "loop:");
    let _ = writeln!(out, "  %i = phi i32 [ 0, %loop_init ], [ %ni, %body ]");
    let _ = writeln!(out, "  %done = icmp uge i32 %i, %col_count");
    let _ = writeln!(out, "  br i1 %done, label %free_cols, label %body");
    let _ = writeln!(out, "body:");
    let _ = writeln!(out, "  %cp = getelementptr ptr, ptr %cols, i32 %i");
    let _ = writeln!(out, "  %c = load ptr, ptr %cp");
    let _ = writeln!(out, "  call void @__slime_free(ptr %c)");
    let _ = writeln!(out, "  %ni = add i32 %i, 1");
    let _ = writeln!(out, "  br label %loop");
    let _ = writeln!(out, "free_cols:");
    let _ = writeln!(out, "  call void @__slime_free(ptr %cols)");
    let _ = writeln!(out, "  br label %free_meta");
    let _ = writeln!(out, "free_meta:");
    let _ = writeln!(out, "  %slots_p = getelementptr %slime.Table, ptr %t, i32 0, i32 6");
    let _ = writeln!(out, "  %slots = load ptr, ptr %slots_p");
    let _ = writeln!(out, "  call void @__slime_free(ptr %slots)");
    let _ = writeln!(out, "  %d2s_p = getelementptr %slime.Table, ptr %t, i32 0, i32 7");
    let _ = writeln!(out, "  %d2s = load ptr, ptr %d2s_p");
    let _ = writeln!(out, "  call void @__slime_free(ptr %d2s)");
    let _ = writeln!(out, "  %fl_p = getelementptr %slime.Table, ptr %t, i32 0, i32 8");
    let _ = writeln!(out, "  %fl = load ptr, ptr %fl_p");
    let _ = writeln!(out, "  call void @__slime_free(ptr %fl)");
    let _ = writeln!(out, "  store %slime.Table zeroinitializer, ptr %t");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
}

pub(crate) fn emit_drop_helpers(
    out: &mut String,
    m: &Module,
    target: Target,
    tbl_ids: &[u32],
    col_ids: &[u32],
    layouts: &SoaLayouts,
) -> Result<(), CodegenError> {
    use std::collections::{BTreeMap, BTreeSet};

    struct DropEmitter<'a> {
        m: &'a Module,
        target: Target,
        layouts: &'a SoaLayouts,
        out: String,
        tmp: usize,
        lbl: usize,
        deps: BTreeSet<(bool, u32)>,
        wl_ptr: Option<&'a str>,
        scc_members: Option<&'a BTreeMap<(bool, u32), u32>>,
    }
    impl<'a> DropEmitter<'a> {
        fn nt(&mut self) -> String {
            let n = self.tmp;
            self.tmp += 1;
            format!("%d{n}")
        }
        fn nl(&mut self, p: &str) -> String {
            let n = self.lbl;
            self.lbl += 1;
            format!("{p}_{n}")
        }
        fn emit_ty(&mut self, ptr: &str, ty: &Type) {
            let fields: Vec<_> = match ty {
                Type::Table(id) => {
                    let def = &self.m.table_types[id.index()];
                    if def.buffer.is_some() && !self.m.type_needs_drop(&def.elem_ty) {
                        let data = self.nt();
                        let _ = writeln!(self.out, "  {data} = load ptr, ptr {ptr}");
                        let _ = writeln!(self.out, "  call void @__slime_free(ptr {data})");
                        let _ = writeln!(self.out, "  store %slime.Table zeroinitializer, ptr {ptr}");
                        return;
                    }
                    if self.m.type_needs_drop(&def.elem_ty) {
                        let key = (false, id.0);
                        self.deps.insert(key);
                        if let (Some(wl), Some(&member_idx)) =
                            (self.wl_ptr, self.scc_members.and_then(|s| s.get(&key)))
                        {
                            let hdr = self.nt();
                            let data = self.nt();
                            let nonnull = self.nt();
                            let live = if def.buffer.is_some() {
                                let _ = writeln!(self.out, "  {hdr} = load %slime.Table, ptr {ptr}");
                                let _ = writeln!(self.out, "  store %slime.Table zeroinitializer, ptr {ptr}");
                                let _ = writeln!(self.out, "  {data} = extractvalue %slime.Table {hdr}, 0");
                                let _ = writeln!(self.out, "  {nonnull} = icmp ne ptr {data}, null");
                                nonnull
                            } else {
                                let slots = self.nt();
                                let d_nn = self.nt();
                                let s_nn = self.nt();
                                let _ = writeln!(self.out, "  {hdr} = load %slime.Table, ptr {ptr}");
                                let _ = writeln!(self.out, "  store %slime.Table zeroinitializer, ptr {ptr}");
                                let _ = writeln!(self.out, "  {data} = extractvalue %slime.Table {hdr}, 0");
                                let _ = writeln!(self.out, "  {slots} = extractvalue %slime.Table {hdr}, 6");
                                let _ = writeln!(self.out, "  {d_nn} = icmp ne ptr {data}, null");
                                let _ = writeln!(self.out, "  {s_nn} = icmp ne ptr {slots}, null");
                                let _ = writeln!(self.out, "  {nonnull} = or i1 {d_nn}, {s_nn}");
                                nonnull
                            };
                            let push_lbl = self.nl("drop_push");
                            let skip_lbl = self.nl("drop_skip");
                            let _ = writeln!(self.out, "  br i1 {live}, label %{push_lbl}, label %{skip_lbl}");
                            let _ = writeln!(self.out, "{push_lbl}:");
                            let _ = writeln!(
                                self.out,
                                "  call void @__slime_drop_wl_push(ptr {wl}, i32 {member_idx}, %slime.Table {hdr})"
                            );
                            let _ = writeln!(self.out, "  br label %{skip_lbl}\n{skip_lbl}:");
                            return;
                        }
                        let _ = writeln!(self.out, "  call void @__slime_drop_tbl_{}(ptr {ptr})", id.0);
                        return;
                    }
                    let cols = table_storage_cols(self.m, id.0, &def.elem_ty, self.target, self.layouts).len();
                    let _ = writeln!(self.out, "  call void @__slime_tbl_drop(ptr {ptr}, i32 {cols})");
                    return;
                }
                Type::Columns(id) => {
                    let elem_ty = &self.m.table_types[id.index()].elem_ty;
                    if self.m.type_needs_drop(elem_ty) {
                        let key = (true, id.0);
                        self.deps.insert(key);
                        if let (Some(wl), Some(&member_idx)) =
                            (self.wl_ptr, self.scc_members.and_then(|s| s.get(&key)))
                        {
                            let chdr = self.nt();
                            let c0 = self.nt();
                            let c1 = self.nt();
                            let c2 = self.nt();
                            let nonnull = self.nt();
                            let h0 = self.nt();
                            let h1 = self.nt();
                            let h2 = self.nt();
                            let push_lbl = self.nl("drop_push");
                            let skip_lbl = self.nl("drop_skip");
                            let _ = writeln!(self.out, "  {chdr} = load %slime.Columns, ptr {ptr}");
                            let _ = writeln!(self.out, "  store %slime.Columns zeroinitializer, ptr {ptr}");
                            let _ = writeln!(self.out, "  {c0} = extractvalue %slime.Columns {chdr}, 0");
                            let _ = writeln!(self.out, "  {nonnull} = icmp ne ptr {c0}, null");
                            let _ = writeln!(self.out, "  br i1 {nonnull}, label %{push_lbl}, label %{skip_lbl}");
                            let _ = writeln!(self.out, "{push_lbl}:");
                            let _ = writeln!(self.out, "  {c1} = extractvalue %slime.Columns {chdr}, 1");
                            let _ = writeln!(self.out, "  {c2} = extractvalue %slime.Columns {chdr}, 2");
                            let _ = writeln!(self.out, "  {h0} = insertvalue %slime.Table zeroinitializer, ptr {c0}, 0");
                            let _ = writeln!(self.out, "  {h1} = insertvalue %slime.Table {h0}, i32 {c1}, 1");
                            let _ = writeln!(self.out, "  {h2} = insertvalue %slime.Table {h1}, i32 {c2}, 2");
                            let _ = writeln!(
                                self.out,
                                "  call void @__slime_drop_wl_push(ptr {wl}, i32 {member_idx}, %slime.Table {h2})"
                            );
                            let _ = writeln!(self.out, "  br label %{skip_lbl}\n{skip_lbl}:");
                            return;
                        }
                        let _ = writeln!(self.out, "  call void @__slime_drop_col_{}(ptr {ptr})", id.0);
                        return;
                    }
                    let cols = self.layouts.columns(self.m, id.0, self.target).len();
                    let _ = writeln!(self.out, "  call void @__slime_col_drop(ptr {ptr}, i32 {cols})");
                    return;
                }
                Type::Array(elem, count) => {
                    if *count == 0 || !self.m.type_needs_drop(elem) {
                        return;
                    }
                    let init = self.nl("drop_init");
                    let body = self.nl("drop_elem");
                    let latch = self.nl("drop_latch");
                    let done = self.nl("drop_done");
                    let idx = self.nt();
                    let next = self.nt();
                    let child = self.nt();
                    let more = self.nt();
                    let layout = llvm_type(self.m, ty);
                    let _ = writeln!(self.out, "  br label %{init}\n{init}:\n  br label %{body}\n{body}:");
                    let _ = writeln!(self.out, "  {idx} = phi i32 [0, %{init}], [{next}, %{latch}]");
                    let _ = writeln!(self.out, "  {child} = getelementptr {layout}, ptr {ptr}, i32 0, i32 {idx}");
                    self.emit_ty(&child, elem);
                    let _ = writeln!(self.out, "  br label %{latch}\n{latch}:");
                    let _ = writeln!(self.out, "  {next} = add i32 {idx}, 1");
                    let _ = writeln!(self.out, "  {more} = icmp ult i32 {next}, {count}");
                    let _ = writeln!(self.out, "  br i1 {more}, label %{body}, label %{done}\n{done}:");
                    return;
                }
                Type::Enum(id) => {
                    let variants = &self.m.enums[id.index()].variants;
                    let invalid = self.nl("drop_inv");
                    let done = self.nl("drop_done");
                    let tag = self.nt();
                    let _ = writeln!(self.out, "  {tag} = load i32, ptr {ptr}");
                    let _ = writeln!(self.out, "  switch i32 {tag}, label %{invalid} [");
                    let mut arms = Vec::new();
                    for (i, v) in variants.iter().enumerate() {
                        let lbl = if v.payload.iter().any(|t| self.m.type_needs_drop(t)) {
                            let lbl = self.nl("drop_var");
                            arms.push((lbl.clone(), &v.payload));
                            lbl
                        } else {
                            done.clone()
                        };
                        let _ = writeln!(self.out, "    i32 {i}, label %{lbl}");
                    }
                    let _ = writeln!(self.out, "  ]\n{invalid}:");
                    let _ = writeln!(self.out, "  call void @__slime_trap(i32 {})\n  unreachable", TrapCode::InvalidEnumTag as u32);
                    for (lbl, payload_tys) in arms {
                        let payload = self.nt();
                        let _ = writeln!(self.out, "{lbl}:");
                        let _ = writeln!(self.out, "  {payload} = getelementptr %enum.E{}, ptr {ptr}, i32 0, i32 1", id.0);
                        let mut off = 0u32;
                        for fty in payload_tys {
                            let (sz, al) = llvm_type_size_align(self.m, fty, self.target);
                            if sz == 0 {
                                continue;
                            }
                            off = align_up(off, al);
                            if self.m.type_needs_drop(fty) {
                                let child = self.nt();
                                let _ = writeln!(self.out, "  {child} = getelementptr i8, ptr {payload}, i32 {off}");
                                self.emit_ty(&child, fty);
                            }
                            off += sz;
                        }
                        let _ = writeln!(self.out, "  br label %{done}");
                    }
                    let _ = writeln!(self.out, "{done}:");
                    return;
                }
                Type::Struct(id) => self.m.structs[id.index()].fields.iter().map(|f| &f.ty).collect(),
                Type::Tuple(elems) => elems.iter().collect(),
                _ => return,
            };
            let layout = llvm_type(self.m, ty);
            for (idx, field) in fields.into_iter().enumerate() {
                if self.m.type_needs_drop(field) {
                    let child = self.nt();
                    let _ = writeln!(self.out, "  {child} = getelementptr {layout}, ptr {ptr}, i32 0, i32 {idx}");
                    self.emit_ty(&child, field);
                }
            }
        }
    }

    // Pass 1: discover all reachable drop helpers and build their dependency graph.
    let mut graph: BTreeMap<(bool, u32), BTreeSet<(bool, u32)>> = BTreeMap::new();
    let mut nonrec_ir: BTreeMap<(bool, u32), String> = BTreeMap::new();
    let mut worklist = Vec::new();
    for &id in tbl_ids {
        if m.type_needs_drop(&m.table_types[id as usize].elem_ty) {
            worklist.push((false, id));
        }
    }
    for &id in col_ids {
        if m.type_needs_drop(&m.table_types[id as usize].elem_ty) {
            worklist.push((true, id));
        }
    }
    while let Some(key @ (is_col, id)) = worklist.pop() {
        if graph.contains_key(&key) {
            continue;
        }
        let def = &m.table_types[id as usize];
        let elem_ty = def.elem_ty.clone();
        let row_lty = llvm_type(m, &elem_ty);
        let prefix = if is_col { "col" } else { "tbl" };
        let mut de = DropEmitter {
            m,
            target,
            layouts,
            out: String::new(),
            tmp: 0,
            lbl: 0,
            deps: BTreeSet::new(),
            wl_ptr: None,
            scc_members: None,
        };
        let _ = writeln!(de.out, "define internal void @__slime_drop_elem_{prefix}_{id}(ptr %row) nounwind #0 {{");
        let _ = writeln!(de.out, "entry:");
        de.emit_ty("%row", &elem_ty);
        let _ = writeln!(de.out, "  ret void\n}}");

        let hdr_ty = if is_col { "%slime.Columns" } else { "%slime.Table" };
        let cols = if is_col {
            layouts.columns(m, id, target).len()
        } else {
            table_storage_cols(m, id, &elem_ty, target, layouts).len()
        };
        let _ = writeln!(de.out, "define internal void @__slime_drop_{prefix}_{id}(ptr %t) nounwind #0 {{");
        let _ = writeln!(de.out, "entry:");
        let _ = writeln!(de.out, "  %row_buf = alloca {row_lty}");
        let _ = writeln!(de.out, "  %len_p = getelementptr {hdr_ty}, ptr %t, i32 0, i32 1");
        let _ = writeln!(de.out, "  %len = load i32, ptr %len_p");
        let _ = writeln!(de.out, "  br label %chk\nchk:");
        let _ = writeln!(de.out, "  %idx = phi i32 [ 0, %entry ], [ %next, %latch ]");
        let _ = writeln!(de.out, "  %more = icmp ult i32 %idx, %len");
        let _ = writeln!(de.out, "  br i1 %more, label %body, label %done\nbody:");
        let _ = writeln!(de.out, "  %rv = call {row_lty} @__slime_{prefix}{id}_read_at(ptr %t, i32 %idx)");
        let _ = writeln!(de.out, "  store {row_lty} %rv, ptr %row_buf");
        let _ = writeln!(de.out, "  call void @__slime_drop_elem_{prefix}_{id}(ptr %row_buf)");
        let _ = writeln!(de.out, "  br label %latch\nlatch:");
        let _ = writeln!(de.out, "  %next = add i32 %idx, 1");
        let _ = writeln!(de.out, "  br label %chk\ndone:");
        if !is_col && def.buffer.is_some() {
            let _ = writeln!(de.out, "  %data = load ptr, ptr %t");
            let _ = writeln!(de.out, "  call void @__slime_free(ptr %data)");
            let _ = writeln!(de.out, "  store %slime.Table zeroinitializer, ptr %t");
        } else if is_col {
            let _ = writeln!(de.out, "  call void @__slime_col_drop(ptr %t, i32 {cols})");
        } else {
            let _ = writeln!(de.out, "  call void @__slime_tbl_drop(ptr %t, i32 {cols})");
        }
        let _ = writeln!(de.out, "  ret void\n}}");
        for &dep in &de.deps {
            if !graph.contains_key(&dep) {
                worklist.push(dep);
            }
        }
        graph.insert(key, de.deps);
        nonrec_ir.insert(key, de.out);
    }

    // Pass 2: find strongly connected components (Tarjan) so any direct or
    // mutual recursion uses an explicit heap worklist instead of C stack frames.
    struct Tarjan<'a> {
        graph: &'a BTreeMap<(bool, u32), BTreeSet<(bool, u32)>>,
        next_idx: usize,
        index: BTreeMap<(bool, u32), usize>,
        low: BTreeMap<(bool, u32), usize>,
        stack: Vec<(bool, u32)>,
        on_stack: BTreeSet<(bool, u32)>,
        sccs: Vec<Vec<(bool, u32)>>,
    }
    impl Tarjan<'_> {
        fn visit(&mut self, v: (bool, u32)) {
            let vi = self.next_idx;
            self.next_idx += 1;
            self.index.insert(v, vi);
            self.low.insert(v, vi);
            self.stack.push(v);
            self.on_stack.insert(v);
            if let Some(deps) = self.graph.get(&v) {
                for &w in deps {
                    if !self.index.contains_key(&w) {
                        self.visit(w);
                        let wl = self.low[&w];
                        if wl < self.low[&v] {
                            self.low.insert(v, wl);
                        }
                    } else if self.on_stack.contains(&w) {
                        let wi = self.index[&w];
                        if wi < self.low[&v] {
                            self.low.insert(v, wi);
                        }
                    }
                }
            }
            if self.low[&v] == vi {
                let mut comp = Vec::new();
                while let Some(w) = self.stack.pop() {
                    self.on_stack.remove(&w);
                    comp.push(w);
                    if w == v {
                        break;
                    }
                }
                comp.sort_unstable();
                self.sccs.push(comp);
            }
        }
    }
    let mut tarjan = Tarjan {
        graph: &graph,
        next_idx: 0,
        index: BTreeMap::new(),
        low: BTreeMap::new(),
        stack: Vec::new(),
        on_stack: BTreeSet::new(),
        sccs: Vec::new(),
    };
    for &node in graph.keys() {
        if !tarjan.index.contains_key(&node) {
            tarjan.visit(node);
        }
    }
    let mut recursive_sccs: Vec<Vec<(bool, u32)>> = Vec::new();
    let mut recursive_nodes: BTreeSet<(bool, u32)> = BTreeSet::new();
    for comp in tarjan.sccs {
        let is_rec = comp.len() > 1
            || graph.get(&comp[0]).is_some_and(|deps| deps.contains(&comp[0]));
        if is_rec {
            recursive_nodes.extend(comp.iter().copied());
            recursive_sccs.push(comp);
        }
    }

    // Emit non-recursive drop helpers unchanged (zero overhead / zero size delta).
    for (key, ir) in nonrec_ir {
        if !recursive_nodes.contains(&key) {
            out.push_str(&ir);
        }
    }
    if recursive_sccs.is_empty() {
        return Ok(());
    }

    // Shared worklist helpers for recursive drop SCCs (uses __slime_alloc /
    // __slime_memcpy / __slime_free so freestanding wasm32 stays libc-free).
    let _ = writeln!(out, "%slime.DropNode = type {{ i32, %slime.Table }}");
    let _ = writeln!(out, "%slime.DropWl = type {{ ptr, i64, i64 }}");
    let _ = writeln!(
        out,
        "define internal void @__slime_drop_wl_push(ptr %wl, i32 %kind, %slime.Table %hdr) nounwind #0 {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %len_p = getelementptr %slime.DropWl, ptr %wl, i32 0, i32 1");
    let _ = writeln!(out, "  %cap_p = getelementptr %slime.DropWl, ptr %wl, i32 0, i32 2");
    let _ = writeln!(out, "  %len = load i64, ptr %len_p");
    let _ = writeln!(out, "  %cap = load i64, ptr %cap_p");
    let _ = writeln!(out, "  %full = icmp uge i64 %len, %cap");
    let _ = writeln!(out, "  br i1 %full, label %grow, label %put");
    let _ = writeln!(out, "grow:");
    let _ = writeln!(out, "  %is_z = icmp eq i64 %cap, 0");
    let _ = writeln!(out, "  %dbl = shl i64 %cap, 1");
    let _ = writeln!(out, "  %ncap = select i1 %is_z, i64 16, i64 %dbl");
    let _ = writeln!(out, "  %sp = getelementptr %slime.DropNode, ptr null, i32 1");
    let _ = writeln!(out, "  %stride = ptrtoint ptr %sp to i64");
    let _ = writeln!(out, "  %nbytes = mul i64 %ncap, %stride");
    let _ = writeln!(out, "  %nbuf = call ptr @__slime_alloc(i64 %nbytes)");
    let _ = writeln!(out, "  %obuf = load ptr, ptr %wl");
    let _ = writeln!(out, "  br i1 %is_z, label %skip_cp, label %do_cp");
    let _ = writeln!(out, "do_cp:");
    let _ = writeln!(out, "  %obytes = mul i64 %len, %stride");
    let _ = writeln!(out, "  call void @__slime_memcpy(ptr %nbuf, ptr %obuf, i64 %obytes) nobuiltin");
    let _ = writeln!(out, "  call void @__slime_free(ptr %obuf)");
    let _ = writeln!(out, "  br label %skip_cp");
    let _ = writeln!(out, "skip_cp:");
    let _ = writeln!(out, "  store ptr %nbuf, ptr %wl");
    let _ = writeln!(out, "  store i64 %ncap, ptr %cap_p");
    let _ = writeln!(out, "  br label %put");
    let _ = writeln!(out, "put:");
    let _ = writeln!(out, "  %buf = load ptr, ptr %wl");
    let _ = writeln!(out, "  %slot = getelementptr %slime.DropNode, ptr %buf, i64 %len");
    let _ = writeln!(out, "  %kp = getelementptr %slime.DropNode, ptr %slot, i32 0, i32 0");
    let _ = writeln!(out, "  %hp = getelementptr %slime.DropNode, ptr %slot, i32 0, i32 1");
    let _ = writeln!(out, "  store i32 %kind, ptr %kp");
    let _ = writeln!(out, "  store %slime.Table %hdr, ptr %hp");
    let _ = writeln!(out, "  %nlen = add i64 %len, 1");
    let _ = writeln!(out, "  store i64 %nlen, ptr %len_p");
    let _ = writeln!(out, "  ret void\n}}");

    for (scc_id, comp) in recursive_sccs.iter().enumerate() {
        let member_map: BTreeMap<(bool, u32), u32> = comp
            .iter()
            .enumerate()
            .map(|(i, &k)| (k, i as u32))
            .collect();

        // Emit per-member element-drop helpers that queue SCC children onto %wl.
        for (m_idx, &(_is_col, id)) in comp.iter().enumerate() {
            let elem_ty = m.table_types[id as usize].elem_ty.clone();
            let mut de = DropEmitter {
                m,
                target,
                layouts,
                out: String::new(),
                tmp: 0,
                lbl: 0,
                deps: BTreeSet::new(),
                wl_ptr: Some("%wl"),
                scc_members: Some(&member_map),
            };
            let _ = writeln!(
                de.out,
                "define internal void @__slime_drop_elem_scc_{scc_id}_{m_idx}(ptr %row, ptr %wl) nounwind #0 {{"
            );
            let _ = writeln!(de.out, "entry:");
            de.emit_ty("%row", &elem_ty);
            let _ = writeln!(de.out, "  ret void\n}}");
            out.push_str(&de.out);
        }

        // Emit the iterative drain loop for this SCC (O(1) C stack frames).
        let has_cols = comp.iter().any(|&(is_col, _)| is_col);
        let _ = writeln!(
            out,
            "define internal void @__slime_drop_drain_scc_{scc_id}(ptr %wl, i32 %init_kind, %slime.Table %init_hdr) nounwind #0 {{"
        );
        let _ = writeln!(out, "entry:");
        let _ = writeln!(out, "  %cur_t = alloca %slime.Table");
        if has_cols {
            let _ = writeln!(out, "  %cur_c = alloca %slime.Columns");
        }
        for (m_idx, &(_, id)) in comp.iter().enumerate() {
            let row_lty = llvm_type(m, &m.table_types[id as usize].elem_ty);
            let _ = writeln!(out, "  %rb_{m_idx} = alloca {row_lty}");
        }
        let _ = writeln!(out, "  br label %dispatch");
        let _ = writeln!(out, "dispatch:");
        let _ = writeln!(out, "  %kind = phi i32 [ %init_kind, %entry ], [ %nk, %pop ]");
        let _ = writeln!(out, "  %hdr = phi %slime.Table [ %init_hdr, %entry ], [ %nh, %pop ]");
        let _ = writeln!(out, "  switch i32 %kind, label %next [");
        for m_idx in 0..comp.len() {
            let _ = writeln!(out, "    i32 {m_idx}, label %m_{m_idx}");
        }
        let _ = writeln!(out, "  ]");
        for (m_idx, &(is_col, id)) in comp.iter().enumerate() {
            let def = &m.table_types[id as usize];
            let elem_ty = &def.elem_ty;
            let row_lty = llvm_type(m, elem_ty);
            let prefix = if is_col { "col" } else { "tbl" };
            let cols = if is_col {
                layouts.columns(m, id, target).len()
            } else {
                table_storage_cols(m, id, elem_ty, target, layouts).len()
            };
            let _ = writeln!(out, "m_{m_idx}:");
            let hdr_ptr = if is_col {
                let _ = writeln!(out, "  %c0_{m_idx} = extractvalue %slime.Table %hdr, 0");
                let _ = writeln!(out, "  %c1_{m_idx} = extractvalue %slime.Table %hdr, 1");
                let _ = writeln!(out, "  %c2_{m_idx} = extractvalue %slime.Table %hdr, 2");
                let _ = writeln!(out, "  %ca_{m_idx} = insertvalue %slime.Columns undef, ptr %c0_{m_idx}, 0");
                let _ = writeln!(out, "  %cb_{m_idx} = insertvalue %slime.Columns %ca_{m_idx}, i32 %c1_{m_idx}, 1");
                let _ = writeln!(out, "  %cc_{m_idx} = insertvalue %slime.Columns %cb_{m_idx}, i32 %c2_{m_idx}, 2");
                let _ = writeln!(out, "  store %slime.Columns %cc_{m_idx}, ptr %cur_c");
                "%cur_c"
            } else {
                let _ = writeln!(out, "  store %slime.Table %hdr, ptr %cur_t");
                "%cur_t"
            };
            let hdr_ty = if is_col { "%slime.Columns" } else { "%slime.Table" };
            let _ = writeln!(out, "  %lp_{m_idx} = getelementptr {hdr_ty}, ptr {hdr_ptr}, i32 0, i32 1");
            let _ = writeln!(out, "  %len_{m_idx} = load i32, ptr %lp_{m_idx}");
            let _ = writeln!(out, "  br label %chk_{m_idx}");
            let _ = writeln!(out, "chk_{m_idx}:");
            let _ = writeln!(out, "  %idx_{m_idx} = phi i32 [ 0, %m_{m_idx} ], [ %ni_{m_idx}, %latch_{m_idx} ]");
            let _ = writeln!(out, "  %more_{m_idx} = icmp ult i32 %idx_{m_idx}, %len_{m_idx}");
            let _ = writeln!(out, "  br i1 %more_{m_idx}, label %body_{m_idx}, label %done_{m_idx}");
            let _ = writeln!(out, "body_{m_idx}:");
            let _ = writeln!(out, "  %rv_{m_idx} = call {row_lty} @__slime_{prefix}{id}_read_at(ptr {hdr_ptr}, i32 %idx_{m_idx})");
            let _ = writeln!(out, "  store {row_lty} %rv_{m_idx}, ptr %rb_{m_idx}");
            let _ = writeln!(out, "  call void @__slime_drop_elem_scc_{scc_id}_{m_idx}(ptr %rb_{m_idx}, ptr %wl)");
            let _ = writeln!(out, "  br label %latch_{m_idx}");
            let _ = writeln!(out, "latch_{m_idx}:");
            let _ = writeln!(out, "  %ni_{m_idx} = add i32 %idx_{m_idx}, 1");
            let _ = writeln!(out, "  br label %chk_{m_idx}");
            let _ = writeln!(out, "done_{m_idx}:");
            if !is_col && def.buffer.is_some() {
                let _ = writeln!(out, "  %dp_{m_idx} = load ptr, ptr {hdr_ptr}");
                let _ = writeln!(out, "  call void @__slime_free(ptr %dp_{m_idx})");
            } else if is_col {
                let _ = writeln!(out, "  call void @__slime_col_drop(ptr {hdr_ptr}, i32 {cols})");
            } else {
                let _ = writeln!(out, "  call void @__slime_tbl_drop(ptr {hdr_ptr}, i32 {cols})");
            }
            let _ = writeln!(out, "  br label %next");
        }
        let _ = writeln!(out, "next:");
        let _ = writeln!(out, "  %wlp = getelementptr %slime.DropWl, ptr %wl, i32 0, i32 1");
        let _ = writeln!(out, "  %wlen = load i64, ptr %wlp");
        let _ = writeln!(out, "  %empty = icmp eq i64 %wlen, 0");
        let _ = writeln!(out, "  br i1 %empty, label %exit, label %pop");
        let _ = writeln!(out, "pop:");
        let _ = writeln!(out, "  %nwlen = sub i64 %wlen, 1");
        let _ = writeln!(out, "  store i64 %nwlen, ptr %wlp");
        let _ = writeln!(out, "  %wbuf = load ptr, ptr %wl");
        let _ = writeln!(out, "  %node = getelementptr %slime.DropNode, ptr %wbuf, i64 %nwlen");
        let _ = writeln!(out, "  %nkp = getelementptr %slime.DropNode, ptr %node, i32 0, i32 0");
        let _ = writeln!(out, "  %nhp = getelementptr %slime.DropNode, ptr %node, i32 0, i32 1");
        let _ = writeln!(out, "  %nk = load i32, ptr %nkp");
        let _ = writeln!(out, "  %nh = load %slime.Table, ptr %nhp");
        let _ = writeln!(out, "  br label %dispatch");
        let _ = writeln!(out, "exit:");
        let _ = writeln!(out, "  %fbuf = load ptr, ptr %wl");
        let _ = writeln!(out, "  call void @__slime_free(ptr %fbuf)");
        let _ = writeln!(out, "  ret void\n}}");

        // Emit public wrappers keeping the exact existing drop signatures.
        for (m_idx, &(is_col, id)) in comp.iter().enumerate() {
            let prefix = if is_col { "col" } else { "tbl" };
            let _ = writeln!(
                out,
                "define internal void @__slime_drop_elem_{prefix}_{id}(ptr %row) nounwind #0 {{"
            );
            let _ = writeln!(out, "entry:");
            let _ = writeln!(out, "  %wl = alloca %slime.DropWl");
            let _ = writeln!(out, "  store %slime.DropWl zeroinitializer, ptr %wl");
            let _ = writeln!(out, "  call void @__slime_drop_elem_scc_{scc_id}_{m_idx}(ptr %row, ptr %wl)");
            let _ = writeln!(out, "  %wlp = getelementptr %slime.DropWl, ptr %wl, i32 0, i32 1");
            let _ = writeln!(out, "  %wlen = load i64, ptr %wlp");
            let _ = writeln!(out, "  %empty = icmp eq i64 %wlen, 0");
            let _ = writeln!(out, "  br i1 %empty, label %done, label %drain");
            let _ = writeln!(out, "drain:");
            let _ = writeln!(out, "  %nwlen = sub i64 %wlen, 1");
            let _ = writeln!(out, "  store i64 %nwlen, ptr %wlp");
            let _ = writeln!(out, "  %wbuf = load ptr, ptr %wl");
            let _ = writeln!(out, "  %node = getelementptr %slime.DropNode, ptr %wbuf, i64 %nwlen");
            let _ = writeln!(out, "  %nkp = getelementptr %slime.DropNode, ptr %node, i32 0, i32 0");
            let _ = writeln!(out, "  %nhp = getelementptr %slime.DropNode, ptr %node, i32 0, i32 1");
            let _ = writeln!(out, "  %nk = load i32, ptr %nkp");
            let _ = writeln!(out, "  %nh = load %slime.Table, ptr %nhp");
            let _ = writeln!(out, "  call void @__slime_drop_drain_scc_{scc_id}(ptr %wl, i32 %nk, %slime.Table %nh)");
            let _ = writeln!(out, "  br label %done");
            let _ = writeln!(out, "done:");
            let _ = writeln!(out, "  ret void\n}}");

            let _ = writeln!(
                out,
                "define internal void @__slime_drop_{prefix}_{id}(ptr %t) nounwind #0 {{"
            );
            let _ = writeln!(out, "entry:");
            let _ = writeln!(out, "  %wl = alloca %slime.DropWl");
            let _ = writeln!(out, "  store %slime.DropWl zeroinitializer, ptr %wl");
            if is_col {
                let _ = writeln!(out, "  %chdr = load %slime.Columns, ptr %t");
                let _ = writeln!(out, "  store %slime.Columns zeroinitializer, ptr %t");
                let _ = writeln!(out, "  %c0 = extractvalue %slime.Columns %chdr, 0");
                let _ = writeln!(out, "  %c1 = extractvalue %slime.Columns %chdr, 1");
                let _ = writeln!(out, "  %c2 = extractvalue %slime.Columns %chdr, 2");
                let _ = writeln!(out, "  %h0 = insertvalue %slime.Table zeroinitializer, ptr %c0, 0");
                let _ = writeln!(out, "  %h1 = insertvalue %slime.Table %h0, i32 %c1, 1");
                let _ = writeln!(out, "  %h2 = insertvalue %slime.Table %h1, i32 %c2, 2");
                let _ = writeln!(out, "  call void @__slime_drop_drain_scc_{scc_id}(ptr %wl, i32 {m_idx}, %slime.Table %h2)");
            } else {
                let _ = writeln!(out, "  %hdr = load %slime.Table, ptr %t");
                let _ = writeln!(out, "  store %slime.Table zeroinitializer, ptr %t");
                let _ = writeln!(out, "  call void @__slime_drop_drain_scc_{scc_id}(ptr %wl, i32 {m_idx}, %slime.Table %hdr)");
            }
            let _ = writeln!(out, "  ret void\n}}");
        }
    }
    Ok(())
}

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
        buffer::emit(out, m, etid, target, m.buffer_narrow_shape(slime_mir::ElemTypeId(etid)).as_ref());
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
        "define internal %slime.Table @__slime_tbl{}_new(i32 %tid, i32 %cap0) nounwind #0 {{",
        etid
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %is_z = icmp eq i32 %cap0, 0");
    let _ = writeln!(out, "  %cap = select i1 %is_z, i32 4, i32 %cap0");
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
    let _ = writeln!(out, "  %d2s = call ptr @__slime_alloc(i64 %db)");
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
    let _ = writeln!(out, "  %ndb = mul i64 %ncap64, 4");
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
    let _ = writeln!(out, "  %ndb = mul i64 %ncap64, 4");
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
    let _ = writeln!(out, "  call void @__slime_free(ptr %old_d2s)");
    let _ = writeln!(out, "  store ptr %new_d2s, ptr %d2s_p{hdr_tbaa}");
    let _ = writeln!(out, "  store i32 %needed, ptr %cap_p{hdr_tbaa}");
    let _ = writeln!(out, "  br label %ok");
    let _ = writeln!(out, "ok:");
    let _ = writeln!(out, "  ret i1 true");
    let _ = writeln!(out, "fail:");
    let _ = writeln!(out, "  ret i1 false");
    let _ = writeln!(out, "}}");

    // 3. grow_slots(ptr %t) — atomic two-phase allocation of slots and free list.
    let _ = writeln!(
        out,
        "define internal void @__slime_tbl{}_grow_slots(ptr %t) nounwind #0 {{",
        etid
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %scap_p = getelementptr %slime.Table, ptr %t, i32 0, i32 5");
    let _ = writeln!(out, "  %scap = load i32, ptr %scap_p");
    let _ = writeln!(out, "  %sc_res = call {{ i32, i1 }} @llvm.umul.with.overflow.i32(i32 %scap, i32 2)");
    let _ = writeln!(out, "  %nscap = extractvalue {{ i32, i1 }} %sc_res, 0");
    let _ = writeln!(out, "  %sc_ovf = extractvalue {{ i32, i1 }} %sc_res, 1");
    let _ = writeln!(out, "  br i1 %sc_ovf, label %gs_oom, label %gs_ok");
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
    let _ = writeln!(out, "  %ncap = extractvalue {{ i32, i1 }} %nc_res, 0");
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
    let _ = writeln!(out, "  call void @__slime_tbl{}_grow_slots(ptr %t)", etid);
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
    let _ = writeln!(out, "  br i1 %need_g, label %grow, label %done");
    let _ = writeln!(out, "grow:");
    let _ = writeln!(out, "  call void @__slime_tbl{}_grow(ptr %t, i32 %needed)", etid);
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
