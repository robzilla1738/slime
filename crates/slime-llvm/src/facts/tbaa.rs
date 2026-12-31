//! Disjoint LLVM TBAA metadata for compiler-owned SoA table internals and
//! plain leaf columns, plus cold branch-weight metadata for trap checks.
//!
//! Soundness invariants:
//! - `%slime.Table` header fields (`hdr`), column pointer arrays (`cols`), and
//!   per-column buffers (`col[i]` for plain scalar/vector leaves only) are
//!   distinct allocations whose internal header/pointer addresses never escape
//!   into Slime or C user pointers.
//! - Whole-struct table stores, `memset`, `free`, foreign slices, and
//!   non-leaf columns remain untagged, so LLVM treats them as `MayAlias`.

use std::fmt::Write;

use slime_mir::Type;

use crate::debug::DebugInfo;

pub(crate) fn is_plain_soa_leaf(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Bool
            | Type::I32
            | Type::I64
            | Type::U32
            | Type::U64
            | Type::F32
            | Type::F64
            | Type::Vec2
            | Type::Vec3
            | Type::Vec4
            | Type::Mat4
            | Type::Handle(_)
    )
}

pub(crate) struct Tbaa {
    nodes: Vec<String>,
    pub(crate) cold_true: usize,
    pub(crate) cold_false: usize,
    pub(crate) hdr: Option<usize>,
    pub(crate) cols: Option<usize>,
    pub(crate) column_loops: Option<(usize, usize)>,
    col_tags: Vec<usize>,
    active_alias_scopes: std::collections::HashMap<slime_mir::LocalId, (usize, usize)>,
    defer_canon_nan: bool,
}

impl Tbaa {
    pub(crate) fn new(
        max_cols: usize,
        uses_tables: bool,
        emit_column_loops: bool,
        mut debug: Option<&mut DebugInfo<'_>>,
    ) -> Self {
        let mut nodes = Vec::new();
        let mut alloc = |text: String| -> usize {
            if let Some(info) = debug.as_deref_mut() {
                info.add_raw_node(text)
            } else {
                let id = nodes.len();
                nodes.push(text);
                id
            }
        };
        let cold_true = alloc("!{!\"branch_weights\", i32 1, i32 2000}".to_owned());
        let cold_false = alloc("!{!\"branch_weights\", i32 2000, i32 1}".to_owned());
        if !uses_tables {
            return Self {
                nodes, cold_true, cold_false, hdr: None, cols: None,
                column_loops: None, col_tags: Vec::new(),
                active_alias_scopes: std::collections::HashMap::new(),
                defer_canon_nan: false,
            };
        }
        let root = alloc("!{!\"Slime TBAA\"}".to_owned());
        let hdr_ty = alloc(format!("!{{!\"slime_tbl_hdr\", !{root}, i64 0}}"));
        let hdr = alloc(format!("!{{!{hdr_ty}, !{hdr_ty}, i64 0}}"));
        let cols_ty = alloc(format!("!{{!\"slime_tbl_cols\", !{root}, i64 0}}"));
        let cols = alloc(format!("!{{!{cols_ty}, !{cols_ty}, i64 0}}"));
        let mut col_tags = Vec::with_capacity(max_cols);
        for ci in 0..max_cols {
            let ty = alloc(format!("!{{!\"slime_tbl_col_{ci}\", !{root}, i64 0}}"));
            col_tags.push(alloc(format!("!{{!{ty}, !{ty}, i64 0}}")));
        }
        let loop_options = emit_column_loops.then(|| {
            let interleave = alloc("!{!\"llvm.loop.interleave.count\", i32 1}".to_owned());
            let width = alloc("!{!\"llvm.loop.vectorize.width\", i32 16}".to_owned());
            let no_unroll = alloc("!{!\"llvm.loop.unroll.disable\"}".to_owned());
            (interleave, width, no_unroll)
        });
        let column_loops = loop_options.map(|(interleave, width, no_unroll)| {
            let mut alloc_loop = |options: &str| {
                let node = |id| format!("distinct !{{!{id}, {options}}}");
                if let Some(info) = debug.as_deref_mut() {
                    info.add_raw_node_with_id(node)
                } else {
                    let id = nodes.len();
                    nodes.push(node(id));
                    id
                }
            };
            (
                alloc_loop(&format!("!{interleave}, !{width}")),
                alloc_loop(&format!("!{no_unroll}")),
            )
        });
        Self {
            nodes, cold_true, cold_false, hdr: Some(hdr), cols: Some(cols), column_loops, col_tags,
            active_alias_scopes: std::collections::HashMap::new(),
            defer_canon_nan: false,
        }
    }

