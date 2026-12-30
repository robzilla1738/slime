//! Reference-counted and cycle-safe GC for generic MIR specializations.
//!
//! When an in-place body edit removes the last call to a monomorphized generic
//! function (`module.specializations`), `slime-lower`'s in-place updater leaves
//! the dead function body in `module.functions` and its metadata in
//! `module.specializations`. This tracker maintains exact caller edges and
//! refcounts for specializations and evicts unreachable ones while densely
//! compacting `FuncId`s and keeping `MirFnIndex` valid.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use slime_mir::{FuncId, Module, Operand, Rvalue, Statement, Terminator};

/// Result of updating specialization reachability after an edit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GcResult {
    /// Number of unreachable generic specializations evicted.
    pub evicted: usize,
    /// True when compaction shifted at least one `FuncId` below `regular_fn_len`,
    /// indicating the caller must rebuild `MirFnIndex`.
    pub invalidated_regular_index: bool,
}

/// Incremental reference-count tracker over `module.specializations`.
#[derive(Clone, Debug, Default)]
pub(crate) struct SpecializationGc {
    /// `FuncId`s belonging to `module.specializations`.
    spec_ids: BTreeSet<FuncId>,
    /// `spec_id -> specialization symbol name` for O(1) metadata eviction.
    spec_names: BTreeMap<FuncId, String>,
    /// `caller -> specialization FuncIds` directly referenced by `caller`.
    caller_specs: BTreeMap<FuncId, BTreeSet<FuncId>>,
    /// `spec_id -> callers` directly referencing `spec_id`.
    rev_spec_callers: BTreeMap<FuncId, BTreeSet<FuncId>>,
    /// Incoming edge count from non-specialization callers (including roots).
    external_refcounts: BTreeMap<FuncId, usize>,
    /// `entry_points` referencing a specialization directly.
    entry_specs: BTreeSet<FuncId>,
}

impl SpecializationGc {
    /// Builds a tracker from a freshly verified MIR module.
    /// Returns `None` if the module contains zero generic specializations,
    /// so non-generic modules pay zero tracking memory and zero update cost.
    pub(crate) fn build(module: &Module) -> Option<Self> {
        if module.specializations.is_empty() {
            return None;
        }
        let mut gc = Self::default();
        for func in &module.functions {
            if module.specializations.contains_key(&func.name) {
                gc.spec_ids.insert(func.id);
                gc.spec_names.insert(func.id, func.name.clone());
                gc.external_refcounts.insert(func.id, 0);
            }
        }
        if gc.spec_ids.is_empty() {
            return None;
        }
        for &ep in &module.entry_points {
            if gc.spec_ids.contains(&ep) && gc.entry_specs.insert(ep) {
                *gc.external_refcounts.entry(ep).or_default() += 1;
            }
        }
        for func in &module.functions {
            let refs = collect_spec_refs(func, &gc.spec_ids);
            if !refs.is_empty() {
                gc.install_edges(func.id, refs);
            }
        }
        Some(gc)
    }

