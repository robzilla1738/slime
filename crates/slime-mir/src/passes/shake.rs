use std::collections::{BTreeSet, HashSet, VecDeque};

use crate::ir::{AggregateKind, Module, Operand, Rvalue, Statement, Terminator};
use crate::types::{
    ElemTypeId, EnumId, ExternFnId, FuncId, FuncSigId, GlobalId, StructId, TableId, Type,
    VtableId,
};

#[path = "shake/remap.rs"]
mod remap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShakeStats {
    pub funcs_before: usize,
    pub funcs_after: usize,
    pub globals_before: usize,
    pub globals_after: usize,
    pub structs_before: usize,
    pub structs_after: usize,
    pub enums_before: usize,
    pub enums_after: usize,
}

/// Whole-program reachability tree-shaker.
/// Eliminates unreachable functions, globals, structs, enums, tables, and
/// function signatures while densely remapping all IDs.
pub fn tree_shake(module: &Module, explicit_roots: &[FuncId]) -> (Module, ShakeStats) {
    let marks = mark_reachable(module, explicit_roots);
    remap::rebuild_module(
        module,
        &marks.roots,
        marks.live_funcs,
        marks.live_globals,
        marks.live_structs,
        marks.live_enums,
        marks.live_table_types,
        marks.live_tables,
        marks.live_sigs,
        marks.live_vtables,
        marks.live_externs,
        marks.live_spans,
        marks.live_asset_spans,
        marks.live_slice_elems,
    )
}

/// Iterate the same live functions as [`tree_shake`] without rebuilding a
/// module or renumbering its IDs. These are references to the input MIR.
pub fn reachable_functions<'a>(
    module: &'a Module,
    explicit_roots: &[FuncId],
) -> impl Iterator<Item = &'a crate::Function> {
    mark_reachable(module, explicit_roots)
        .live_funcs
        .into_iter()
        .map(|id| &module.functions[id.index()])
}

struct Marks {
    roots: Vec<FuncId>,
    live_funcs: BTreeSet<FuncId>,
    live_globals: BTreeSet<GlobalId>,
    live_structs: BTreeSet<StructId>,
    live_enums: BTreeSet<EnumId>,
    live_table_types: BTreeSet<ElemTypeId>,
    live_tables: BTreeSet<TableId>,
    live_sigs: BTreeSet<FuncSigId>,
    live_vtables: BTreeSet<VtableId>,
    live_externs: BTreeSet<ExternFnId>,
    live_spans: BTreeSet<crate::Span>,
    live_asset_spans: BTreeSet<crate::Span>,
    live_slice_elems: HashSet<Type>,
}

