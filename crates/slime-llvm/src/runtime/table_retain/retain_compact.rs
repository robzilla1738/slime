//! Compaction after the first hole. Both loops have the same cursor and
//! commit point. Only the no-drop, projected predicate path can use selects.
use super::*;

// Read row, write row, free queue tail, free queue length.
type Cursor = [String; 4];

pub(crate) struct Compaction<'a> {
    pub row: &'a RowLayout<'a>,
    pub meta: &'a TableMeta<'a>,
    pub callback: &'a str,
    pub id_source: Option<&'a str>,
    pub args: &'a [String],
    pub drop_ty: Option<&'a Type>,
}

impl Compaction<'_> {
    fn move_row(
        &self,
        em: &mut FnEmitter<'_>,
        r: &str,
        w: &str,
        loaded: &[String],
    ) -> (String, String) {
        emit_store_compacted_row(em, self.row, w, loaded);
        let src = em.next_tmp();
        let id = em.next_tmp();
        let dst = em.next_tmp();
        let slot = em.next_tmp();
        let read = row_index(em, r);
        let write = row_index(em, w);
        let _ = writeln!(
            em.out,
            "  {src} = getelementptr inbounds i32, ptr {}, {read}",
            self.meta.d2s
        );
        let _ = writeln!(em.out, "  {id} = load i32, ptr {src}");
        let _ = writeln!(
            em.out,
            "  {dst} = getelementptr inbounds i32, ptr {}, {write}",
            self.meta.d2s
        );
        let _ = writeln!(em.out, "  store i32 {id}, ptr {dst}");
        let _ = writeln!(
            em.out,
            "  {slot} = getelementptr inbounds %slime.Slot, ptr {}, i32 {id}",
            self.meta.slots
        );
        (id, slot)
    }

    pub(crate) fn scalar(
        &self,
        em: &mut FnEmitter<'_>,
        cursor: &Cursor,
        next: &Cursor,
        latch: &str,
        tail_update: TailUpdate,
    ) {
        let [r, w, tail, len] = cursor;
        let [nr, nw, nt, nl] = next;
        let live = em.next_lbl("ret_cmp_keep");
        let dead = em.next_lbl("ret_cmp_drop");
        let retired = em.next_lbl("ret_cmp_djoin");
        let loaded = emit_load_row_to_buf(em, self.row, r);
        let keep = emit_callback_call(em, self.callback, self.row.row_buf, self.args, self.id_source, r);
        let _ = writeln!(em.out, "  br i1 {keep}, label %{live}, label %{dead}");
        let _ = writeln!(em.out, "{live}:");
        let (_, slot) = self.move_row(em, r, w, &loaded);
        let dense = em.next_tmp();
        let inc = em.next_tmp();
        let _ = writeln!(
            em.out,
            "  {dense} = getelementptr inbounds %slime.Slot, ptr {slot}, i32 0, i32 1"
        );
        let _ = writeln!(em.out, "  store i32 {w}, ptr {dense}");
        let _ = writeln!(em.out, "  {inc} = add i32 {w}, 1");
        let _ = writeln!(em.out, "  br label %{latch}");
        let _ = writeln!(em.out, "{dead}:");
        if let Some(ty) = self.drop_ty {
            em.emit_table_drops(self.row.row_buf, ty);
        }
        let t = em.next_tmp();
        let f = em.next_tmp();
        emit_inline_retire_named(em, self.meta, r, tail, len, &retired, &t, &f, tail_update);
        let _ = writeln!(em.out, "  br label %{latch}");
        let _ = writeln!(em.out, "{latch}:");
        let _ = writeln!(
            em.out,
            "  {nw} = phi i32 [ {inc}, %{live} ], [ {w}, %{retired} ]"
        );
        let _ = writeln!(
            em.out,
            "  {nt} = phi i32 [ {tail}, %{live} ], [ {t}, %{retired} ]"
        );
        let _ = writeln!(
            em.out,
            "  {nl} = phi i32 [ {len}, %{live} ], [ {f}, %{retired} ]"
        );
        let _ = writeln!(em.out, "  {nr} = add i32 {r}, 1");
    }

    fn select(&self, em: &mut FnEmitter<'_>, cursor: &Cursor, next: &Cursor) {
        debug_assert!(self.drop_ty.is_none());
        let [r, w, tail, len] = cursor;
        let [nr, nw, nt, nl] = next;
        let loaded = emit_load_row_to_buf(em, self.row, r);
        let keep = emit_callback_call(em, self.callback, self.row.row_buf, self.args, self.id_source, r);
        // w < r leaves a private hole. A rejected value there is overwritten
        // by the next survivor or lies beyond the new logical length.
        let (id, slot) = self.move_row(em, r, w, &loaded);
        let dense = em.next_tmp();
        let flags = em.next_tmp();
        let pos = em.next_tmp();
        let generation = em.next_tmp();
        let exhausted = em.next_tmp();
        let skip = em.next_tmp();
        let push = em.next_tmp();
        let inc = em.next_tmp();
        let dead = em.next_tmp();
        let state = em.next_tmp();
        let updated = em.next_tmp();
        let accepted = em.next_tmp();
        let dst = em.next_tmp();
        let end = em.next_tmp();
        let wrap = em.next_tmp();
        let _ = writeln!(
            em.out,
            "  {dense} = getelementptr inbounds %slime.Slot, ptr {slot}, i32 0, i32 1"
        );
        let _ = writeln!(
            em.out,
            "  {flags} = getelementptr inbounds %slime.Slot, ptr {slot}, i32 0, i32 2"
        );
        let _ = writeln!(em.out, "  {pos} = select i1 {keep}, i32 {w}, i32 {r}");
        let _ = writeln!(em.out, "  store i32 {pos}, ptr {dense}");
        let _ = writeln!(em.out, "  {generation} = load i32, ptr {slot}");
        let _ = writeln!(em.out, "  {exhausted} = icmp eq i32 {generation}, -1");
        let _ = writeln!(em.out, "  {skip} = or i1 {keep}, {exhausted}");
        let _ = writeln!(em.out, "  {push} = xor i1 {skip}, true");
        let _ = writeln!(em.out, "  {inc} = zext i1 {push} to i32");
        let _ = writeln!(em.out, "  {dead} = select i1 {exhausted}, i32 2, i32 0");
        let _ = writeln!(em.out, "  {state} = select i1 {keep}, i32 1, i32 {dead}");
        let _ = writeln!(em.out, "  {updated} = add i32 {generation}, {inc}");
        let _ = writeln!(em.out, "  store i32 {updated}, ptr {slot}");
        let _ = writeln!(em.out, "  store i32 {state}, ptr {flags}");
        // A live input always implies at least one unused queue cell.
        // Only a reusable dead slot advances the queue, including at wrap.
        let _ = writeln!(
            em.out,
            "  {dst} = getelementptr inbounds i32, ptr {}, i32 {tail}",
            self.meta.fl
        );
        let _ = writeln!(em.out, "  store i32 {id}, ptr {dst}");
        let _ = writeln!(em.out, "  {end} = add i32 {tail}, {inc}");
        let _ = writeln!(em.out, "  {wrap} = icmp eq i32 {end}, {}", self.meta.scap);
        let _ = writeln!(em.out, "  {nt} = select i1 {wrap}, i32 0, i32 {end}");
        let _ = writeln!(em.out, "  {nl} = add i32 {len}, {inc}");
        let _ = writeln!(em.out, "  {accepted} = zext i1 {keep} to i32");
        let _ = writeln!(em.out, "  {nw} = add i32 {w}, {accepted}");
        let _ = writeln!(em.out, "  {nr} = add i32 {r}, 1");
    }

    pub(crate) fn adaptive(
        &self,
        em: &mut FnEmitter<'_>,
        start: &Cursor,
        next: &Cursor,
        latch: &str,
        len: &str,
        predicate: &retain_prefix::Predicate,
    ) {
        let sample = em.next_lbl("ret_sample");
        let choose = em.next_lbl("ret_choose");
        let scalar = em.next_lbl("ret_scalar");
        let selects = em.next_lbl("ret_select");
        let scalar_end = em.next_lbl("ret_scalar_end");
        let remaining = em.next_tmp();
        let enough = em.next_tmp();
        let span = em.next_tmp();
        let large = em.next_tmp();
        let limit = em.next_tmp();
        let _ = writeln!(em.out, "  {remaining} = sub i32 {len}, {}", start[0]);
        let _ = writeln!(em.out, "  {large} = icmp ugt i32 {remaining}, 2048");
        let _ = writeln!(
            em.out,
            "  {span} = select i1 {large}, i32 2048, i32 {remaining}"
        );
        let _ = writeln!(em.out, "  {limit} = add i32 {}, {span}", start[0]);
        let _ = writeln!(em.out, "  {enough} = icmp uge i32 {remaining}, 256");
        let _ = writeln!(em.out, "  br i1 {enough}, label %{sample}, label %{choose}");
        let _ = writeln!(em.out, "{sample}:");
        let mask = predicate.mask::<32>(em, self.row, &start[0]);
        let noisy = em.next_tmp();
        let _ = writeln!(
            em.out,
            "  {noisy} = call i1 @__slime_retain_irregular(i32 {mask})"
        );
        let select_entry = em.next_lbl("ret_select_entry");
        let _ = writeln!(
            em.out,
            "  br i1 {noisy}, label %{select_entry}, label %{choose}"
        );
        let _ = writeln!(em.out, "{choose}:");
        // Each input can enqueue at most one ID. Stop the scalar loop at
        // the physical end of the ring even if every row retires. Live
        // and exhausted rows can only leave more space than anticipated.
        let space = em.next_tmp();
        let fits = em.next_tmp();
        let count = em.next_tmp();
        let bounded = em.next_tmp();
        let _ = writeln!(
            em.out,
            "  {space} = sub i32 {}, {}",
            self.meta.scap, start[2]
        );
        let _ = writeln!(em.out, "  {fits} = icmp ule i32 {span}, {space}");
        let _ = writeln!(
            em.out,
            "  {count} = select i1 {fits}, i32 {span}, i32 {space}"
        );
        // With two explicit rows per trip LLVM needs no scalar prologue.
        // Round down *after* bounding by both the input and physical ring.
        // An odd row remains for the next batch. The single-row case
        // must use the wrap-aware loop to guarantee forward progress.
        let paired = em.opts.opt_level == OptLevel::O3;
        let count = if paired {
            let even = em.next_tmp();
            let _ = writeln!(em.out, "  {even} = and i32 {count}, -2");
            even
        } else {
            count
        };
        let _ = writeln!(em.out, "  {bounded} = add i32 {}, {count}", start[0]);
        // Near the end, repeated keep decisions could leave just one
        // cell available for every batch. Use the wrap-aware loop there.
        let edge = em.next_tmp();
        let _ = writeln!(em.out, "  {edge} = icmp ult i32 {space}, 32");
        let edge = if paired {
            let single = em.next_tmp();
            let fallback = em.next_tmp();
            let _ = writeln!(em.out, "  {single} = icmp eq i32 {count}, 0");
            let _ = writeln!(em.out, "  {fallback} = or i1 {edge}, {single}");
            fallback
        } else {
            edge
        };
        let _ = writeln!(
            em.out,
            "  br i1 {edge}, label %{select_entry}, label %{scalar}"
        );
        let _ = writeln!(em.out, "{select_entry}:");
        let _ = writeln!(em.out, "  br label %{selects}");
        let mut run = |header: &str, entry: &str, back: &str, branchless: bool| {
            let _ = writeln!(em.out, "{header}:");
            let out: Cursor = std::array::from_fn(|_| em.next_tmp());
            let cursor = std::array::from_fn(|i| {
                let v = em.next_tmp();
                let _ = writeln!(
                    em.out,
                    "  {v} = phi i32 [ {}, %{entry} ], [ {}, %{back} ]",
                    start[i], out[i]
                );
                v
            });
            if branchless {
                self.select(em, &cursor, &out);
            } else {
                let cursor = if paired {
                    let mid = std::array::from_fn(|_| em.next_tmp());
                    let join = em.next_lbl("ret_pair_mid");
                    self.scalar(em, &cursor, &mid, &join, TailUpdate::Contiguous);
                    mid
                } else {
                    cursor
                };
                self.scalar(em, &cursor, &out, back, TailUpdate::Contiguous);
            }
            let limit = if branchless { &limit } else { &bounded };
            let more = em.next_tmp();
            // A positive even distance shrinks by exactly two each trip.
            let cmp = if paired && !branchless { "ne" } else { "ult" };
            let _ = writeln!(em.out, "  {more} = icmp {cmp} i32 {}, {limit}", out[0]);
            let _ = writeln!(em.out, "  br i1 {more}, label %{header}, label %{latch}");
            out
        };
        let regular = run(&scalar, &choose, &scalar_end, false);
        let mixed = run(&selects, &select_entry, &selects, true);
        let _ = writeln!(em.out, "{latch}:");
        let tail = em.next_tmp();
        for i in 0..4 {
            let _ = writeln!(
                em.out,
                "  {} = phi i32 [ {}, %{scalar_end} ], [ {}, %{selects} ]",
                if i == 2 { &tail } else { &next[i] },
                regular[i],
                mixed[i]
            );
        }
        let wrap = em.next_tmp();
        let _ = writeln!(em.out, "  {wrap} = icmp eq i32 {tail}, {}", self.meta.scap);
        let _ = writeln!(
            em.out,
            "  {} = select i1 {wrap}, i32 0, i32 {tail}",
            next[2]
        );
    }
}