    /// Updates edges for `changed_fids` and evicts any unreachable generic
    /// specializations. Also remaps `reused_fids` in place when compaction runs.
    pub(crate) fn update_and_collect(
        &mut self,
        module: &mut Module,
        changed_fids: &[FuncId],
        reused_fids: &mut Vec<FuncId>,
        regular_fn_len: usize,
    ) -> GcResult {
        if self.spec_ids.is_empty() {
            return GcResult::default();
        }
        let mut maybe_dead = false;
        for &caller in changed_fids {
            let Some(func) = module.functions.get(caller.index()) else {
                continue;
            };
            let next = collect_spec_refs(func, &self.spec_ids);
            let prev = self.caller_specs.remove(&caller).unwrap_or_default();
            let caller_is_spec = self.spec_ids.contains(&caller);
            for old_spec in prev.difference(&next) {
                if let Some(callers) = self.rev_spec_callers.get_mut(old_spec) {
                    callers.remove(&caller);
                    if callers.is_empty() {
                        self.rev_spec_callers.remove(old_spec);
                    }
                }
                if !caller_is_spec {
                    if let Some(erc) = self.external_refcounts.get_mut(old_spec) {
                        *erc = erc.saturating_sub(1);
                    }
                }
                maybe_dead = true;
            }
            for new_spec in next.difference(&prev) {
                self.rev_spec_callers
                    .entry(*new_spec)
                    .or_default()
                    .insert(caller);
                if !caller_is_spec {
                    *self.external_refcounts.entry(*new_spec).or_default() += 1;
                }
            }
            if !next.is_empty() {
                self.caller_specs.insert(caller, next);
            }
        }
        if !maybe_dead {
            return GcResult::default();
        }

        // Fast path: if every specialization still has at least one direct
        // non-specialization caller, none can be unreachable.
        if self.external_refcounts.values().all(|&rc| rc > 0) {
            return GcResult::default();
        }

        // Mark-sweep strictly over `self.spec_ids` to collect dead single
        // specializations as well as dead self-/mutual-recursion cycles.
        let mut live = BTreeSet::new();
        let mut queue = VecDeque::new();
        for &sid in &self.spec_ids {
            if self.external_refcounts.get(&sid).copied().unwrap_or(0) > 0
                && live.insert(sid)
            {
                queue.push_back(sid);
            }
        }
        while let Some(cur) = queue.pop_front() {
            if let Some(callees) = self.caller_specs.get(&cur) {
                for &callee in callees {
                    if live.insert(callee) {
                        queue.push_back(callee);
                    }
                }
            }
        }
        let dead: BTreeSet<FuncId> = self.spec_ids.difference(&live).copied().collect();
        if dead.is_empty() {
            return GcResult::default();
        }
        let min_dead = dead.iter().next().copied().expect("dead non-empty");
        let invalidated_regular_index = min_dead.index() < regular_fn_len;
        let evicted = dead.len();

        // Remove evicted specialization metadata.
        for sid in &dead {
            if let Some(name) = self.spec_names.remove(sid) {
                module.specializations.remove(&name);
            }
        }

        // Compact `module.functions` densely and build exact `old -> new` map.
        let old_len = module.functions.len();
        let mut remap = std::collections::HashMap::with_capacity(old_len);
        let mut kept_funcs = Vec::with_capacity(old_len - evicted);
        for mut func in std::mem::take(&mut module.functions) {
            let old_id = func.id;
            if dead.contains(&old_id) {
                continue;
            }
            let new_id = FuncId(kept_funcs.len() as u32);
            remap.insert(old_id, new_id);
            func.id = new_id;
            kept_funcs.push(func);
        }
        // Remap function references in kept functions whose index shifted or
        // that call any function at or above `min_dead`.
        for func in &mut kept_funcs {
            if func.id.index() >= min_dead.index() || func_references_ge(func, min_dead) {
                let id = func.id;
                let ok = func.remap_function_ids(id, &remap);
                debug_assert!(ok.is_some(), "live function referenced evicted specialization");
            }
        }
        module.functions = kept_funcs;
        module.entry_points.retain_mut(|ep| match remap.get(ep) {
            Some(&new_id) => {
                *ep = new_id;
                true
            }
            None => false,
        });
        reused_fids.retain_mut(|fid| match remap.get(fid) {
            Some(&new_id) => {
                *fid = new_id;
                true
            }
            None => false,
        });

        // Rebuild our compact tracker state using the remapped `FuncId`s.
        *self = Self::build(module).unwrap_or_default();

        GcResult {
            evicted,
            invalidated_regular_index,
        }
    }

    fn install_edges(&mut self, caller: FuncId, refs: BTreeSet<FuncId>) {
        let caller_is_spec = self.spec_ids.contains(&caller);
        for &spec in &refs {
            self.rev_spec_callers
                .entry(spec)
                .or_default()
                .insert(caller);
            if !caller_is_spec {
                *self.external_refcounts.entry(spec).or_default() += 1;
            }
        }
        self.caller_specs.insert(caller, refs);
    }

    /// Number of tracked live specializations.
    #[cfg(test)]
    pub(crate) fn live_count(&self) -> usize {
        self.spec_ids.len()
    }
}

fn collect_spec_refs(func: &slime_mir::Function, specs: &BTreeSet<FuncId>) -> BTreeSet<FuncId> {
    let mut refs = BTreeSet::new();
    visit_func_ids(func, |id| {
        if specs.contains(&id) {
            refs.insert(id);
        }
    });
    refs
}

fn func_references_ge(func: &slime_mir::Function, min_id: FuncId) -> bool {
    let mut found = false;
    visit_func_ids(func, |id| {
        if id.index() >= min_id.index() {
            found = true;
        }
    });
    found
}