    /// Keep the explicit scalar reference loop scalar at release optimization
    /// levels, including after inlining into its public checked wrapper.
    pub(crate) fn scalar_loop(&mut self, debug: Option<&mut DebugInfo<'_>>) -> usize {
        let node = |id| format!(
            r#"distinct !{{!{id}, !{{!"llvm.loop.vectorize.enable", i1 false}}, !{{!"llvm.loop.unroll.disable"}}}}"#
        );
        if let Some(info) = debug {
            info.add_raw_node_with_id(node)
        } else {
            let id = self.nodes.len();
            self.nodes.push(node(id));
            id
        }
    }

    pub(crate) fn hdr_suffix(&self) -> String {
        self.hdr.map_or_else(String::new, |id| format!(", !tbaa !{id}"))
    }

    pub(crate) fn cols_suffix(&self) -> String {
        self.cols.map_or_else(String::new, |id| format!(", !tbaa !{id}"))
    }

    pub(crate) fn col_suffix(&self, ci: usize, ty: &Type) -> String {
        if !is_plain_soa_leaf(ty) {
            return String::new();
        }
        self.col_tags.get(ci).map_or_else(String::new, |id| format!(", !tbaa !{id}"))
    }

    pub(crate) fn cold_trap_true(&self) -> String {
        format!(", !prof !{}", self.cold_true)
    }

    pub(crate) fn cold_trap_false(&self) -> String {
        format!(", !prof !{}", self.cold_false)
    }

    pub(crate) fn alloc_alias_domain(&mut self, debug: Option<&mut DebugInfo<'_>>) -> usize {
        let node = |id| format!("distinct !{{!{id}, !\"slime_alias_domain_{id}\"}}");
        if let Some(info) = debug {
            info.add_raw_node_with_id(node)
        } else {
            let id = self.nodes.len();
            self.nodes.push(node(id));
            id
        }
    }

    pub(crate) fn alloc_alias_scope(
        &mut self,
        domain: usize,
        name: &str,
        debug: Option<&mut DebugInfo<'_>>,
    ) -> usize {
        let node = |id| format!("distinct !{{!{id}, !{domain}, !\"{name}\"}}");
        if let Some(info) = debug {
            info.add_raw_node_with_id(node)
        } else {
            let id = self.nodes.len();
            self.nodes.push(node(id));
            id
        }
    }

    pub(crate) fn alloc_node_list(
        &mut self,
        ids: &[usize],
        debug: Option<&mut DebugInfo<'_>>,
    ) -> usize {
        let items: Vec<String> = ids.iter().map(|id| format!("!{id}")).collect();
        let text = format!("!{{{}}}", items.join(", "));
        if let Some(info) = debug {
            info.add_raw_node(text)
        } else {
            let id = self.nodes.len();
            self.nodes.push(text);
            id
        }
    }

    pub(crate) fn clear_active_alias_scopes(&mut self) {
        self.active_alias_scopes.clear();
        self.defer_canon_nan = false;
    }

    pub(crate) fn set_defer_canon_nan(&mut self, defer: bool) {
        self.defer_canon_nan = defer;
    }

    pub(crate) fn defer_canon_nan(&self) -> bool {
        self.defer_canon_nan
    }

    pub(crate) fn set_active_alias_scope(
        &mut self,
        local: slime_mir::LocalId,
        scope_list: usize,
        noalias_list: usize,
    ) {
        self.active_alias_scopes.insert(local, (scope_list, noalias_list));
    }

    pub(crate) fn alias_suffix_for_place(&self, place: &slime_mir::Place) -> String {
        // Only tag direct single-level dereferences through the parameter (`*p`, `(*p).f`,
        // `(*p)[i]`). Nested dereferences such as `*((*out).r)` may target another parameter.
        if !matches!(place.projections.first(), Some(slime_mir::Projection::Deref))
            || place.projections[1..]
                .iter()
                .any(|pr| matches!(pr, slime_mir::Projection::Deref))
        {
            return String::new();
        }
        self.active_alias_scopes
            .get(&place.local)
            .map_or_else(String::new, |(sc, na)| format!(", !alias.scope !{sc}, !noalias !{na}"))
    }

    pub(crate) fn alloc_raw_node(&mut self, text: String, debug: Option<&mut DebugInfo<'_>>) -> usize {
        if let Some(info) = debug {
            info.add_raw_node(text)
        } else {
            let id = self.nodes.len();
            self.nodes.push(text);
            id
        }
    }

    pub(crate) fn finish(&self, out: &mut String) {
        for (id, node) in self.nodes.iter().enumerate() {
            let _ = writeln!(out, "!{id} = {node}");
        }
    }
}
