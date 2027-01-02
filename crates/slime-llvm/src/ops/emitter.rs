use super::super::*;

pub(crate) fn resolve_site_loc(
    sources: Option<&slime_diagnostics::SourceMap>,
    span: Span,
) -> (String, u32, u32, String) {
    if span.is_synthetic() {
        return (String::new(), 0, 0, String::new());
    }
    if let Some(src) = sources.and_then(|s| s.get(slime_diagnostics::FileId(span.file))) {
        let pos = src.line_col(span.start);
        let raw = src.slice(slime_diagnostics::Span::new(
            slime_diagnostics::FileId(span.file),
            span.start,
            span.end,
        ));
        let label = clean_expr_label(raw);
        let expr = if is_internal_temp_name(&label) {
            String::new()
        } else {
            label
        };
        return (src.name().to_string(), pos.line as u32, pos.column as u32, expr);
    }
    (format!("file#{}", span.file), 0, 0, String::new())
}

impl<'a> FnEmitter<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        m: &'a Module,
        f: &'a Function,
        opts: &'a CodegenOptions,
        tbaa: &'a crate::tbaa::Tbaa,
        slice_checks: &'a mut std::collections::BTreeSet<(u32, u32)>,
        pending_retain_fns: &'a mut Vec<String>,
        sroa_enum_rets: &'a std::collections::HashMap<slime_mir::FuncId, (slime_mir::EnumId, u32)>,
        layouts: &'a SoaLayouts,
        trap_table: &'a mut TrapTable,
        sources: Option<&'a slime_diagnostics::SourceMap>,
        trap_sources: Option<&'a slime_diagnostics::SourceMap>,
        trap_msgs: Option<&'a mut TrapMsgs>,
    ) -> Self {
        Self {
            worker: None,
            m,
            f,
            opts,
            tbaa,
            slice_checks,
            pending_retain_fns,
            sroa_enum_rets,
            layouts,
            trap_table,
            sources,
            trap_sources,
            trap_msgs,
            cur_span: f.span,
            saved_depth: None,
            tracked_stack_bytes: 0,
            scratch: String::new(),
            out: String::new(),
            tmp: 0,
            lbl: 0,
            alloc_locals: vec![false; f.locals.len()],
            alloc_bytes: vec![None; f.locals.len()],
            last_alloc_bytes: None,
            view_shapes: view_shapes(f, opts.target),
            direct_writes: Vec::new(),
            borrow_writes: Vec::new(),
            borrow_shapes: Default::default(),
            literals: Default::default(),
            slice_dom: crate::slice_dom::SliceDom::new(m, f),
            cur_block: None,
            cur_stmt: 0,
            in_fast_loop: false,
            fast_loop_preheader: None,
            fast_loop_header: None,
            fast_loop_exit_lt: std::collections::HashMap::new(),
            fast_loop_exit_le: std::collections::HashMap::new(),
            fast_loop_exits: std::collections::BTreeMap::new(),
            inv_len_trampolines: std::collections::BTreeMap::new(),
            inv_len_enter_trampolines: std::collections::BTreeMap::new(),
            fast_loop_blocks: std::collections::HashSet::new(),
            cloned_loop_blocks: std::collections::HashSet::new(),
            fast_loop_sites: std::collections::HashSet::new(),
            fast_loop_slices: std::collections::HashMap::new(),
            preheader_redirects: std::collections::HashSet::new(),
            outline_ctx: None,
            fault_inject: false,
            record_files: None,
            pgo_gen: None,
            pgo_use: None,
            coro_mode: None,
            canonical_float_regs: std::collections::HashSet::new(),
            canonical_float_locals: std::collections::HashSet::new(),
        }
    }

    pub(crate) fn block_label(&self, target_bb: u32) -> String {
        if let Some(ref ctx) = self.outline_ctx {
            if !ctx.loop_blocks.contains(&target_bb) {
                let idx = ctx
                    .exit_blocks
                    .iter()
                    .position(|&b| b == target_bb)
                    .expect("external exit block recorded in outline_ctx");
                return format!("__slime_out_exit_{idx}");
            }
        }
        if !self.in_fast_loop {
            if let Some(cur) = self.cur_block {
                if self.preheader_redirects.contains(&(cur, target_bb)) {
                    return format!("lp_chk_{target_bb}");
                }
            }
        }
        if self.in_fast_loop && self.fast_loop_blocks.contains(&target_bb) {
            format!("bb{target_bb}_fast")
        } else {
            format!("bb{target_bb}")
        }
    }

    pub(crate) fn term_block_label(&mut self, target_bb: u32) -> String {
        if self.in_fast_loop && !self.fast_loop_blocks.contains(&target_bb) {
            let needs_assume = self.fast_loop_exit_lt.contains_key(&target_bb)
                || self.fast_loop_exit_le.contains_key(&target_bb);
            if needs_assume {
                let h = self.fast_loop_header.expect("fast_loop_header");
                return self
                    .fast_loop_exits
                    .entry(target_bb)
                    .or_insert_with(|| format!("lp_ex_{h}_{target_bb}"))
                    .clone();
            }
        }
        if !self.in_fast_loop && self.outline_ctx.is_none() {
            if let Some(cur) = self.cur_block {
                if !self.preheader_redirects.contains(&(cur, target_bb)) {
                    let mut pairs = Vec::new();
                    for plan in &self.slice_dom.inv_len_exits {
                        if plan.exit_edges.contains(&(cur, target_bb)) {
                            pairs.push((plan.idx_local, plan.slice_local));
                        }
                    }
                    if !pairs.is_empty() {
                        return self
                            .inv_len_trampolines
                            .entry((cur, target_bb))
                            .or_insert_with(|| (format!("inv_ex_{cur}_{target_bb}"), pairs))
                            .0
                            .clone();
                    }
                    let mut p_oks = Vec::new();
                    if let Some(slids) = self.slice_dom.len_nz_edges.get(&(cur, target_bb)) {
                        for &slid in slids {
                            if let Some(p_ok) = self.slice_dom.lookup_p_ok(slid, cur) {
                                if !p_oks.contains(&p_ok) {
                                    p_oks.push(p_ok);
                                }
                            }
                        }
                    }
                    if !p_oks.is_empty() {
                        return self
                            .inv_len_enter_trampolines
                            .entry((cur, target_bb))
                            .or_insert_with(|| (format!("inv_en_{cur}_{target_bb}"), p_oks))
                            .0
                            .clone();
                    }
                }
            }
        }
        self.block_label(target_bb)
    }

    pub(crate) fn next_tmp(&mut self) -> String {
        let id = self.tmp;
        self.tmp += 1;
        format!("%t{}", id)
    }

    pub(crate) fn next_lbl(&mut self, prefix: &str) -> String {
        let id = self.lbl;
        self.lbl += 1;
        format!("{}_{}", prefix, id)
    }

    pub(crate) fn register_site(
        &mut self,
        code: TrapCode,
        kind: TrapOperandKind,
        detail: &str,
        fallback_label: &str,
    ) -> u32 {
        let span = self.cur_span;
        let (file, line, col, expr) = resolve_site_loc(self.trap_sources.or(self.sources), span);
        let label = if expr.is_empty() {
            fallback_label.to_string()
        } else {
            expr
        };
        self.trap_table
            .add_site(file, span.file, line, col, self.f.name.clone(), code, label, kind, detail)
            .0
    }

    pub(crate) fn emit_set_site_id(
        &mut self,
        code: TrapCode,
        kind: TrapOperandKind,
        detail: &str,
        fallback_label: &str,
    ) {
        if self.opts.trap_mode == TrapMode::TrapSite {
            let id = self.register_site(code, kind, detail, fallback_label);
            let _ = writeln!(self.out, "  call void @__slime_set_trap_site_id(i32 {id})");
        }
    }

    pub(crate) fn as_i64_operand(&mut self, val: &str, lty: &str, signed: bool) -> String {
        match lty {
            "i64" => val.to_string(),
            "i32" => {
                let op = if signed { "sext" } else { "zext" };
                let t = self.next_tmp();
                let _ = writeln!(self.out, "  {t} = {op} i32 {val} to i64");
                t
            }
            "float" => {
                let bits = self.next_tmp();
                let ext = self.next_tmp();
                let _ = writeln!(self.out, "  {bits} = bitcast float {val} to i32");
                let _ = writeln!(self.out, "  {ext} = zext i32 {bits} to i64");
                ext
            }
            "double" => {
                let bits = self.next_tmp();
                let _ = writeln!(self.out, "  {bits} = bitcast double {val} to i64");
                bits
            }
            "ptr" => {
                let pi = self.next_tmp();
                let _ = writeln!(self.out, "  {pi} = ptrtoint ptr {val} to i64");
                pi
            }
            _ => "0".to_string(),
        }
    }
}