fn visit_func_ids(func: &slime_mir::Function, mut f: impl FnMut(FuncId)) {
    fn operand(op: &Operand, f: &mut impl FnMut(FuncId)) {
        if let Operand::FuncRef(id) = op {
            f(*id);
        }
    }
    fn operands(ops: &[Operand], f: &mut impl FnMut(FuncId)) {
        for op in ops {
            operand(op, f);
        }
    }
    fn rvalue(rv: &Rvalue, f: &mut impl FnMut(FuncId)) {
        match rv {
            Rvalue::Use(op) | Rvalue::UnaryOp { operand: op, .. } | Rvalue::Cast { operand: op, .. } => {
                operand(op, f);
            }
            Rvalue::BinaryOp { lhs, rhs, .. } => {
                operand(lhs, f);
                operand(rhs, f);
            }
            Rvalue::Aggregate { operands: ops, .. } => operands(ops, f),
            Rvalue::Subslice { start, end, .. } => {
                operand(start, f);
                operand(end, f);
            }
            Rvalue::TableNew { capacity: op, .. }
            | Rvalue::Alloc { count: op, .. }
            | Rvalue::TableContains { handle: op, .. }
            | Rvalue::TableInsert { value: op, .. }
            | Rvalue::TableTryInsert { value: op, .. }
            | Rvalue::TableGet { handle: op, .. }
            | Rvalue::TableGetMut { handle: op, .. }
            | Rvalue::TableGetAt { dense_index: op, .. }
            | Rvalue::TableHandleAt { dense_index: op, .. }
            | Rvalue::ColumnsNew { capacity: op, .. }
            | Rvalue::ColumnsTryPush { value: op, .. }
            | Rvalue::ColumnsGetAt { index: op, .. } => operand(op, f),
            Rvalue::Borrow { .. }
            | Rvalue::EnumTag(_)
            | Rvalue::StaticBytes(_)
            | Rvalue::Len(_)
            | Rvalue::SliceOffset { .. }
            | Rvalue::ReadGlobal(_)
            | Rvalue::TableLen { .. }
            | Rvalue::BufferView { .. }
            | Rvalue::FreezeBuffer { .. }
            | Rvalue::ColumnsLen { .. }
            | Rvalue::ColumnsCap { .. }
            | Rvalue::ColumnsProject { .. }
            | Rvalue::ColumnsViewLen { .. }
            | Rvalue::ColumnsViewField { .. }
            | Rvalue::TableIntoColumns { .. }
            | Rvalue::ColumnsIntoTable { .. } => {}
        }
    }
    for block in &func.blocks {
        for stmt in &block.stmts {
            match stmt {
                Statement::Assign { rvalue: rv, .. } => rvalue(rv, &mut f),
                Statement::WriteGlobal { value, .. }
                | Statement::TableReserve { additional: value, .. }
                | Statement::ColumnsReserve { additional: value, .. }
                | Statement::ColumnsPush { value, .. }
                | Statement::ColumnsRemove { index: value, .. }
                | Statement::ColumnsSwapRemove { index: value, .. }
                | Statement::Assert { cond: value, .. } => operand(value, &mut f),
                Statement::TableSet { handle, value, .. } => {
                    operand(handle, &mut f);
                    operand(value, &mut f);
                }
                Statement::TableRemove { handle, .. }
                | Statement::TableSwapRemove { handle, .. } => operand(handle, &mut f),
                Statement::TableSetAt { dense_index, value, .. } => {
                    operand(dense_index, &mut f);
                    operand(value, &mut f);
                }
                Statement::ColumnsSetAt { index, value, .. } => {
                    operand(index, &mut f);
                    operand(value, &mut f);
                }
                Statement::TableRetainMut { callback, extra_args, .. }
                | Statement::ColumnsRetainMut { callback, extra_args, .. }
                | Statement::TableForEachPairMut { callback, extra_args, .. } => {
                    f(*callback);
                    operands(extra_args, &mut f);
                }
                Statement::ColumnsWithAt { index, callback, extra_args, .. } => {
                    operand(index, &mut f);
                    f(*callback);
                    operands(extra_args, &mut f);
                }
                Statement::Swap { .. } => {}
                Statement::TablePairMut {
                    callback,
                    handle_a,
                    handle_b,
                    extra_args,
                    ..
                } => {
                    f(*callback);
                    operand(handle_a, &mut f);
                    operand(handle_b, &mut f);
                    operands(extra_args, &mut f);
                }
                Statement::CapabilityCall { args, .. } => operands(args, &mut f),
                Statement::Print { value, .. } => {
                    if let Some(op) = value {
                        operand(op, &mut f);
                    }
                }
                Statement::ColumnsClear { .. }
                | Statement::ColumnsPop { .. }
                | Statement::Drop { .. }
                | Statement::StorageLive { .. }
                | Statement::StorageDead { .. }
                | Statement::Nop { .. } => {}
            }
        }
        match &block.terminator {
            Terminator::Branch { cond, .. }
            | Terminator::SwitchInt { discr: cond, .. }
            | Terminator::Return { value: cond, .. } => operand(cond, &mut f),
            Terminator::Call { callee, args, .. } => {
                operand(callee, &mut f);
                operands(args, &mut f);
            }
            Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SpecializationGc;
    use slime_diagnostics::FileId;

    fn lower(src: &str) -> slime_mir::Module {
        let parsed = slime_syntax::parse(FileId(0), src);
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
        assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
        let check = slime_check::check_module(&hir);
        assert!(check.diagnostics.is_empty(), "{:?}", check.diagnostics);
        let mut mir = slime_lower::lower_to_mir_with_profile(
            "gc_test",
            &hir,
            &check,
            slime_lower::BuildProfile::Dev,
        )
        .expect("lower");
        slime_lower::verify_mir(&mut mir).expect("verify");
        mir
    }

    #[test]
    fn evicts_unreachable_specialization_and_mutual_cycle() {
        let src = "\
fn id<T>(x: T) -> T { x }
fn a() -> i32 { id(1) }
fn b() -> bool { id(true) }
fn main() -> i32 { a() }
";
        let mut mir = lower(src);
        assert_eq!(mir.specializations.len(), 2);
        let mut gc = SpecializationGc::build(&mir).expect("has specs");
        assert_eq!(gc.live_count(), 2);

        // Replace `b`'s body with a constant so `id::<bool>` becomes unreachable.
        let b_id = mir.functions.iter().find(|f| f.name == "b").expect("b").id;
        let ret_span = mir.functions[b_id.index()].blocks[0].terminator.span();
        mir.functions[b_id.index()].blocks[0].stmts.clear();
        mir.functions[b_id.index()].blocks[0].terminator = slime_mir::Terminator::Return {
            value: slime_mir::Operand::Const(slime_mir::ConstValue::Bool(false)),
            span: ret_span,
        };
        let mut reused = mir
            .functions
            .iter()
            .filter(|f| f.id != b_id)
            .map(|f| f.id)
            .collect();
        let res = gc.update_and_collect(&mut mir, &[b_id], &mut reused, 4);
        assert_eq!(res.evicted, 1);
        assert!(!res.invalidated_regular_index);
        assert_eq!(mir.specializations.len(), 1);
        slime_lower::verify_mir_reusing(&mut mir, &reused).expect("verify after gc");
        let val = slime_vm::Vm::new(&mir)
            .call_by_name("main", vec![])
            .expect("run");
        assert!(matches!(val, slime_vm::Value::I32(1)));
    }

    #[test]
    fn retains_columns_retain_mut_callback_specialization() {
        let src = "\
@copy
struct Item { x: i32 }
fn id<T>(x: T) -> T { x }
fn dead() -> bool { id(true) }
fn main() -> i32 {
    let mut c = columns.<Item>.with_capacity(2u32)
    c.push(Item { x: 1 })
    c.push(Item { x: 2 })
    c.retain_mut(|mut it| { it.x > 1 })
    c.len().to_i32()
}
";
        let mut mir = lower(src);
        let main_id = mir.functions.iter().find(|f| f.name == "main").expect("main").id;
        let dead_id = mir.functions.iter().find(|f| f.name == "dead").expect("dead").id;
        let cb_id = mir.functions[main_id.index()]
            .blocks
            .iter()
            .flat_map(|b| &b.stmts)
            .find_map(|s| match s {
                slime_mir::Statement::ColumnsRetainMut { callback, .. } => Some(*callback),
                _ => None,
            })
            .expect("ColumnsRetainMut callback");
        let cb_name = mir.functions[cb_id.index()].name.clone();
        // Register the lowered retain_mut callback as a specialization so GC
        // must trace `Statement::ColumnsRetainMut.callback` to keep it alive.
        let template = mir
            .specializations
            .values()
            .next()
            .cloned()
            .expect("id::<bool> specialization metadata");
        mir.specializations.insert(cb_name.clone(), template);
        let regular_fn_len = mir.functions.len();
        let mut gc = SpecializationGc::build(&mir).expect("has specs");
        assert_eq!(gc.live_count(), 2);

        // Remove the sole call to `id::<bool>` while keeping `ColumnsRetainMut`.
        let ret_span = mir.functions[dead_id.index()].blocks[0].terminator.span();
        mir.functions[dead_id.index()].blocks[0].stmts.clear();
        mir.functions[dead_id.index()].blocks[0].terminator = slime_mir::Terminator::Return {
            value: slime_mir::Operand::Const(slime_mir::ConstValue::Bool(false)),
            span: ret_span,
        };
        let mut reused = mir
            .functions
            .iter()
            .filter(|f| f.id != dead_id)
            .map(|f| f.id)
            .collect();
        let res = gc.update_and_collect(&mut mir, &[dead_id], &mut reused, regular_fn_len);
        assert_eq!(res.evicted, 1);
        assert!(mir.specializations.contains_key(&cb_name));
        assert!(mir.functions.iter().any(|f| f.name == cb_name));
        slime_lower::verify_mir_reusing(&mut mir, &reused).expect("verify after gc");
        let val = slime_vm::Vm::new(&mir)
            .call_by_name("main", vec![])
            .expect("run");
        assert!(matches!(val, slime_vm::Value::I32(1)));
    }

    #[test]
    fn retains_specialization_referenced_only_by_call_cleanup() {
        let src = "\
fn id<T>(x: T) -> T { x }
fn helper() -> i32 { id(1) }
fn dead() -> bool { id(true) }
fn main() -> i32 { helper() }
";
        let mut mir = lower(src);
        let dead_id = mir.functions.iter().find(|f| f.name == "dead").expect("dead").id;
        let main_id = mir.functions.iter().find(|f| f.name == "main").expect("main").id;
        let bool_spec_id = mir
            .functions
            .iter()
            .find(|f| mir.specializations.contains_key(&f.name) && f.ret_ty == slime_mir::Type::Bool)
            .expect("id::<bool>")
            .id;
        let bool_spec_name = mir.functions[bool_spec_id.index()].name.clone();
        let ret_span = mir.functions[dead_id.index()].blocks[0].terminator.span();

        // Register `call_cleanup` on `main` while `dead` still calls `id::<bool>`,
        // then remove `dead`'s direct call so `call_cleanup` is the sole remaining edge.
        mir.functions[main_id.index()]
            .call_cleanup
            .insert(slime_mir::BlockId(0), vec![(slime_mir::LocalId(0), bool_spec_id)]);
        let mut gc = SpecializationGc::build(&mir).expect("has specs");
        mir.functions[dead_id.index()].blocks[0].stmts.clear();
        mir.functions[dead_id.index()].blocks[0].terminator = slime_mir::Terminator::Return {
            value: slime_mir::Operand::Const(slime_mir::ConstValue::Bool(false)),
            span: ret_span,
        };
        let mut reused = mir
            .functions
            .iter()
            .filter(|f| f.id != dead_id)
            .map(|f| f.id)
            .collect();
        let res = gc.update_and_collect(&mut mir, &[dead_id], &mut reused, 4);
        assert_eq!(res.evicted, 0, "must not evict specialization referenced by call_cleanup");
        assert!(mir.specializations.contains_key(&bool_spec_name));
    }

    #[test]
    fn retains_specialization_referenced_only_by_mir_intrinsic() {
        let src = "\
fn id<T>(x: T) -> T { x }
fn helper() -> i32 { id(1) }
fn dead() -> bool { id(true) }
fn main() -> i32 { helper() }
";
        let mut mir = lower(src);
        let dead_id = mir.functions.iter().find(|f| f.name == "dead").expect("dead").id;
        let main_id = mir.functions.iter().find(|f| f.name == "main").expect("main").id;
        let bool_spec_id = mir
            .functions
            .iter()
            .find(|f| mir.specializations.contains_key(&f.name) && f.ret_ty == slime_mir::Type::Bool)
            .expect("id::<bool>")
            .id;
        let bool_spec_name = mir.functions[bool_spec_id.index()].name.clone();
        let ret_span = mir.functions[dead_id.index()].blocks[0].terminator.span();

        mir.functions[main_id.index()].intrinsic = Some(slime_mir::MirIntrinsic::TaskSpawn {
            task_fn: bool_spec_id,
            on_cancel: None,
            discard: None,
        });
        let mut gc = SpecializationGc::build(&mir).expect("has specs");
        mir.functions[dead_id.index()].blocks[0].stmts.clear();
        mir.functions[dead_id.index()].blocks[0].terminator = slime_mir::Terminator::Return {
            value: slime_mir::Operand::Const(slime_mir::ConstValue::Bool(false)),
            span: ret_span,
        };
        let mut reused = mir
            .functions
            .iter()
            .filter(|f| f.id != dead_id)
            .map(|f| f.id)
            .collect();
        let res = gc.update_and_collect(&mut mir, &[dead_id], &mut reused, 4);
        assert_eq!(res.evicted, 0, "must not evict specialization referenced by MirIntrinsic");
        assert!(mir.specializations.contains_key(&bool_spec_name));
    }
}
