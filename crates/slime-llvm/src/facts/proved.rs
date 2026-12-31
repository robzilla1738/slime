//! Translates Slime's proved ownership, effect, aliasing, range, and alignment
//! facts into sound LLVM IR attributes and metadata.
//!
//! Soundness invariants:
//! - Effect attributes (`memory(none)`, `memory(argmem: read)`, `memory(read)`,
//!   `memory(argmem: readwrite)`, `willreturn`, `nosync`, `mustprogress`,
//!   `speculatable`) are emitted strictly when a function and its entire direct
//!   call closure are acyclic, non-recursive, trap-free, allocation-free,
//!   extern/capability/print/indirect-call-free, and free of global writes.
//! - Parameter `noalias` is emitted on non-escaped `&mut T` parameters (and on
//!   `&T` parameters only when the function writes no globals and makes no
//!   extern/indirect/capability/alloc calls). Two `&T` parameters never forbid
//!   aliasing each other in `!alias.scope` / `!noalias` metadata so calling
//!   `f(&x, &x)` stays strictly legal while LLVM still proves `out: &mut T` is
//!   disjoint from every `&T` and `&mut U`.
//! - `nonnull`, `dereferenceable(size)`, and `align(align)` are derived from
//!   `llvm_type_size_align` on non-ZST `Type::Ref` parameters.
//! - `range(...)` metadata is never placed before an `InvalidEnumTag` guard.

use std::collections::{BTreeSet, HashMap, HashSet};

use slime_mir::{
    infer_mir_contracts, BinOp, CastKind, ConstValue, FuncId, Function, LocalId, Module, Operand,
    Place, Projection, Rvalue, Statement, Terminator, Type,
};

use crate::debug::DebugInfo;
use crate::emit::{llvm_type_size_align, native_slice_ref, Target};