fn mark_reachable(module: &Module, explicit_roots: &[FuncId]) -> Marks {
    let mut roots: Vec<FuncId> = if !explicit_roots.is_empty() {
        explicit_roots.to_vec()
    } else if !module.entry_points.is_empty() {
        module.entry_points.clone()
    } else {
        module
            .functions
            .iter()
            .filter(|f| {
                f.is_pub
                    || f.is_step
                    || f.is_render
                    || f.gpu_stage.is_some()
                    || f.name == "main"
            })
            .map(|f| f.id)
            .collect()
    };
    roots.sort();
    roots.dedup();

    let mut live_funcs = BTreeSet::new();
    let mut live_globals = BTreeSet::new();
    let mut live_structs = BTreeSet::new();
    let mut live_enums = BTreeSet::new();
    let mut live_table_types = BTreeSet::new();
    let mut live_tables = BTreeSet::new();
    let mut live_sigs = BTreeSet::new();
    let mut live_vtables = BTreeSet::new();
    let mut live_externs = BTreeSet::new();
    let mut live_spans = BTreeSet::new();
    let mut live_asset_spans = BTreeSet::new();
    let mut live_slice_elems = HashSet::new();
    let mut external_fat_structs = BTreeSet::new();
    let mut pending_fat_calls = Vec::new();
    let mut marked_all_vtables = false;

    let mut queue = VecDeque::new();
    for r in &roots {
        if r.index() < module.functions.len() && live_funcs.insert(*r) {
            let rf = &module.functions[r.index()];
            for p in rf.param_locals() {
                collect_fat_structs_in_type(module, &p.ty, &mut external_fat_structs, &mut HashSet::new());
            }
            if rf.is_step || rf.is_render || rf.is_world_ctor {
                if let Some(wid) = module.world_type {
                    mark_struct(
                        module,
                        wid,
                        &mut live_structs,
                        &mut live_enums,
                        &mut live_table_types,
                        &mut live_tables,
                        &mut live_sigs,
                        &mut live_slice_elems,
                    );
                }
            }
            queue.push_back(*r);
        }
    }

    loop {
        if !module.user_drops.is_empty() {
            let mut drop_roots = Vec::new();
            for (&sid, &df) in &module.user_drops.struct_drops {
                if live_structs.contains(&sid) && df.index() < module.functions.len() && live_funcs.insert(df) {
                    drop_roots.push(df);
                }
            }
            for (&eid, &df) in &module.user_drops.enum_drops {
                if live_enums.contains(&eid) && df.index() < module.functions.len() && live_funcs.insert(df) {
                    drop_roots.push(df);
                }
            }
            for (&(owner, _, _), entries) in &module.user_drops.stmt_trap_cleanup {
                if live_funcs.contains(&owner) {
                    for &(_, df) in entries {
                        if df.index() < module.functions.len() && live_funcs.insert(df) {
                            drop_roots.push(df);
                        }
                    }
                }
            }
            for df in drop_roots {
                queue.push_back(df);
            }
        }
        while let Some(fid) = queue.pop_front() {
            let f = &module.functions[fid.index()];
            live_spans.insert(f.span);
            for l in &f.locals {
                mark_type(
                    module,
                    &l.ty,
                    &mut live_structs,
                    &mut live_enums,
                    &mut live_table_types,
                    &mut live_tables,
                    &mut live_sigs,
                    &mut live_slice_elems,
                );
            }
            mark_type(
                module,
                &f.ret_ty,
                &mut live_structs,
                &mut live_enums,
                &mut live_table_types,
                &mut live_tables,
                &mut live_sigs,
                &mut live_slice_elems,
            );

            let mut visit_op = |op: &Operand| {
                if let Operand::FuncRef(callee) = op {
                    if callee.index() < module.functions.len() && live_funcs.insert(*callee) {
                        queue.push_back(*callee);
                    }
                }
            };

            for &(_, drop_fn) in f.call_cleanup.values().flatten() {
                visit_op(&Operand::FuncRef(drop_fn));
            }
            if let Some(eid) = f.extern_c {
                if live_externs.insert(eid) {
                    if let Some(ext) = module.extern_fns.get(eid.index()) {
                        let mut seen = HashSet::new();
                        collect_fat_structs_in_type(module, &ext.ret, &mut external_fat_structs, &mut seen);
                        for p in &ext.params {
                            collect_fat_structs_in_type(module, p, &mut external_fat_structs, &mut seen);
                        }
                    }
                }
            }
            if let Some(intr) = &f.intrinsic {
                use crate::ir::MirIntrinsic;
                match intr {
                    MirIntrinsic::SharedNew { inner_ty, shared_struct }
                    | MirIntrinsic::SharedGet { inner_ty, shared_struct } => {
                        mark_type(module, inner_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                        mark_struct(module, *shared_struct, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                    }
                    MirIntrinsic::SharedDrop { inner_ty, shared_struct, drop_fn } => {
                        mark_type(module, inner_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                        mark_struct(module, *shared_struct, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                        if let Some(df) = drop_fn {
                            visit_op(&Operand::FuncRef(*df));
                        }
                    }
                    MirIntrinsic::OnceGet { init_fn, elem_ty, drop_fn, .. } => {
                        mark_type(module, elem_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                        visit_op(&Operand::FuncRef(*init_fn));
                        if let Some(df) = drop_fn {
                            visit_op(&Operand::FuncRef(*df));
                        }
                    }
                    MirIntrinsic::SharedClone { shared_struct }
                    | MirIntrinsic::SharedRefCount { shared_struct }
                    | MirIntrinsic::WeakClone { weak_struct: shared_struct }
                    | MirIntrinsic::WeakUpgrade { weak_struct: shared_struct }
                    | MirIntrinsic::WeakStrongCount { weak_struct: shared_struct }
                    | MirIntrinsic::WeakWeakCount { weak_struct: shared_struct }
                    | MirIntrinsic::WeakDrop { weak_struct: shared_struct } => {
                        mark_struct(module, *shared_struct, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                    }
                    MirIntrinsic::WeakDowngrade { shared_struct, weak_struct } => {
                        mark_struct(module, *shared_struct, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                        mark_struct(module, *weak_struct, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                    }
                    MirIntrinsic::FatPtrMake { fat_struct, vtable, data_ty, .. } => {
                        mark_struct(module, *fat_struct, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                        mark_type(module, data_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                        if live_vtables.insert(*vtable) {
                            if let Some(vt) = module.vtables.get(vtable.index()) {
                                mark_type(module, &vt.concrete_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                                if let Some(df) = vt.drop_fn {
                                    visit_op(&Operand::FuncRef(df));
                                }
                                for &mf in &vt.methods {
                                    visit_op(&Operand::FuncRef(mf));
                                }
                            }
                        }
                    }
                    MirIntrinsic::FatPtrCall { fat_struct, .. }
                    | MirIntrinsic::FatPtrClone { fat_struct }
                    | MirIntrinsic::FatPtrDrop { fat_struct } => {
                        mark_struct(module, *fat_struct, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                        pending_fat_calls.push(*fat_struct);
                    }
                    MirIntrinsic::ChanNew { elem_ty }
                    | MirIntrinsic::ChanNewRendezvous { elem_ty }
                    | MirIntrinsic::ChanSend { elem_ty }
                    | MirIntrinsic::ChanTrySendOwned { elem_ty }
                    | MirIntrinsic::ChanRecv { elem_ty }
                    | MirIntrinsic::ChanTryRecv { elem_ty }
                    | MirIntrinsic::ChanRecvState { elem_ty }
                    | MirIntrinsic::ChanRecvWait { elem_ty }
                    | MirIntrinsic::ChanSendWait { elem_ty }
                    | MirIntrinsic::NetWait { elem_ty }
                    | MirIntrinsic::LockNew { elem_ty } => {
                        mark_type(module, elem_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                    }
                    MirIntrinsic::OnceLockNew { elem_ty, once_struct }
                    | MirIntrinsic::OnceLockCommit { elem_ty, once_struct }
                    | MirIntrinsic::OnceLockRead { elem_ty, once_struct } => {
                        mark_type(module, elem_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                        mark_struct(module, *once_struct, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                    }
                    MirIntrinsic::OnceLockDrop { elem_ty, once_struct, drop_fn } => {
                        mark_type(module, elem_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                        mark_struct(module, *once_struct, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                        if let Some(df) = drop_fn {
                            visit_op(&Operand::FuncRef(*df));
                        }
                    }
                    MirIntrinsic::OnceLockClone { once_struct }
                    | MirIntrinsic::OnceLockIsInit { once_struct }
                    | MirIntrinsic::OnceLockBegin { once_struct }
                    | MirIntrinsic::OnceLockAbort { once_struct } => {
                        mark_struct(module, *once_struct, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                    }
                    MirIntrinsic::LockSet { elem_ty, drop_fn }
                    | MirIntrinsic::LockDrop { elem_ty, drop_fn } => {
                        mark_type(module, elem_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                        if let Some(df) = drop_fn {
                            visit_op(&Operand::FuncRef(*df));
                        }
                    }
                    MirIntrinsic::LockWith { elem_ty, callback } => {
                        mark_type(module, elem_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                        visit_op(&Operand::FuncRef(*callback));
                    }
                    MirIntrinsic::TaskScopeRun { tasks, on_cancel } => {
                        for &fid in tasks.iter().chain(on_cancel.iter()) {
                            visit_op(&Operand::FuncRef(fid));
                        }
                    }
                    MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard } => {
                        visit_op(&Operand::FuncRef(*task_fn));
                        for c in on_cancel.iter().chain(discard) {
                            visit_op(&Operand::FuncRef(*c));
                        }
                    }
                    MirIntrinsic::ParForReduce { elem_ty, map_leaf, merge, disjoint_writes } => {
                        mark_type(module, elem_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                        if let Some(meta) = disjoint_writes {
                            mark_type(module, &Type::Struct(meta.env_struct), &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                        }
                        visit_op(&Operand::FuncRef(*map_leaf));
                        visit_op(&Operand::FuncRef(*merge));
                    }
                    MirIntrinsic::ExternCall { extern_id, args } => {
                        if live_externs.insert(*extern_id) {
                            if let Some(ext) = module.extern_fns.get(extern_id.index()) {
                                let mut seen = HashSet::new();
                                collect_fat_structs_in_type(module, &ext.ret, &mut external_fat_structs, &mut seen);
                                for p in &ext.params {
                                    collect_fat_structs_in_type(module, p, &mut external_fat_structs, &mut seen);
                                }
                            }
                        }
                        for mode in args {
                            match mode {
                                crate::ir::ExternArgMode::Slice { elem, .. }
                                | crate::ir::ExternArgMode::ScalarRef { elem, .. } => {
                                    mark_type(module, elem, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                                }
                                crate::ir::ExternArgMode::Direct => {}
                            }
                        }
                    }
                    MirIntrinsic::AtomicU64New
                    | MirIntrinsic::AtomicU64Load
                    | MirIntrinsic::AtomicU64Store
                    | MirIntrinsic::AtomicU64FetchAdd
                    | MirIntrinsic::AtomicU64CompareExchange
                    | MirIntrinsic::AtomicU64Drop
                    | MirIntrinsic::AtomicBoolNew
                    | MirIntrinsic::AtomicBoolLoad
                    | MirIntrinsic::AtomicBoolStore
                    | MirIntrinsic::AtomicBoolSwap
                    | MirIntrinsic::AtomicBoolDrop
                    | MirIntrinsic::ChanClose
                    | MirIntrinsic::ChanStat
                    | MirIntrinsic::ChanDrop
                    | MirIntrinsic::LockAcquire
                    | MirIntrinsic::LockRelease
                    | MirIntrinsic::LockClone
                    | MirIntrinsic::LockRefCount
                    | MirIntrinsic::HandleSlot { .. }
                    | MirIntrinsic::TaskScopeNew
                    | MirIntrinsic::TaskScopeSetLimit
                    | MirIntrinsic::TaskScopeSetDeadline
                    | MirIntrinsic::TaskScopeCancel
                    | MirIntrinsic::TaskScopeStat
                    | MirIntrinsic::HeapAllocs | MirIntrinsic::HeapBytes | MirIntrinsic::BufferCopies | MirIntrinsic::VmSteps
                    | MirIntrinsic::ChanSelectWait
                    | MirIntrinsic::TaskScopeJoin
                    | MirIntrinsic::FAsinF32
                    | MirIntrinsic::FAcosF32
                    | MirIntrinsic::FAsinF64
                    | MirIntrinsic::FAcosF64
                    | MirIntrinsic::SecretMarkBuf => {}
                }
            }

            for block in &f.blocks {
                for stmt in &block.stmts {
                    live_spans.insert(stmt.span());
                    match stmt {
                        Statement::Assign { rvalue, span, .. } => match rvalue {
                            Rvalue::Use(op)
                            | Rvalue::UnaryOp { operand: op, .. }
                            | Rvalue::Cast { operand: op, .. }
                            | Rvalue::TableContains { handle: op, .. }
                            | Rvalue::TableInsert { value: op, .. }
                            | Rvalue::TableGet { handle: op, .. }
                            | Rvalue::TableGetMut { handle: op, .. }
                            | Rvalue::TableGetAt { dense_index: op, .. }
                            | Rvalue::TableHandleAt { dense_index: op, .. }
                            | Rvalue::ColumnsGetAt { index: op, .. } => visit_op(op),
                            Rvalue::TableTryInsert {
                                value: op,
                                result_enum,
                                ..
                            } => {
                                visit_op(op);
                                mark_enum(
                                    module,
                                    *result_enum,
                                    &mut live_structs,
                                    &mut live_enums,
                                    &mut live_table_types,
                                    &mut live_tables,
                                    &mut live_sigs,
                                    &mut live_slice_elems,
                                );
                            }
                            Rvalue::TableNew {
                                table_id, capacity, ..
                            } => {
                                if live_tables.insert(*table_id) {
                                    if let Some(td) = module.tables.get(table_id.index()) {
                                        mark_table_type(
                                            module,
                                            td.elem_type,
                                            &mut live_structs,
                                            &mut live_enums,
                                            &mut live_table_types,
                                            &mut live_tables,
                                            &mut live_sigs,
                                            &mut live_slice_elems,
                                        );
                                    }
                                }
                                visit_op(capacity);
                            }
                            Rvalue::ColumnsNew {
                                elem_type, capacity, ..
                            } => {
                                mark_table_type(
                                    module,
                                    *elem_type,
                                    &mut live_structs,
                                    &mut live_enums,
                                    &mut live_table_types,
                                    &mut live_tables,
                                    &mut live_sigs,
                                    &mut live_slice_elems,
                                );
                                visit_op(capacity);
                            }
                            Rvalue::ColumnsTryPush {
                                value: op,
                                result_enum,
                                ..
                            } => {
                                visit_op(op);
                                mark_enum(
                                    module,
                                    *result_enum,
                                    &mut live_structs,
                                    &mut live_enums,
                                    &mut live_table_types,
                                    &mut live_tables,
                                    &mut live_sigs,
                                    &mut live_slice_elems,
                                );
                            }
                            Rvalue::ColumnsIntoTable { table_id, .. } => {
                                if live_tables.insert(*table_id) {
                                    if let Some(td) = module.tables.get(table_id.index()) {
                                        mark_table_type(
                                            module,
                                            td.elem_type,
                                            &mut live_structs,
                                            &mut live_enums,
                                            &mut live_table_types,
                                            &mut live_tables,
                                            &mut live_sigs,
                                            &mut live_slice_elems,
                                        );
                                    }
                                }
                            }
                            Rvalue::BinaryOp { lhs, rhs, .. } => {
                                visit_op(lhs);
                                visit_op(rhs);
                            }
                            Rvalue::Aggregate { kind, operands } => {
                                match kind {
                                    AggregateKind::Struct(sid) => mark_struct(
                                        module,
                                        *sid,
                                        &mut live_structs,
                                        &mut live_enums,
                                        &mut live_table_types,
                                        &mut live_tables,
                                        &mut live_sigs,
                                        &mut live_slice_elems,
                                    ),
                                    AggregateKind::Enum { enum_id, .. } => mark_enum(
                                        module,
                                        *enum_id,
                                        &mut live_structs,
                                        &mut live_enums,
                                        &mut live_table_types,
                                        &mut live_tables,
                                        &mut live_sigs,
                                        &mut live_slice_elems,
                                    ),
                                    AggregateKind::Array(t) => mark_type(
                                        module,
                                        t,
                                        &mut live_structs,
                                        &mut live_enums,
                                        &mut live_table_types,
                                        &mut live_tables,
                                        &mut live_sigs,
                                        &mut live_slice_elems,
                                    ),
                                    _ => {}
                                }
                                for op in operands {
                                    visit_op(op);
                                }
                            }
                            Rvalue::ReadGlobal(gid) => {
                                if live_globals.insert(*gid) {
                                    if let Some(g) = module.globals.get(gid.index()) {
                                        mark_type(
                                            module,
                                            &g.ty,
                                            &mut live_structs,
                                            &mut live_enums,
                                            &mut live_table_types,
                                            &mut live_tables,
                                            &mut live_sigs,
                                            &mut live_slice_elems,
                                        );
                                    }
                                }
                            }
                            Rvalue::Alloc { ty, count } => {
                                mark_type(
                                    module,
                                    ty,
                                    &mut live_structs,
                                    &mut live_enums,
                                    &mut live_table_types,
                                    &mut live_tables,
                                    &mut live_sigs,
                                    &mut live_slice_elems,
                                );
                                visit_op(count);
                            }
                            Rvalue::Subslice { start, end, .. } => {
                                visit_op(start);
                                visit_op(end);
                            }
                            Rvalue::StaticBytes(_) => {
                                live_asset_spans.insert(*span);
                            }
                            Rvalue::Borrow { .. }
                            | Rvalue::EnumTag(_)
                            | Rvalue::HandleParts(_)
                            | Rvalue::Len(_)
                            | Rvalue::SliceOffset { .. }
                            | Rvalue::BufferView { .. } | Rvalue::FreezeBuffer { .. } | Rvalue::TableLen { .. } | Rvalue::BufferCapacity { .. } | Rvalue::TableMetric { .. }
                            | Rvalue::ColumnsLen { .. } | Rvalue::ColumnsCap { .. }
                            | Rvalue::ColumnsProject { .. } | Rvalue::ColumnsViewLen { .. }
                            | Rvalue::ColumnsViewField { .. } | Rvalue::TableIntoColumns { .. } => {}
                        },
                        Statement::WriteGlobal { global, value, .. } => {
                            if live_globals.insert(*global) {
                                if let Some(g) = module.globals.get(global.index()) {
                                    mark_type(
                                        module,
                                        &g.ty,
                                        &mut live_structs,
                                        &mut live_enums,
                                        &mut live_table_types,
                                        &mut live_tables,
                                        &mut live_sigs,
                                        &mut live_slice_elems,
                                    );
                                }
                            }
                            visit_op(value);
                        }
                        Statement::TableReserve { additional, .. } => visit_op(additional),
                        Statement::TableSet { handle, value, .. } => {
                            visit_op(handle);
                            visit_op(value);
                        }
                        Statement::TableSetAt {
                            dense_index, value, ..
                        } => {
                            visit_op(dense_index);
                            visit_op(value);
                        }
                        Statement::TableRemove { handle, .. }
                        | Statement::TableSwapRemove { handle, .. }
                        | Statement::TableTake { handle, .. } => visit_op(handle),
                        Statement::TableRetainMut {
                            callback,
                            extra_args,
                            ..
                        }
                        | Statement::ColumnsRetainMut {
                            callback,
                            extra_args,
                            ..
                        }
                        | Statement::TableForEachPairMut {
                            callback,
                            extra_args,
                            ..
                        } => {
                            visit_op(&Operand::FuncRef(*callback));
                            for op in extra_args {
                                visit_op(op);
                            }
                        }
                        Statement::ColumnsWithAt {
                            index,
                            callback,
                            extra_args,
                            ..
                        } => {
                            visit_op(index);
                            visit_op(&Operand::FuncRef(*callback));
                            for op in extra_args {
                                visit_op(op);
                            }
                        }
                        Statement::Swap { .. } => {}
                        Statement::ColumnsReserve { additional: op, .. }
                        | Statement::ColumnsPush { value: op, .. }
                        | Statement::ColumnsRemove { index: op, .. }
                        | Statement::ColumnsSwapRemove { index: op, .. } => visit_op(op),
                        Statement::ColumnsSetAt { index, value, .. } => {
                            visit_op(index);
                            visit_op(value);
                        }
                        Statement::ColumnsClear { .. } | Statement::ColumnsPop { .. } => {}
                        Statement::TablePairMut {
                            handle_a,
                            handle_b,
                            callback,
                            extra_args,
                            ..
                        } => {
                            visit_op(handle_a);
                            visit_op(handle_b);
                            visit_op(&Operand::FuncRef(*callback));
                            for op in extra_args {
                                visit_op(op);
                            }
                        }
                        Statement::CapabilityCall { args, .. } => {
                            for op in args {
                                visit_op(op);
                            }
                        }
                        Statement::Print { value, .. } => {
                            if let Some(op) = value {
                                visit_op(op);
                            }
                        }
                        Statement::Assert { cond, .. } => visit_op(cond),
                        Statement::Drop { .. }
                        | Statement::StorageLive { .. }
                        | Statement::StorageDead { .. }
                        | Statement::Nop { .. } => {}
                    }
                }
                live_spans.insert(block.terminator.span());
                match &block.terminator {
                    Terminator::Branch { cond, .. } => visit_op(cond),
                    Terminator::SwitchInt { discr, .. } => visit_op(discr),
                    Terminator::Call { callee, args, .. } => {
                        visit_op(callee);
                        for a in args {
                            visit_op(a);
                        }
                    }
                    Terminator::Return { value, .. } => visit_op(value),
                    Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
                }
            }
        }
        // Only fall back to marking all vtables if a live FatPtrCall/Drop operates
        // on a fat-pointer struct that can arrive from an external boundary (root param or extern).
        if !marked_all_vtables
            && pending_fat_calls.iter().any(|sid| external_fat_structs.contains(sid))
        {
            marked_all_vtables = true;
            for vt in &module.vtables {
                if live_vtables.insert(vt.id) {
                    mark_type(module, &vt.concrete_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs, &mut live_slice_elems);
                    if let Some(df) = vt.drop_fn {
                        if df.index() < module.functions.len() && live_funcs.insert(df) {
                            queue.push_back(df);
                        }
                    }
                    for &mf in &vt.methods {
                        if mf.index() < module.functions.len() && live_funcs.insert(mf) {
                            queue.push_back(mf);
                        }
                    }
                }
            }
            if !queue.is_empty() {
                continue;
            }
        }
        break;
    }

    Marks {
        roots,
        live_funcs,
        live_globals,
        live_structs,
        live_enums,
        live_table_types,
        live_tables,
        live_sigs,
        live_vtables,
        live_externs,
        live_spans,
        live_asset_spans,
        live_slice_elems,
    }
}

#[allow(clippy::too_many_arguments)]
fn mark_type(
    module: &Module,
    ty: &Type,
    structs: &mut BTreeSet<StructId>,
    enums: &mut BTreeSet<EnumId>,
    tts: &mut BTreeSet<ElemTypeId>,
    tables: &mut BTreeSet<TableId>,
    sigs: &mut BTreeSet<FuncSigId>,
    slice_elems: &mut HashSet<Type>,
) {
    match ty {
        Type::Struct(sid) => mark_struct(module, *sid, structs, enums, tts, tables, sigs, slice_elems),
        Type::Enum(eid) => mark_enum(module, *eid, structs, enums, tts, tables, sigs, slice_elems),
        Type::Table(etid) | Type::Columns(etid) => mark_table_type(module, *etid, structs, enums, tts, tables, sigs, slice_elems),
        Type::ColumnsView { elem_type, .. } => mark_table_type(module, *elem_type, structs, enums, tts, tables, sigs, slice_elems),
        Type::Handle(tid) => {
            if tables.insert(*tid) {
                if let Some(td) = module.tables.get(tid.index()) {
                    mark_table_type(module, td.elem_type, structs, enums, tts, tables, sigs, slice_elems);
                }
            }
        }
        Type::Tuple(elems) => {
            for e in elems {
                mark_type(module, e, structs, enums, tts, tables, sigs, slice_elems);
            }
        }
        Type::Array(elem, _) => {
            slice_elems.insert((**elem).clone());
            mark_type(module, elem, structs, enums, tts, tables, sigs, slice_elems);
        }
        Type::Ref { inner, .. } => mark_type(module, inner, structs, enums, tts, tables, sigs, slice_elems),
        Type::Slice { elem, .. } => {
            slice_elems.insert((**elem).clone());
            mark_type(module, elem, structs, enums, tts, tables, sigs, slice_elems);
        }
        Type::Func(sid) if sigs.insert(*sid) => {
            if let Some(sig) = module.func_sigs.get(sid.index()) {
                for p in &sig.params {
                    mark_type(module, p, structs, enums, tts, tables, sigs, slice_elems);
                }
                mark_type(module, &sig.ret, structs, enums, tts, tables, sigs, slice_elems);
            }
        }
        Type::Func(_) => {}
        _ => {}
    }
}

fn collect_fat_structs_in_type(
    module: &Module,
    ty: &Type,
    out: &mut BTreeSet<StructId>,
    seen: &mut HashSet<Type>,
) {
    if !seen.insert(ty.clone()) {
        return;
    }
    match ty {
        Type::Struct(sid) => {
            if module.fat_ptr_structs.contains_key(sid) {
                out.insert(*sid);
            }
            if let Some(s) = module.structs.get(sid.index()) {
                for f in &s.fields {
                    collect_fat_structs_in_type(module, &f.ty, out, seen);
                }
            }
        }
        Type::Enum(eid) => {
            if let Some(e) = module.enums.get(eid.index()) {
                for v in &e.variants {
                    for p in &v.payload {
                        collect_fat_structs_in_type(module, p, out, seen);
                    }
                }
            }
        }
        Type::Table(etid) | Type::Columns(etid) | Type::ColumnsView { elem_type: etid, .. } => {
            if let Some(tt) = module.table_types.get(etid.index()) {
                collect_fat_structs_in_type(module, &tt.elem_ty, out, seen);
            }
        }
        Type::Handle(tid) => {
            if let Some(td) = module.tables.get(tid.index()) {
                if let Some(tt) = module.table_types.get(td.elem_type.index()) {
                    collect_fat_structs_in_type(module, &tt.elem_ty, out, seen);
                }
            }
        }
        Type::Tuple(elems) => {
            for e in elems {
                collect_fat_structs_in_type(module, e, out, seen);
            }
        }
        Type::Array(elem, _) | Type::Slice { elem, .. } | Type::Ref { inner: elem, .. } => {
            collect_fat_structs_in_type(module, elem, out, seen);
        }
        Type::Func(sid) => {
            if let Some(sig) = module.func_sigs.get(sid.index()) {
                for p in &sig.params {
                    collect_fat_structs_in_type(module, p, out, seen);
                }
                collect_fat_structs_in_type(module, &sig.ret, out, seen);
            }
        }
        _ => {}
    }
}

fn type_is_live(
    ty: &Type,
    structs: &BTreeSet<StructId>,
    enums: &BTreeSet<EnumId>,
    tts: &BTreeSet<ElemTypeId>,
    tables: &BTreeSet<TableId>,
    sigs: &BTreeSet<FuncSigId>,
) -> bool {
    match ty {
        Type::Struct(sid) => structs.contains(sid),
        Type::Enum(eid) => enums.contains(eid),
        Type::Table(etid) | Type::Columns(etid) | Type::ColumnsView { elem_type: etid, .. } => tts.contains(etid),
        Type::Handle(tid) => tables.contains(tid),
        Type::Tuple(elems) => elems.iter().all(|e| type_is_live(e, structs, enums, tts, tables, sigs)),
        Type::Array(elem, _) | Type::Slice { elem, .. } | Type::Ref { inner: elem, .. } => {
            type_is_live(elem, structs, enums, tts, tables, sigs)
        }
        Type::Func(sid) => sigs.contains(sid),
        _ => true,
    }
}

#[allow(clippy::too_many_arguments)]
fn mark_struct(
    module: &Module,
    sid: StructId,
    structs: &mut BTreeSet<StructId>,
    enums: &mut BTreeSet<EnumId>,
    tts: &mut BTreeSet<ElemTypeId>,
    tables: &mut BTreeSet<TableId>,
    sigs: &mut BTreeSet<FuncSigId>,
    slice_elems: &mut HashSet<Type>,
) {
    if structs.insert(sid) {
        if let Some(s) = module.structs.get(sid.index()) {
            for f in &s.fields {
                mark_type(module, &f.ty, structs, enums, tts, tables, sigs, slice_elems);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn mark_enum(
    module: &Module,
    eid: EnumId,
    structs: &mut BTreeSet<StructId>,
    enums: &mut BTreeSet<EnumId>,
    tts: &mut BTreeSet<ElemTypeId>,
    tables: &mut BTreeSet<TableId>,
    sigs: &mut BTreeSet<FuncSigId>,
    slice_elems: &mut HashSet<Type>,
) {
    if enums.insert(eid) {
        if let Some(e) = module.enums.get(eid.index()) {
            for v in &e.variants {
                for p in &v.payload {
                    mark_type(module, p, structs, enums, tts, tables, sigs, slice_elems);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn mark_table_type(
    module: &Module,
    etid: ElemTypeId,
    structs: &mut BTreeSet<StructId>,
    enums: &mut BTreeSet<EnumId>,
    tts: &mut BTreeSet<ElemTypeId>,
    tables: &mut BTreeSet<TableId>,
    sigs: &mut BTreeSet<FuncSigId>,
    slice_elems: &mut HashSet<Type>,
) {
    if tts.insert(etid) {
        if let Some(tt) = module.table_types.get(etid.index()) {
            mark_type(module, &tt.elem_ty, structs, enums, tts, tables, sigs, slice_elems);
        }
    }
}
