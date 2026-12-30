use super::super::*;
use super::tables::table_storage_cols;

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