/// LLVM pointer non-capture parameter attribute.
/// Checked against LLVM 23 on Linux CI (`captures(none)` vs `nocapture`).
pub(crate) const NOCAPTURE_ATTR: &str = "nocapture";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum MemoryEffect {
    None,
    ArgMemRead,
    Read,
    ArgMemReadWrite,
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ParamFacts {
    pub(crate) noalias: bool,
    pub(crate) readonly: bool,
    pub(crate) nonnull: bool,
    pub(crate) nocapture: bool,
    pub(crate) align: Option<u64>,
    pub(crate) dereferenceable: Option<u64>,
    /// Inclusive scalar range `[lo, hi]` proved across all internal call sites.
    pub(crate) range: Option<(i128, i128, u32)>,
}

impl ParamFacts {
    /// Formats LLVM parameter attributes to append after `ptr` (for non-byval refs).
    pub(crate) fn format_ptr_attrs(&self) -> String {
        let mut s = String::new();
        if self.noalias {
            s.push_str(" noalias");
        }
        if self.nonnull {
            s.push_str(" nonnull");
        }
        if self.readonly {
            s.push_str(" readonly");
        }
        if self.nocapture {
            s.push(' ');
            s.push_str(NOCAPTURE_ATTR);
        }
        if let Some(a) = self.align.filter(|&a| a > 1) {
            s.push_str(&format!(" align {a}"));
        }
        if let Some(d) = self.dereferenceable.filter(|&d| d > 0) {
            s.push_str(&format!(" dereferenceable({d})"));
        }
        s
    }

    /// Formats optional LLVM `range(iN lo, hi_excl)` parameter attribute for scalars.
    pub(crate) fn format_scalar_range_attr(&self) -> String {
        let Some((lo, hi, bits)) = self.range else {
            return String::new();
        };
        let (ty_min, ty_max) = match bits {
            32 => (i128::from(i32::MIN), i128::from(i32::MAX)),
            64 => (i128::from(i64::MIN), i128::from(i64::MAX)),
            _ => return String::new(),
        };
        if lo < ty_min || hi > ty_max || lo > hi {
            return String::new();
        }
        // Only emit when strictly narrower than the full integer width.
        if lo == ty_min && hi == ty_max {
            return String::new();
        }
        let hi_excl = if hi == ty_max {
            // Wrap exclusive upper bound per LLVM LangRef range semantics.
            ty_min
        } else {
            hi + 1
        };
        format!(" range(i{bits} {lo}, {hi_excl})")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FnFacts {
    pub(crate) memory: MemoryEffect,
    pub(crate) willreturn: bool,
    pub(crate) nosync: bool,
    pub(crate) mustprogress: bool,
    pub(crate) speculatable: bool,
    pub(crate) params: Vec<ParamFacts>,
    /// `(param_local, is_mutable_ref_or_slice)` pairs guaranteed mutually disjoint
    /// (mutable entries do not alias any other entry; immutable entries only
    /// claim `noalias` against mutable entries).
    pub(crate) alias_params: Vec<(LocalId, bool)>,
    /// True when no float NaN sign/payload can be injected or observed inside
    /// the function, so intermediate FP ops may skip per-op NaN canonicalization
    /// and canonicalize once at escaping stores while staying bit-exact.
    pub(crate) defer_canon_nan: bool,
}

impl Default for FnFacts {
    fn default() -> Self {
        Self {
            memory: MemoryEffect::Unknown,
            willreturn: false,
            nosync: false,
            mustprogress: false,
            speculatable: false,
            params: Vec::new(),
            alias_params: Vec::new(),
            defer_canon_nan: false,
        }
    }
}

impl FnFacts {
    pub(crate) fn attr_tokens(&self) -> Vec<&'static str> {
        let mut toks = Vec::new();
        match self.memory {
            MemoryEffect::None => toks.push("memory(none)"),
            MemoryEffect::ArgMemRead => toks.push("memory(argmem: read)"),
            MemoryEffect::Read => toks.push("memory(read)"),
            MemoryEffect::ArgMemReadWrite => toks.push("memory(argmem: readwrite)"),
            MemoryEffect::Unknown => {}
        }
        if self.mustprogress {
            toks.push("mustprogress");
        }
        if self.nosync {
            toks.push("nosync");
        }
        if self.speculatable {
            toks.push("speculatable");
        }
        if self.willreturn {
            toks.push("willreturn");
        }
        toks
    }

    /// Registers per-parameter `!alias.scope` / `!noalias` nodes on `tbaa` for
    /// the duration of emitting `emit_function`.
    pub(crate) fn install_alias_scopes(
        &self,
        tbaa: &mut crate::tbaa::Tbaa,
        debug: Option<&mut DebugInfo<'_>>,
    ) {
        tbaa.clear_active_alias_scopes();
        tbaa.set_defer_canon_nan(self.defer_canon_nan);
        let has_mut = self.alias_params.iter().any(|&(_, is_mut)| is_mut);
        if self.alias_params.len() < 2 || !has_mut {
            return;
        }
        let mut dbg = debug;
        let domain = tbaa.alloc_alias_domain(dbg.as_deref_mut());
        let mut scopes: Vec<(LocalId, bool, usize)> = Vec::with_capacity(self.alias_params.len());
        for &(lid, is_mut) in &self.alias_params {
            let sid = tbaa.alloc_alias_scope(domain, &format!("slime_p{}", lid.0), dbg.as_deref_mut());
            scopes.push((lid, is_mut, sid));
        }
        for &(lid, is_mut, sid) in &scopes {
            let scope_list = tbaa.alloc_node_list(&[sid], dbg.as_deref_mut());
            // Mutable entries exclude every other param; immutable entries exclude
            // only mutable params so passing `f(&x, &x)` stays strictly sound.
            let noalias_ids: Vec<usize> = scopes
                .iter()
                .filter(|&&(other, other_mut, _)| other != lid && (is_mut || other_mut))
                .map(|&(_, _, osid)| osid)
                .collect();
            if !noalias_ids.is_empty() {
                let noalias_list = tbaa.alloc_node_list(&noalias_ids, dbg.as_deref_mut());
                tbaa.set_active_alias_scope(lid, scope_list, noalias_list);
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ModuleFacts {
    pub(crate) fns: HashMap<FuncId, FnFacts>,
}

impl ModuleFacts {
    pub(crate) fn for_fn(&self, id: FuncId) -> Option<&FnFacts> {
        self.fns.get(&id)
    }

    /// Formats attribute group `#0` (base target attributes only, shared by
    /// runtime/SIMD/trap helpers) and extra groups `#1..#K` for user functions,
    /// returning `(fn_id -> group_id, attr_lines)`.
    pub(crate) fn assign_attr_groups(
        &self,
        m: &Module,
        base_group_body: &str,
    ) -> (HashMap<FuncId, usize>, String) {
        let mut out = String::new();
        let mut group_map: HashMap<Vec<&'static str>, usize> = HashMap::new();
        let mut fn_groups: HashMap<FuncId, usize> = HashMap::new();

        let push_group = |id: usize, extra: &[&'static str], buf: &mut String| {
            let mut parts = String::from(base_group_body);
            for tok in extra {
                parts.push(' ');
                parts.push_str(tok);
            }
            buf.push_str(&format!("attributes #{id} = {{ {parts} }}\n"));
        };

        // Keep `#0` free of proved effect attributes because runtime, trap,
        // allocator, and SIMD adapter functions reference `#0` directly.
        push_group(0, &[], &mut out);
        group_map.insert(Vec::new(), 0);
        let mut next_id = 1usize;

        for f in &m.functions {
            let toks = self.fns.get(&f.id).map_or_else(Vec::new, FnFacts::attr_tokens);
            let gid = if let Some(&existing) = group_map.get(&toks) {
                existing
            } else {
                let id = next_id;
                next_id += 1;
                push_group(id, &toks, &mut out);
                group_map.insert(toks, id);
                id
            };
            fn_groups.insert(f.id, gid);
        }
        (fn_groups, out)
    }
}

#[derive(Clone, Copy, Debug)]
struct DirectSummary {
    acyclic: bool,
    has_trap: bool,
    has_global_read: bool,
    has_global_write: bool,
    has_arg_read: bool,
    has_arg_write: bool,
    has_opaque_effect: bool,
    has_sync: bool,
    has_extern_or_indirect: bool,
    direct_callees: usize,
}

fn is_acyclic(f: &Function) -> bool {
    let mut state = vec![0u8; f.blocks.len()];
    let mut stack: Vec<(usize, usize)> = vec![(f.entry_block.index(), 0)];
    while let Some((bi, si)) = stack.last_mut() {
        let idx = *bi;
        if idx >= f.blocks.len() {
            return false;
        }
        if *si == 0 {
            if state[idx] == 1 {
                return false;
            }
            if state[idx] == 2 {
                stack.pop();
                continue;
            }
            state[idx] = 1;
        }
        let succs = f.blocks[idx].terminator.successors();
        if *si < succs.len() {
            let next = succs[*si].index();
            *si += 1;
            if next >= f.blocks.len() || state[next] == 1 {
                return false;
            }
            if state[next] == 0 {
                stack.push((next, 0));
            }
        } else {
            state[idx] = 2;
            stack.pop();
        }
    }
    true
}

fn binop_may_trap(op: BinOp) -> bool {
    slime_mir::ops::binop_spec(op).effects.may_trap
}

fn cast_may_trap(kind: CastKind) -> bool {
    slime_mir::ops::cast_spec(kind).effects.may_trap
}

fn place_touches_indirection(f: &Function, p: &Place) -> bool {
    p.projections
        .iter()
        .any(|pr| matches!(pr, Projection::Deref | Projection::Index(_)))
        || matches!(f.locals.get(p.local.index()).map(|l| &l.ty), Some(Type::Ref { .. }))
}

fn op_may_trap_or_read_arg(f: &Function, op: &Operand) -> (bool, bool) {
    match op {
        Operand::Copy(p) | Operand::Move(p) => {
            let traps = p
                .projections
                .iter()
                .any(|pr| matches!(pr, Projection::Index(_) | Projection::Downcast(_)));
            let reads_arg = place_touches_indirection(f, p);
            (traps, reads_arg)
        }
        Operand::Const(_) | Operand::FuncRef(_) => (false, false),
    }
}

fn type_contains_borrow(m: &Module, ty: &Type, seen: &mut HashSet<u32>) -> bool {
    if ty.is_scoped_borrow() {
        return true;
    }
    match ty {
        Type::Ref { .. } | Type::Slice { .. } => true,
        Type::Array(elem, _) => type_contains_borrow(m, elem, seen),
        Type::Tuple(elems) => elems.iter().any(|e| type_contains_borrow(m, e, seen)),
        Type::Struct(sid) => {
            if !seen.insert(sid.0) {
                return false;
            }
            m.structs
                .get(sid.index())
                .is_some_and(|s| s.fields.iter().any(|fd| type_contains_borrow(m, &fd.ty, seen)))
        }
        Type::Enum(eid) => {
            let key = eid.0.wrapping_add(0x8000_0000);
            if !seen.insert(key) {
                return false;
            }
            m.enums.get(eid.index()).is_some_and(|e| {
                e.variants
                    .iter()
                    .any(|v| v.payload.iter().any(|p| type_contains_borrow(m, p, seen)))
            })
        }
        _ => false,
    }
}

fn scan_direct(f: &Function, callees_out: &mut Vec<FuncId>) -> DirectSummary {
    if f.extern_c.is_some() || f.intrinsic.is_some() || f.gpu_stage.is_some() || f.blocks.is_empty() {
        return DirectSummary {
            acyclic: false,
            has_trap: true,
            has_global_read: true,
            has_global_write: true,
            has_arg_read: true,
            has_arg_write: true,
            has_opaque_effect: true,
            has_sync: true,
            has_extern_or_indirect: true,
            direct_callees: 0,
        };
    }
    let mut s = DirectSummary {
        acyclic: is_acyclic(f),
        has_trap: false,
        has_global_read: false,
        has_global_write: false,
        has_arg_read: false,
        has_arg_write: false,
        has_opaque_effect: false,
        has_sync: f.is_may_park || f.is_worker_blocking,
        has_extern_or_indirect: false,
        direct_callees: 0,
    };
    let start_len = callees_out.len();
    for bb in &f.blocks {
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assign { place, rvalue, .. } => {
                    if place
                        .projections
                        .iter()
                        .any(|pr| matches!(pr, Projection::Index(_) | Projection::Downcast(_)))
                    {
                        s.has_trap = true;
                    }
                    if place_touches_indirection(f, place) {
                        s.has_arg_write = true;
                    }
                    match rvalue {
                        Rvalue::UnaryOp { op, operand } => {
                            if slime_mir::ops::unop_spec(*op).effects.may_trap {
                                s.has_trap = true;
                            }
                            let (tr, rd) = op_may_trap_or_read_arg(f, operand);
                            s.has_trap |= tr;
                            s.has_arg_read |= rd;
                        }
                        Rvalue::Use(op) | Rvalue::HandleParts(op) => {
                            let (tr, rd) = op_may_trap_or_read_arg(f, op);
                            s.has_trap |= tr;
                            s.has_arg_read |= rd;
                        }
                        Rvalue::Cast { kind, operand } => {
                            if cast_may_trap(*kind) {
                                s.has_trap = true;
                            }
                            let (tr, rd) = op_may_trap_or_read_arg(f, operand);
                            s.has_trap |= tr;
                            s.has_arg_read |= rd;
                        }
                        Rvalue::BinaryOp { op, lhs, rhs } => {
                            if binop_may_trap(*op) {
                                s.has_trap = true;
                            }
                            let (t1, r1) = op_may_trap_or_read_arg(f, lhs);
                            let (t2, r2) = op_may_trap_or_read_arg(f, rhs);
                            s.has_trap |= t1 || t2;
                            s.has_arg_read |= r1 || r2;
                        }
                        Rvalue::Aggregate { operands, .. } => {
                            for op in operands {
                                let (tr, rd) = op_may_trap_or_read_arg(f, op);
                                s.has_trap |= tr;
                                s.has_arg_read |= rd;
                            }
                        }
                        Rvalue::Borrow { place: bp, .. } => {
                            if bp
                                .projections
                                .iter()
                                .any(|pr| matches!(pr, Projection::Index(_) | Projection::Downcast(_)))
                            {
                                s.has_trap = true;
                            }
                            if place_touches_indirection(f, bp) {
                                s.has_arg_read = true;
                            }
                        }
                        Rvalue::Len(lp) => {
                            if place_touches_indirection(f, lp) {
                                s.has_arg_read = true;
                            }
                        }
                        Rvalue::EnumTag(_) => {
                            s.has_trap = true;
                            s.has_arg_read = true;
                        }
                        Rvalue::StaticBytes(_) => {}
                        Rvalue::ReadGlobal(_) => {
                            s.has_global_read = true;
                        }
                        _ => {
                            s.has_opaque_effect = true;
                            s.has_trap = true;
                        }
                    }
                }
                Statement::WriteGlobal { .. } => {
                    s.has_global_write = true;
                }
                Statement::Assert { .. } => {
                    s.has_trap = true;
                }
                Statement::Print { .. } | Statement::CapabilityCall { .. } => {
                    s.has_opaque_effect = true;
                    s.has_sync = true;
                    s.has_trap = true;
                    if matches!(stmt, Statement::CapabilityCall { .. }) {
                        s.has_extern_or_indirect = true;
                    }
                }
                Statement::Drop { .. }
                | Statement::TableReserve { .. }
                | Statement::TableSet { .. }
                | Statement::TableSetAt { .. }
                | Statement::TableRemove { .. }
                | Statement::TableSwapRemove { .. }
                | Statement::TableTake { .. }
                | Statement::TableRetainMut { .. }
                | Statement::TablePairMut { .. }
                | Statement::TableForEachPairMut { .. }
                | Statement::ColumnsReserve { .. }
                | Statement::ColumnsClear { .. }
                | Statement::ColumnsPush { .. }
                | Statement::ColumnsSetAt { .. }
                | Statement::ColumnsPop { .. }
                | Statement::ColumnsRemove { .. }
                | Statement::ColumnsSwapRemove { .. }
                | Statement::ColumnsRetainMut { .. }
                | Statement::ColumnsWithAt { .. } => {
                    s.has_opaque_effect = true;
                    s.has_trap = true;
                }
                Statement::Swap { a, b, .. } => {
                    if place_touches_indirection(f, a) || place_touches_indirection(f, b) {
                        s.has_arg_write = true;
                        s.has_arg_read = true;
                    }
                }
                Statement::StorageLive { .. }
                | Statement::StorageDead { .. }
                | Statement::Nop { .. } => {}
            }
        }
        match &bb.terminator {
            Terminator::Call { callee, args, dst, .. } => {
                if let Some(d) = dst {
                    if d.projections
                        .iter()
                        .any(|pr| matches!(pr, Projection::Index(_) | Projection::Downcast(_)))
                    {
                        s.has_trap = true;
                    }
                    if place_touches_indirection(f, d) {
                        s.has_arg_write = true;
                    }
                }
                match callee {
                    Operand::FuncRef(cid) => callees_out.push(*cid),
                    _ => {
                        s.has_extern_or_indirect = true;
                        s.has_opaque_effect = true;
                        s.has_sync = true;
                        s.has_trap = true;
                    }
                }
                for a in args {
                    let (tr, rd) = op_may_trap_or_read_arg(f, a);
                    s.has_trap |= tr;
                    s.has_arg_read |= rd;
                }
            }
            Terminator::Trap { .. } => s.has_trap = true,
            Terminator::Branch { cond, .. } => {
                let (tr, rd) = op_may_trap_or_read_arg(f, cond);
                s.has_trap |= tr;
                s.has_arg_read |= rd;
            }
            Terminator::SwitchInt { discr, .. } => {
                let (tr, rd) = op_may_trap_or_read_arg(f, discr);
                s.has_trap |= tr;
                s.has_arg_read |= rd;
            }
            Terminator::Return { value, .. } => {
                let (tr, rd) = op_may_trap_or_read_arg(f, value);
                s.has_trap |= tr;
                s.has_arg_read |= rd;
            }
            Terminator::Goto(_) | Terminator::Unreachable { .. } => {}
        }
    }
    s.direct_callees = callees_out.len() - start_len;
    s
}

/// Checks whether a parameter `LocalId` escapes (returned, stored into memory,
/// copied into another ref local, or passed to an unknown/extern/indirect call).
fn compute_escaped_params(m: &Module, f: &Function) -> HashSet<LocalId> {
    let mut escaped = HashSet::new();
    let mut copies: HashSet<LocalId> = HashSet::new();
    let param_ids: HashSet<LocalId> = f.param_locals().iter().map(|l| l.id).collect();
    let is_ref_local = |lid: LocalId| {
        matches!(f.locals.get(lid.index()).map(|l| &l.ty), Some(Type::Ref { .. }))
    };

    // Conservatively mark any param copied into another local as aliased.
    for bb in &f.blocks {
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assign { place, rvalue, .. } => match rvalue {
                    Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) => {
                        if param_ids.contains(&src.local)
                            && src.projections.is_empty()
                            && is_ref_local(src.local)
                        {
                            if place.projections.is_empty() {
                                copies.insert(place.local);
                            }
                            escaped.insert(src.local);
                        } else if copies.contains(&src.local) {
                            escaped.extend(param_ids.iter().copied());
                        }
                    }
                    Rvalue::Borrow { place: src, .. }
                    | Rvalue::Subslice { place: src, .. } => {
                        if param_ids.contains(&src.local) {
                            escaped.insert(src.local);
                        }
                    }
                    Rvalue::SliceOffset { base, sub } => {
                        if param_ids.contains(&base.local) {
                            escaped.insert(base.local);
                        }
                        if param_ids.contains(&sub.local) {
                            escaped.insert(sub.local);
                        }
                    }
                    Rvalue::Aggregate { operands, .. } => {
                        for op in operands {
                            if let Operand::Copy(p) | Operand::Move(p) = op {
                                if param_ids.contains(&p.local) && p.projections.is_empty() && is_ref_local(p.local) {
                                    escaped.insert(p.local);
                                }
                            }
                        }
                    }
                    _ => {}
                },
                Statement::CapabilityCall { args, .. } => {
                    for op in args {
                        if let Operand::Copy(p) | Operand::Move(p) = op {
                            if param_ids.contains(&p.local) && is_ref_local(p.local) {
                                escaped.insert(p.local);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        match &bb.terminator {
            Terminator::Return { value: Operand::Copy(p) | Operand::Move(p), .. }
                if param_ids.contains(&p.local) && is_ref_local(p.local) =>
            {
                escaped.insert(p.local);
            }
            Terminator::Call { callee, args, .. } => {
                let callee_is_extern = match callee {
                    Operand::FuncRef(cid) => m
                        .functions
                        .get(cid.index())
                        .is_none_or(|cf| cf.extern_c.is_some() || cf.intrinsic.is_some()),
                    _ => true,
                };
                if callee_is_extern {
                    for op in args {
                        if let Operand::Copy(p) | Operand::Move(p) = op {
                            if param_ids.contains(&p.local) && is_ref_local(p.local) {
                                escaped.insert(p.local);
                            }
                        }
                    }
                } else {
                    // Reject aliasing proof if the same ref param is passed twice to one call
                    // or passed to a callee returning any type containing a borrow (could alias caller return).
                    let callee_ret_ref = match callee {
                        Operand::FuncRef(cid) => m
                            .functions
                            .get(cid.index())
                            .is_some_and(|cf| type_contains_borrow(m, &cf.ret_ty, &mut HashSet::new())),
                        _ => true,
                    };
                    let mut seen_ref = HashSet::new();
                    for op in args {
                        if let Operand::Copy(p) | Operand::Move(p) = op {
                            if param_ids.contains(&p.local)
                                && is_ref_local(p.local)
                                && (callee_ret_ref || !seen_ref.insert(p.local))
                            {
                                escaped.insert(p.local);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    escaped
}

fn param_is_written(f: &Function, lid: LocalId) -> bool {
    for bb in &f.blocks {
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assign { place, rvalue, .. } => {
                    if place.local == lid
                        && place.projections.iter().any(|pr| matches!(pr, Projection::Deref))
                    {
                        return true;
                    }
                    if let Rvalue::Borrow { place: src, mutable: true } = rvalue {
                        if src.local == lid {
                            return true;
                        }
                    }
                }
                Statement::Swap { a, b, .. } => {
                    if a.local == lid || b.local == lid {
                        return true;
                    }
                }
                Statement::CapabilityCall { args, .. }
                    if args.iter().any(|op| {
                        matches!(op, Operand::Copy(p) | Operand::Move(p) if p.local == lid)
                    }) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        if let Terminator::Call { dst: Some(d), .. } = &bb.terminator {
            if d.local == lid
                && d.projections.iter().any(|pr| matches!(pr, Projection::Deref))
            {
                return true;
            }
        }
    }
    false
}

fn type_contains_float(m: &Module, ty: &Type, seen: &mut HashSet<u32>) -> bool {
    match ty {
        Type::F32 | Type::F64 | Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => true,
        Type::Array(elem, _) | Type::Slice { elem, .. } | Type::Ref { inner: elem, .. } => {
            type_contains_float(m, elem, seen)
        }
        Type::Tuple(elems) => elems.iter().any(|e| type_contains_float(m, e, seen)),
        Type::Struct(sid) => {
            if !seen.insert(sid.0) {
                return false;
            }
            m.structs
                .get(sid.index())
                .is_some_and(|s| s.fields.iter().any(|fd| type_contains_float(m, &fd.ty, seen)))
        }
        Type::Enum(eid) => {
            let key = eid.0.wrapping_add(0x8000_0000);
            if !seen.insert(key) {
                return false;
            }
            m.enums.get(eid.index()).is_some_and(|e| {
                e.variants
                    .iter()
                    .any(|v| v.payload.iter().any(|p| type_contains_float(m, p, seen)))
            })
        }
        _ => false,
    }
}

fn place_ty_simple(m: &Module, f: &Function, p: &Place) -> Option<Type> {
    let mut ty = f.locals.get(p.local.index())?.ty.clone();
    for pr in &p.projections {
        match pr {
            Projection::Deref => {
                let Type::Ref { inner, .. } = ty else { return None };
                ty = *inner;
            }
            Projection::Field(idx) => match ty {
                Type::Struct(sid) => ty = m.structs.get(sid.index())?.fields.get(*idx as usize)?.ty.clone(),
                Type::Tuple(elems) => ty = elems.get(*idx as usize)?.clone(),
                Type::Vec2 | Type::Vec3 | Type::Vec4 => ty = Type::F32,
                _ => return None,
            },
            Projection::Index(_) => match ty {
                Type::Array(elem, _) | Type::Slice { elem, .. } => ty = *elem,
                _ => return None,
            },
            Projection::Downcast(_) => return None,
        }
    }
    Some(ty)
}

/// Returns true when intermediate strict IEEE-754 arithmetic/intrinsic ops can
/// defer NaN canonicalization until escaping scalar stores (`store_place`)
/// with bit-for-bit identical observable results.
fn compute_defer_canon_nan(m: &Module, f: &Function) -> bool {
    if f.is_fast_math || f.extern_c.is_some() || f.intrinsic.is_some() || f.gpu_stage.is_some() || f.blocks.is_empty() {
        return false;
    }
    let has_float = |ty: &Type| type_contains_float(m, ty, &mut HashSet::new());
    if has_float(&f.ret_ty) {
        let scalar_float_ret = matches!(f.ret_ty, Type::F32 | Type::F64);
        if !scalar_float_ret || !all_returns_are_arith_canonical(f) {
            return false;
        }
    }
    let escapes_mem = |p: &Place| {
        p.projections
            .iter()
            .any(|pr| matches!(pr, Projection::Deref | Projection::Index(_)))
    };
    for bb in &f.blocks {
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assign { place, rvalue, .. } => {
                    if let Rvalue::Cast { kind, .. } = rvalue {
                        if matches!(
                            kind,
                            CastKind::F32ToBits
                                | CastKind::F64ToBits
                                | CastKind::BitsToF32
                                | CastKind::BitsToF64
                        ) {
                            return false;
                        }
                    }
                    if let Rvalue::Borrow { place: bp, .. } = rvalue {
                        let Some(bty) = place_ty_simple(m, f, bp) else {
                            return false;
                        };
                        if !matches!(bty, Type::Slice { .. }) && has_float(&bty) {
                            return false;
                        }
                    }
                    if escapes_mem(place) {
                        let Some(pty) = place_ty_simple(m, f, place) else {
                            return false;
                        };
                        if !matches!(pty, Type::F32 | Type::F64) && has_float(&pty) {
                            return false;
                        }
                    }
                }
                Statement::WriteGlobal { global, .. } => {
                    if m.globals
                        .get(global.index())
                        .is_none_or(|g| has_float(&g.ty))
                    {
                        return false;
                    }
                }
                Statement::Swap { a, b, .. } => {
                    if place_ty_simple(m, f, a).is_none_or(|t| has_float(&t))
                        || place_ty_simple(m, f, b).is_none_or(|t| has_float(&t))
                    {
                        return false;
                    }
                }
                Statement::StorageLive { .. }
                | Statement::StorageDead { .. }
                | Statement::Nop { .. }
                | Statement::Assert { .. } => {}
                _ => return false,
            }
        }
        if let Terminator::Call { args, .. } = &bb.terminator {
            for a in args {
                let ty = match a {
                    Operand::Const(c) => Some(c.ty()),
                    Operand::Copy(p) | Operand::Move(p) => place_ty_simple(m, f, p),
                    Operand::FuncRef(_) => Some(Type::Unit),
                };
                if ty.is_none_or(|t| has_float(&t)) {
                    return false;
                }
            }
        }
    }
    true
}

/// True when every `Terminator::Return` produces a value flowing exclusively from
/// canonicalizing scalar float arithmetic ops (never returning a raw parameter or
/// float constant untouched, which would alter signaling-NaN bit preservation).
fn all_returns_are_arith_canonical(f: &Function) -> bool {
    let mut defs: HashMap<LocalId, Vec<&Rvalue>> = HashMap::new();
    let mut non_arith_defs: HashSet<LocalId> = HashSet::new();
    for bb in &f.blocks {
        for stmt in &bb.stmts {
            if let Statement::Assign { place, rvalue, .. } = stmt {
                if place.projections.is_empty() {
                    defs.entry(place.local).or_default().push(rvalue);
                } else {
                    non_arith_defs.insert(place.local);
                }
            }
        }
        if let Terminator::Call { dst: Some(place), .. } = &bb.terminator {
            non_arith_defs.insert(place.local);
        }
    }
    fn local_from_arith(
        lid: LocalId,
        param_count: usize,
        defs: &HashMap<LocalId, Vec<&Rvalue>>,
        non_arith_defs: &HashSet<LocalId>,
        visiting: &mut HashSet<LocalId>,
    ) -> bool {
        if lid.index() < param_count || non_arith_defs.contains(&lid) {
            return false;
        }
        if !visiting.insert(lid) {
            return false;
        }
        let Some(rvals) = defs.get(&lid) else {
            visiting.remove(&lid);
            return false;
        };
        let ok = !rvals.is_empty()
            && rvals.iter().all(|rv| match rv {
                Rvalue::BinaryOp { op, .. } => matches!(
                    op,
                    BinOp::FAdd | BinOp::FSub | BinOp::FMul | BinOp::FDiv | BinOp::FRem
                ),
                Rvalue::Use(Operand::Copy(p) | Operand::Move(p)) if p.projections.is_empty() => {
                    local_from_arith(p.local, param_count, defs, non_arith_defs, visiting)
                }
                _ => false,
            });
        visiting.remove(&lid);
        ok
    }
    let mut saw_return = false;
    for bb in &f.blocks {
        if let Terminator::Return { value, .. } = &bb.terminator {
            saw_return = true;
            let ok = match value {
                Operand::Copy(p) | Operand::Move(p) if p.projections.is_empty() => {
                    local_from_arith(
                        p.local,
                        f.param_count,
                        &defs,
                        &non_arith_defs,
                        &mut HashSet::new(),
                    )
                }
                _ => false,
            };
            if !ok {
                return false;
            }
        }
    }
    saw_return
}

fn const_int_bits(c: &ConstValue) -> Option<(i128, u32)> {
    match *c {
        ConstValue::I32(v) => Some((i128::from(v), 32)),
        ConstValue::U32(v) => Some((i128::from(v), 32)),
        ConstValue::I64(v) => Some((i128::from(v), 64)),
        ConstValue::U64(v) => Some((i128::from(v), 64)),
        _ => None,
    }
}

fn merge_summary(dst: &mut DirectSummary, src: &DirectSummary) {
    dst.acyclic &= src.acyclic;
    dst.has_trap |= src.has_trap;
    dst.has_global_read |= src.has_global_read;
    dst.has_global_write |= src.has_global_write;
    dst.has_arg_read |= src.has_arg_read;
    dst.has_arg_write |= src.has_arg_write;
    dst.has_opaque_effect |= src.has_opaque_effect;
    dst.has_sync |= src.has_sync;
    dst.has_extern_or_indirect |= src.has_extern_or_indirect;
}

/// Computes recursion flags (true for cycles and any caller reaching a cycle)
/// and transitive effect/trap summaries in O(V + E) via iterative Tarjan SCC
/// and reverse-topological DP.
fn compute_call_closure(
    direct: &[DirectSummary],
    callee_lists: &[Vec<FuncId>],
) -> (Vec<bool>, Vec<DirectSummary>) {
    let n = direct.len();
    debug_assert_eq!(n, callee_lists.len());
    if n == 0 {
        return (Vec::new(), Vec::new());
    }

    let mut index_of = vec![usize::MAX; n];
    let mut low = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut scc_of = vec![usize::MAX; n];
    let mut tarjan_stack = Vec::new();
    let mut call_stack: Vec<(usize, usize)> = Vec::new();
    let mut next_index = 0usize;
    let mut sccs: Vec<Vec<usize>> = Vec::new();

    for start in 0..n {
        if index_of[start] != usize::MAX {
            continue;
        }
        index_of[start] = next_index;
        low[start] = next_index;
        next_index += 1;
        tarjan_stack.push(start);
        on_stack[start] = true;
        call_stack.push((start, 0));

        while let Some((u, ei)) = call_stack.last_mut() {
            let u = *u;
            if *ei < callee_lists[u].len() {
                let v = callee_lists[u][*ei].index();
                *ei += 1;
                if v >= n {
                    continue;
                }
                if index_of[v] == usize::MAX {
                    index_of[v] = next_index;
                    low[v] = next_index;
                    next_index += 1;
                    tarjan_stack.push(v);
                    on_stack[v] = true;
                    call_stack.push((v, 0));
                } else if on_stack[v] {
                    low[u] = low[u].min(index_of[v]);
                }
            } else {
                call_stack.pop();
                if let Some(&(parent, _)) = call_stack.last() {
                    low[parent] = low[parent].min(low[u]);
                }
                if low[u] == index_of[u] {
                    let sid = sccs.len();
                    let mut comp = Vec::new();
                    while let Some(w) = tarjan_stack.pop() {
                        on_stack[w] = false;
                        scc_of[w] = sid;
                        comp.push(w);
                        if w == u {
                            break;
                        }
                    }
                    sccs.push(comp);
                }
            }
        }
    }

    // Tarjan emits sink SCCs first, so cross-SCC callees are already finalized.
    let mut recursive = vec![false; n];
    let mut scc_recursive = vec![false; sccs.len()];
    let mut closure = direct.to_vec();

    for (sid, comp) in sccs.iter().enumerate() {
        let mut is_rec = comp.len() > 1;
        let mut agg = direct[comp[0]];
        for &u in &comp[1..] {
            merge_summary(&mut agg, &direct[u]);
        }
        for &u in comp {
            for &cid in &callee_lists[u] {
                let v = cid.index();
                if v >= n {
                    agg.has_extern_or_indirect = true;
                    agg.has_opaque_effect = true;
                    agg.has_trap = true;
                    continue;
                }
                if v == u {
                    is_rec = true;
                }
                let vsid = scc_of[v];
                if vsid != sid {
                    is_rec |= scc_recursive[vsid];
                    merge_summary(&mut agg, &closure[v]);
                }
            }
        }
        scc_recursive[sid] = is_rec;
        for &u in comp {
            recursive[u] = is_rec;
            closure[u] = DirectSummary {
                direct_callees: direct[u].direct_callees,
                ..agg
            };
        }
    }

    (recursive, closure)
}

/// Computes proved facts for every function in `module`.
///
/// `extra_exports` lists non-`pub` functions exported externally (such as
/// `wasm_exports`, `export_aliases`, compute batches, or app adapter roots)
/// so internal `range(...)` facts are never emitted on externally callable entries.
pub(crate) fn analyze_module(
    m: &Module,
    target: Target,
    extra_exports: &[FuncId],
    trap_mode: crate::emit::TrapMode,
    depth_plan: &slime_mir::CallDepthPlan,
    func_track_stack: &[bool],
) -> ModuleFacts {
    let contracts = infer_mir_contracts(m);
    let n = m.functions.len();
    let mut direct = Vec::with_capacity(n);
    let mut callee_lists: Vec<Vec<FuncId>> = Vec::with_capacity(n);
    for (fi, f) in m.functions.iter().enumerate() {
        let mut cs = Vec::new();
        let mut sum = scan_direct(f, &mut cs);
        // Prologue call-depth and stack-byte guards read/write thread-local/global
        // counters and may call `__slime_trap(OutOfMemory)`.
        let tracks_depth = trap_mode == crate::emit::TrapMode::TrapSite || depth_plan.needs_check(f.id);
        let tracks_stack = func_track_stack.get(fi).copied().unwrap_or(false);
        if tracks_depth || tracks_stack {
            sum.has_global_read = true;
            sum.has_global_write = true;
            sum.has_trap = true;
        }
        direct.push(sum);
        callee_lists.push(cs);
    }

    let (recursive, closure) = compute_call_closure(&direct, &callee_lists);

    // Collect constant argument ranges for strictly internal non-address-taken functions.
    type CallArgRanges = Vec<Option<(i128, i128, u32)>>;
    let mut addr_taken: HashSet<FuncId> = HashSet::new();
    let mut call_args: HashMap<FuncId, CallArgRanges> = HashMap::new();
    let mut call_seen: HashSet<FuncId> = HashSet::new();
    for f in &m.functions {
        for bb in &f.blocks {
            for stmt in &bb.stmts {
                crate::emit::collect_funcrefs_in_stmt(stmt, &mut addr_taken);
                if let Statement::TableRetainMut { callback, .. }
                | Statement::TablePairMut { callback, .. }
                | Statement::TableForEachPairMut { callback, .. }
                | Statement::ColumnsRetainMut { callback, .. }
                | Statement::ColumnsWithAt { callback, .. } = stmt
                {
                    addr_taken.insert(*callback);
                }
            }
            match &bb.terminator {
                Terminator::Call { callee: Operand::FuncRef(cid), args, .. } => {
                    call_seen.insert(*cid);
                    let entry = call_args
                        .entry(*cid)
                        .or_insert_with(|| vec![None; args.len()]);
                    if entry.len() != args.len() {
                        entry.iter_mut().for_each(|x| *x = Some((i128::MIN, i128::MAX, 0)));
                    } else {
                        for (slot, a) in entry.iter_mut().zip(args) {
                            match (slot.as_mut(), a) {
                                (Some(existing), Operand::Const(c)) => {
                                    if let Some((v, b)) = const_int_bits(c) {
                                        if existing.2 == b {
                                            existing.0 = existing.0.min(v);
                                            existing.1 = existing.1.max(v);
                                        } else {
                                            existing.2 = 0;
                                        }
                                    } else {
                                        existing.2 = 0;
                                    }
                                }
                                (None, Operand::Const(c)) => {
                                    *slot = const_int_bits(c).map(|(v, b)| (v, v, b));
                                }
                                (Some(existing), _) => {
                                    existing.2 = 0;
                                }
                                (None, _) => {
                                    *slot = Some((i128::MIN, i128::MAX, 0));
                                }
                            }
                        }
                    }
                }
                Terminator::Call { callee, args, .. } => {
                    crate::emit::collect_funcrefs_in_operand(callee, &mut addr_taken);
                    for a in args {
                        crate::emit::collect_funcrefs_in_operand(a, &mut addr_taken);
                    }
                }
                Terminator::Branch { cond, .. } => {
                    crate::emit::collect_funcrefs_in_operand(cond, &mut addr_taken);
                }
                Terminator::SwitchInt { discr, .. } => {
                    crate::emit::collect_funcrefs_in_operand(discr, &mut addr_taken);
                }
                Terminator::Return { value, .. } => {
                    crate::emit::collect_funcrefs_in_operand(value, &mut addr_taken);
                }
                Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
            }
        }
    }

    let mut entries: BTreeSet<FuncId> = m.entry_points.iter().copied().collect();
    entries.extend(extra_exports.iter().copied());
    for vt in &m.vtables {
        addr_taken.extend(vt.methods.iter().copied());
        if let Some(df) = vt.drop_fn {
            addr_taken.insert(df);
        }
    }
    addr_taken.extend(m.user_drops.struct_drops.values().copied());
    addr_taken.extend(m.user_drops.enum_drops.values().copied());
    let mut fns = HashMap::with_capacity(n);

    for (fi, f) in m.functions.iter().enumerate() {
        let sum = closure[fi];
        let contract = contracts.get(&f.id);
        let contract_no_alloc = contract
            .is_some_and(|c| c.allocation.value == slime_mir::AllocationFact::NoAlloc);
        let contract_no_susp = contract
            .is_some_and(|c| c.possible_suspension.value == slime_mir::SuspensionFact::NoSuspend);
        let is_pure_acyclic = !recursive[fi]
            && sum.acyclic
            && !sum.has_trap
            && !sum.has_opaque_effect
            && !sum.has_extern_or_indirect
            && !sum.has_sync
            && (contract_no_alloc || contract.is_none())
            && (contract_no_susp || contract.is_none());

        let memory = if !is_pure_acyclic || sum.has_global_write {
            MemoryEffect::Unknown
        } else if !sum.has_global_read && !sum.has_arg_read && !sum.has_arg_write {
            MemoryEffect::None
        } else if !sum.has_global_read && !sum.has_arg_write {
            MemoryEffect::ArgMemRead
        } else if !sum.has_arg_write {
            MemoryEffect::Read
        } else if !sum.has_global_read {
            MemoryEffect::ArgMemReadWrite
        } else {
            MemoryEffect::Unknown
        };

        let willreturn = is_pure_acyclic;
        let nosync = !sum.has_sync && !sum.has_extern_or_indirect;
        let mustprogress = willreturn;
        let speculatable = willreturn && nosync && memory == MemoryEffect::None;

        let escaped = compute_escaped_params(m, f);
        let is_internal = !f.is_pub
            && f.name != "main"
            && !entries.contains(&f.id)
            && !addr_taken.contains(&f.id)
            && f.extern_c.is_none()
            && f.gpu_stage.is_none()
            && f.intrinsic.is_none();

        let mut params = Vec::with_capacity(f.param_count);
        let mut alias_params = Vec::new();
        for (pi, l) in f.param_locals().iter().enumerate() {
            let mut pf = ParamFacts::default();
            if let Type::Ref { mutable, inner } = &l.ty {
                if !native_slice_ref(&l.ty, target) {
                    let (sz, al) = llvm_type_size_align(m, inner, target);
                    pf.nonnull = true;
                    if sz > 0 {
                        pf.dereferenceable = Some(u64::from(sz));
                    }
                    if al > 1 {
                        pf.align = Some(u64::from(al));
                    }
                    let esc = escaped.contains(&l.id);
                    if !esc && !sum.has_extern_or_indirect {
                        pf.nocapture = true;
                    }
                    if !mutable && !esc && !sum.has_extern_or_indirect && !param_is_written(f, l.id) {
                        pf.readonly = true;
                    }
                    let safe_noalias = !esc
                        && !sum.has_extern_or_indirect
                        && !sum.has_opaque_effect
                        && (*mutable || !sum.has_global_write);
                    if safe_noalias {
                        pf.noalias = true;
                        alias_params.push((l.id, *mutable));
                    }
                } else if !escaped.contains(&l.id)
                    && !sum.has_extern_or_indirect
                    && !sum.has_opaque_effect
                    && (*mutable || !sum.has_global_write)
                {
                    alias_params.push((l.id, *mutable));
                }
            } else if is_internal && call_seen.contains(&f.id) {
                if let Some(ranges) = call_args.get(&f.id) {
                    if let Some(Some((lo, hi, bits))) = ranges.get(pi) {
                        if *bits > 0 && lo <= hi {
                            pf.range = Some((*lo, *hi, *bits));
                        }
                    }
                }
            }
            params.push(pf);
        }

        let ff = FnFacts {
            memory,
            willreturn,
            nosync,
            mustprogress,
            speculatable,
            params,
            alias_params,
            defer_canon_nan: compute_defer_canon_nan(m, f),
        };
        fns.insert(f.id, ff);
    }

    ModuleFacts { fns }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brute_force_closure(
        direct: &[DirectSummary],
        callee_lists: &[Vec<FuncId>],
    ) -> (Vec<bool>, Vec<DirectSummary>) {
        let n = direct.len();
        let mut reaches: Vec<HashSet<usize>> = (0..n)
            .map(|i| callee_lists[i].iter().map(|c| c.index()).filter(|&ci| ci < n).collect())
            .collect();
        let mut r_changed = true;
        while r_changed {
            r_changed = false;
            let snap = reaches.clone();
            for i in 0..n {
                for &j in &snap[i] {
                    for &k in &snap[j] {
                        if reaches[i].insert(k) {
                            r_changed = true;
                        }
                    }
                }
            }
        }
        let recursive: Vec<bool> = (0..n)
            .map(|i| reaches[i].contains(&i) || reaches[i].iter().any(|&j| reaches[j].contains(&j)))
            .collect();
        let mut closure = direct.to_vec();
        let mut changed = true;
        let mut iters = 0usize;
        while changed && iters <= n + 1 {
            changed = false;
            iters += 1;
            let snap = closure.clone();
            for i in 0..n {
                for &cid in &callee_lists[i] {
                    let ci = cid.index();
                    if ci == i {
                        continue;
                    }
                    let before = summary_tuple(&closure[i]);
                    let Some(cs) = snap.get(ci) else {
                        closure[i].has_extern_or_indirect = true;
                        closure[i].has_opaque_effect = true;
                        closure[i].has_trap = true;
                        if before != summary_tuple(&closure[i]) {
                            changed = true;
                        }
                        continue;
                    };
                    merge_summary(&mut closure[i], cs);
                    if before != summary_tuple(&closure[i]) {
                        changed = true;
                    }
                }
            }
        }
        (recursive, closure)
    }

    fn summary_tuple(s: &DirectSummary) -> (bool, bool, bool, bool, bool, bool, bool, bool, bool, usize) {
        (
            s.acyclic,
            s.has_trap,
            s.has_global_read,
            s.has_global_write,
            s.has_arg_read,
            s.has_arg_write,
            s.has_opaque_effect,
            s.has_sync,
            s.has_extern_or_indirect,
            s.direct_callees,
        )
    }

    fn next_rand(state: &mut u64) -> u64 {
        let mut x = *state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *state = x;
        x
    }

    #[test]
    fn tarjan_scc_closure_matches_bruteforce_oracle() {
        let (r0, c0) = compute_call_closure(&[], &[]);
        assert!(r0.is_empty() && c0.is_empty());

        let mut seed = 0x51a7_e018_beef_cafe_u64;
        for case in 0..500usize {
            let n = if case < 4 { case + 1 } else { (next_rand(&mut seed) as usize % 18) + 1 };
            let mut direct = Vec::with_capacity(n);
            let mut callee_lists = Vec::with_capacity(n);
            for i in 0..n {
                let mut edges = Vec::new();
                let edge_count = next_rand(&mut seed) as usize % 4;
                for _ in 0..edge_count {
                    // Occasionally emit an out-of-bounds FuncId to test unknown callees.
                    let target = if next_rand(&mut seed) % 19 == 0 {
                        n + (next_rand(&mut seed) as usize % 3)
                    } else {
                        next_rand(&mut seed) as usize % n
                    };
                    edges.push(FuncId(target as u32));
                }
                let bits = next_rand(&mut seed);
                direct.push(DirectSummary {
                    acyclic: bits & 1 != 0,
                    has_trap: bits & 2 != 0,
                    has_global_read: bits & 4 != 0,
                    has_global_write: bits & 8 != 0,
                    has_arg_read: bits & 16 != 0,
                    has_arg_write: bits & 32 != 0,
                    has_opaque_effect: bits & 64 != 0,
                    has_sync: bits & 128 != 0,
                    has_extern_or_indirect: bits & 256 != 0,
                    direct_callees: i + edges.len(),
                });
                callee_lists.push(edges);
            }
            let (exp_rec, exp_cl) = brute_force_closure(&direct, &callee_lists);
            let (got_rec, got_cl) = compute_call_closure(&direct, &callee_lists);
            assert_eq!(got_rec, exp_rec, "case {case} recursive mismatch");
            let exp_t: Vec<_> = exp_cl.iter().map(summary_tuple).collect();
            let got_t: Vec<_> = got_cl.iter().map(summary_tuple).collect();
            assert_eq!(got_t, exp_t, "case {case} closure mismatch");
        }
    }

    #[test]
    fn call_dst_effects_and_clean_group_zero() {
        let sp = slime_mir::Span::synthetic();
        let mut m = Module::new("proved_call_dst");

        let mut id_fn = Function::new("id_i32", Type::I32, sp);
        let id_x = id_fn.add_param("x", Type::I32, false, sp);
        let ib = id_fn.add_block();
        id_fn.entry_block = ib;
        id_fn.block_mut(ib).set_term(Terminator::Return {
            value: Operand::copy_local(id_x),
            span: sp,
        });
        let id_fid = m.add_function(id_fn);

        // *out = id_i32(x) must be ArgMemReadWrite (not ArgMemRead).
        let mut out_fn = Function::new("write_out_via_call", Type::Unit, sp);
        out_fn.is_pub = true;
        let out_p = out_fn.add_param(
            "out",
            Type::Ref {
                inner: Box::new(Type::I32),
                mutable: true,
            },
            false,
            sp,
        );
        let out_x = out_fn.add_param("x", Type::I32, false, sp);
        let ob0 = out_fn.add_block();
        let ob1 = out_fn.add_block();
        out_fn.entry_block = ob0;
        out_fn.block_mut(ob0).set_term(Terminator::Call {
            callee: Operand::FuncRef(id_fid),
            args: vec![Operand::copy_local(out_x)],
            dst: Some(Place {
                local: out_p,
                projections: vec![Projection::Deref],
            }),
            next: ob1,
            span: sp,
        });
        out_fn.block_mut(ob1).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp,
        });
        let out_fid = m.add_function(out_fn);

        // s[i] = id_i32(x) can trap on bounds check so memory effect must stay Unknown.
        let mut slice_fn = Function::new("write_slice_via_call", Type::Unit, sp);
        slice_fn.is_pub = true;
        let s_p = slice_fn.add_param(
            "s",
            Type::Slice {
                elem: Box::new(Type::I32),
                mutable: true,
            },
            false,
            sp,
        );
        let s_i = slice_fn.add_param("i", Type::U64, false, sp);
        let s_x = slice_fn.add_param("x", Type::I32, false, sp);
        let sb0 = slice_fn.add_block();
        let sb1 = slice_fn.add_block();
        slice_fn.entry_block = sb0;
        slice_fn.block_mut(sb0).set_term(Terminator::Call {
            callee: Operand::FuncRef(id_fid),
            args: vec![Operand::copy_local(s_x)],
            dst: Some(Place {
                local: s_p,
                projections: vec![Projection::Index(s_i)],
            }),
            next: sb1,
            span: sp,
        });
        slice_fn.block_mut(sb1).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp,
        });
        let slice_fid = m.add_function(slice_fn);

        let depth_plan = slime_mir::analyze_call_depth(&m, &[], slime_mir::DEFAULT_MAX_CALL_DEPTH);
        let facts = analyze_module(&m, Target::Native, &[], crate::emit::TrapMode::Unreachable, &depth_plan, &[]);
        assert_eq!(facts.fns[&out_fid].memory, MemoryEffect::ArgMemReadWrite);
        assert!(facts.fns[&out_fid].willreturn);
        assert_eq!(facts.fns[&slice_fid].memory, MemoryEffect::Unknown);
        assert!(!facts.fns[&slice_fid].willreturn);

        // Even when every MIR function is pure, attributes #0 must remain effect-free.
        let mut pure_mod = Module::new("pure_only");
        let mut pf = Function::new("pure_id", Type::I32, sp);
        let px = pf.add_param("x", Type::I32, false, sp);
        let pb = pf.add_block();
        pf.entry_block = pb;
        pf.block_mut(pb).set_term(Terminator::Return {
            value: Operand::copy_local(px),
            span: sp,
        });
        let pfid = pure_mod.add_function(pf);
        let pure_depth = slime_mir::analyze_call_depth(&pure_mod, &[], slime_mir::DEFAULT_MAX_CALL_DEPTH);
        let pure_facts = analyze_module(&pure_mod, Target::Native, &[], crate::emit::TrapMode::Unreachable, &pure_depth, &[]);
        let (groups, ir) = pure_facts.assign_attr_groups(&pure_mod, "\"target-cpu\"=\"x86-64\"");
        assert_eq!(ir.lines().next(), Some("attributes #0 = { \"target-cpu\"=\"x86-64\" }"));
        let gid = groups[&pfid];
        assert_ne!(gid, 0);
        assert!(ir.contains(&format!("attributes #{gid} = {{ \"target-cpu\"=\"x86-64\" memory(none)")));
    }
}
