use std::collections::{BTreeSet, HashMap, VecDeque};

use crate::ir::{
    AggregateKind, BasicBlock, ExternFnDef, GlobalDef, Module, Operand, Rvalue, Statement,
    Terminator, VtableDef,
};
use crate::types::{
    ElemTypeId, EnumDef, EnumId, ExternFnId, FuncId, FuncSig, FuncSigId, GlobalId, StructDef,
    StructId, TableDef, TableId, TableTypeDef, Type, VtableId,
};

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

    // These element types are part of the native export contract.
    for elem in &module.adapted_slice_elements {
        mark_type(module, elem, &mut live_structs, &mut live_enums,
            &mut live_table_types, &mut live_tables, &mut live_sigs);
    }
    if let Some(wid) = module.world_type {
        mark_struct(
            module,
            wid,
            &mut live_structs,
            &mut live_enums,
            &mut live_table_types,
            &mut live_tables,
            &mut live_sigs,
        );
    }

    let mut queue = VecDeque::new();
    for r in &roots {
        if r.index() < module.functions.len() && live_funcs.insert(*r) {
            queue.push_back(*r);
        }
    }

    while let Some(fid) = queue.pop_front() {
        let f = &module.functions[fid.index()];
        for l in &f.locals {
            mark_type(
                module,
                &l.ty,
                &mut live_structs,
                &mut live_enums,
                &mut live_table_types,
                &mut live_tables,
                &mut live_sigs,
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
            live_externs.insert(eid);
        }
        if let Some(intr) = &f.intrinsic {
            use crate::ir::MirIntrinsic;
            match intr {
                MirIntrinsic::SharedNew { inner_ty, shared_struct }
                | MirIntrinsic::SharedGet { inner_ty, shared_struct } => {
                    mark_type(module, inner_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs);
                    mark_struct(module, *shared_struct, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs);
                }
                MirIntrinsic::SharedDrop { inner_ty, shared_struct, drop_fn } => {
                    mark_type(module, inner_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs);
                    mark_struct(module, *shared_struct, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs);
                    if let Some(df) = drop_fn {
                        visit_op(&Operand::FuncRef(*df));
                    }
                }
                MirIntrinsic::SharedClone { shared_struct }
                | MirIntrinsic::SharedRefCount { shared_struct } => {
                    mark_struct(module, *shared_struct, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs);
                }
                MirIntrinsic::FatPtrMake { fat_struct, vtable, data_ty, .. } => {
                    mark_struct(module, *fat_struct, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs);
                    mark_type(module, data_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs);
                    if live_vtables.insert(*vtable) {
                        if let Some(vt) = module.vtables.get(vtable.index()) {
                            mark_type(module, &vt.concrete_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs);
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
                | MirIntrinsic::FatPtrDrop { fat_struct } => {
                    mark_struct(module, *fat_struct, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs);
                    for vt in &module.vtables {
                        if live_vtables.insert(vt.id) {
                            mark_type(module, &vt.concrete_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs);
                            if let Some(df) = vt.drop_fn {
                                visit_op(&Operand::FuncRef(df));
                            }
                            for &mf in &vt.methods {
                                visit_op(&Operand::FuncRef(mf));
                            }
                        }
                    }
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
                    mark_type(module, elem_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs);
                }
                MirIntrinsic::LockWith { elem_ty, callback } => {
                    mark_type(module, elem_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs);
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
                MirIntrinsic::ParForReduce { elem_ty, map_leaf, merge } => {
                    mark_type(module, elem_ty, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs);
                    visit_op(&Operand::FuncRef(*map_leaf));
                    visit_op(&Operand::FuncRef(*merge));
                }
                MirIntrinsic::ExternCall { extern_id, args } => {
                    live_externs.insert(*extern_id);
                    for mode in args {
                        match mode {
                            crate::ir::ExternArgMode::Slice { elem, .. }
                            | crate::ir::ExternArgMode::ScalarRef { elem, .. } => {
                                mark_type(module, elem, &mut live_structs, &mut live_enums, &mut live_table_types, &mut live_tables, &mut live_sigs);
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
                | MirIntrinsic::ChanDrop
                | MirIntrinsic::LockAcquire
                | MirIntrinsic::LockRelease
                | MirIntrinsic::LockDrop
                | MirIntrinsic::TaskScopeNew
                | MirIntrinsic::TaskScopeSetLimit
                | MirIntrinsic::TaskScopeJoin
                | MirIntrinsic::FAsinF32
                | MirIntrinsic::FAcosF32
                | MirIntrinsic::FAsinF64
                | MirIntrinsic::FAcosF64 => {}
            }
        }

        for block in &f.blocks {
            for stmt in &block.stmts {
                match stmt {
                    Statement::Assign { rvalue, .. } => match rvalue {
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
                                ),
                                AggregateKind::Enum { enum_id, .. } => mark_enum(
                                    module,
                                    *enum_id,
                                    &mut live_structs,
                                    &mut live_enums,
                                    &mut live_table_types,
                                    &mut live_tables,
                                    &mut live_sigs,
                                ),
                                AggregateKind::Array(t) => mark_type(
                                    module,
                                    t,
                                    &mut live_structs,
                                    &mut live_enums,
                                    &mut live_table_types,
                                    &mut live_tables,
                                    &mut live_sigs,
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
                            );
                            visit_op(count);
                        }
                        Rvalue::Subslice { start, end, .. } => {
                            visit_op(start);
                            visit_op(end);
                        }
                        Rvalue::StaticBytes(_)
                        | Rvalue::Borrow { .. }
                        | Rvalue::EnumTag(_)
                        | Rvalue::Len(_)
                        | Rvalue::SliceOffset { .. }
                        | Rvalue::BufferView { .. } | Rvalue::FreezeBuffer { .. } | Rvalue::TableLen { .. }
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
                    | Statement::TableSwapRemove { handle, .. } => visit_op(handle),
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

    // Build dense ID maps.
    let struct_map: HashMap<StructId, StructId> = live_structs
        .iter()
        .enumerate()
        .map(|(i, &old)| (old, StructId(i as u32)))
        .collect();
    let enum_map: HashMap<EnumId, EnumId> = live_enums
        .iter()
        .enumerate()
        .map(|(i, &old)| (old, EnumId(i as u32)))
        .collect();
    let tt_map: HashMap<ElemTypeId, ElemTypeId> = live_table_types
        .iter()
        .enumerate()
        .map(|(i, &old)| (old, ElemTypeId(i as u32)))
        .collect();
    let table_map: HashMap<TableId, TableId> = live_tables
        .iter()
        .enumerate()
        .map(|(i, &old)| (old, TableId(i as u32)))
        .collect();
    let sig_map: HashMap<FuncSigId, FuncSigId> = live_sigs
        .iter()
        .enumerate()
        .map(|(i, &old)| (old, FuncSigId(i as u32)))
        .collect();
    let global_map: HashMap<GlobalId, GlobalId> = live_globals
        .iter()
        .enumerate()
        .map(|(i, &old)| (old, GlobalId(i as u32)))
        .collect();
    let func_map: HashMap<FuncId, FuncId> = live_funcs
        .iter()
        .enumerate()
        .map(|(i, &old)| (old, FuncId(i as u32)))
        .collect();
    let vtable_map: HashMap<VtableId, VtableId> = live_vtables
        .iter()
        .enumerate()
        .map(|(i, &old)| (old, VtableId(i as u32)))
        .collect();
    let extern_map: HashMap<ExternFnId, ExternFnId> = live_externs
        .iter()
        .enumerate()
        .map(|(i, &old)| (old, ExternFnId(i as u32)))
        .collect();

    let remap_ty = |ty: &Type| -> Type {
        remap_type(ty, &struct_map, &enum_map, &tt_map, &table_map, &sig_map)
    };

    let mut out = Module::new(module.name.clone());
    out.adapted_slice_elements = module.adapted_slice_elements.iter().map(remap_ty).collect();
    out.assertion_messages = module.assertion_messages.clone();
    out.embedded_assets = module.embedded_assets.clone();
    out.budget_binary_kb = module.budget_binary_kb;
    out.budget_frame_ms = module.budget_frame_ms;
    for (&(sid, field), &width) in &module.narrow_fields {
        if let Some(&new) = struct_map.get(&sid) {
            out.narrow_fields.insert((new, field), width);
        }
    }
    for &sid in &module.linear_structs {
        if let Some(&new) = struct_map.get(&sid) {
            out.linear_structs.insert(new);
        }
    }
    for &sid in &module.view_structs {
        if let Some(&new) = struct_map.get(&sid) {
            out.view_structs.insert(new);
        }
    }
    for &sid in &module.owned_structs {
        if let Some(&new) = struct_map.get(&sid) {
            out.owned_structs.insert(new);
        }
    }
    for (&sid, inner_ty) in &module.shared_structs {
        if let Some(&new) = struct_map.get(&sid) {
            out.shared_structs.insert(new, remap_ty(inner_ty));
        }
    }
    for (&sid, def) in &module.fat_ptr_structs {
        if let Some(&new) = struct_map.get(&sid) {
            out.fat_ptr_structs.insert(new, def.clone());
        }
    }
    for &old in &live_vtables {
        let vt = &module.vtables[old.index()];
        out.vtables.push(VtableDef {
            id: vtable_map[&old],
            concrete_ty: remap_ty(&vt.concrete_ty),
            drop_fn: vt.drop_fn.and_then(|df| func_map.get(&df).copied()),
            methods: vt.methods.iter().map(|m| func_map[m]).collect(),
        });
    }
    for &old in &live_externs {
        let ext = &module.extern_fns[old.index()];
        out.extern_fns.push(ExternFnDef {
            id: extern_map[&old],
            symbol: ext.symbol.clone(),
            library: ext.library.clone(),
            params: ext.params.iter().map(remap_ty).collect(),
            param_is_mut_ptr: ext.param_is_mut_ptr.clone(),
            ret: remap_ty(&ext.ret),
        });
    }
    for &eid in &module.linear_enums {
        if let Some(&new) = enum_map.get(&eid) {
            out.linear_enums.insert(new);
        }
    }
    for (&fid, locals) in &module.unpacked_linear_temps {
        if let Some(&new) = func_map.get(&fid) {
            out.unpacked_linear_temps.insert(new, locals.clone());
        }
    }
    out.world_type = module.world_type.and_then(|w| struct_map.get(&w).copied());

    for &old in &live_structs {
        let s = &module.structs[old.index()];
        out.structs.push(StructDef {
            id: struct_map[&old],
            name: s.name.clone(),
            fields: s
                .fields
                .iter()
                .map(|f| crate::types::FieldDef {
                    name: f.name.clone(),
                    ty: remap_ty(&f.ty),
                    span: f.span,
                    default_value: f.default_value.clone(),
                })
                .collect(),
            is_copy: s.is_copy,
            is_world: s.is_world,
            span: s.span,
        });
    }
    for &old in &live_enums {
        let e = &module.enums[old.index()];
        out.enums.push(EnumDef {
            id: enum_map[&old],
            name: e.name.clone(),
            variants: e
                .variants
                .iter()
                .map(|v| crate::types::VariantDef {
                    name: v.name.clone(),
                    payload: v.payload.iter().map(remap_ty).collect(),
                    span: v.span,
                })
                .collect(),
            is_copy: e.is_copy,
            span: e.span,
        });
    }
    for &old in &live_table_types {
        let tt = &module.table_types[old.index()];
        out.table_types.push(TableTypeDef {
            buffer: tt.buffer.clone(),
            id: tt_map[&old],
            name: tt.name.clone(),
            elem_ty: remap_ty(&tt.elem_ty),
        });
    }
    for &old in &live_tables {
        let td = &module.tables[old.index()];
        out.tables.push(TableDef {
            id: table_map[&old],
            name: td.name.clone(),
            elem_type: tt_map[&td.elem_type],
        });
    }
    for &old in &live_sigs {
        let sig = &module.func_sigs[old.index()];
        out.func_sigs.push(FuncSig {
            params: sig.params.iter().map(remap_ty).collect(),
            ret: remap_ty(&sig.ret),
        });
    }
    for &old in &live_globals {
        let g = &module.globals[old.index()];
        out.globals.push(GlobalDef {
            id: global_map[&old],
            name: g.name.clone(),
            ty: remap_ty(&g.ty),
            init: g.init.clone(),
            is_param: g.is_param,
            is_mut: g.is_mut,
            span: g.span,
        });
    }

    let remap_op = |op: &Operand| -> Operand {
        match op {
            Operand::FuncRef(fid) => Operand::FuncRef(func_map[fid]),
            other => other.clone(),
        }
    };

    for &old in &live_funcs {
        let f = &module.functions[old.index()];
        if let Some(cost) = module.specializations.get(&f.name) {
            out.specializations.insert(f.name.clone(), cost.clone());
        }
        if let Some(fixture) = module.provider_tests.get(&f.name) {
            out.provider_tests.insert(f.name.clone(), fixture.clone());
        }
        if let Some(expected) = module.release_tests.get(&f.name) {
            out.release_tests.insert(f.name.clone(), expected.clone());
        }
        if let Some(params) = module.forall_tests.get(&f.name) {
            out.forall_tests.insert(f.name.clone(), params.clone());
        }
        let mut nf = f.clone();
        nf.id = func_map[&old];
        for (_, drop_fn) in nf.call_cleanup.values_mut().flatten() {
            *drop_fn = func_map[drop_fn];
        }
        nf.extern_c = f.extern_c.map(|eid| extern_map[&eid]);
        nf.intrinsic = f.intrinsic.as_ref().map(|intr| {
            use crate::ir::MirIntrinsic;
            match intr {
                MirIntrinsic::SharedNew { inner_ty, shared_struct } => MirIntrinsic::SharedNew {
                    inner_ty: remap_ty(inner_ty),
                    shared_struct: struct_map[shared_struct],
                },
                MirIntrinsic::SharedClone { shared_struct } => MirIntrinsic::SharedClone {
                    shared_struct: struct_map[shared_struct],
                },
                MirIntrinsic::SharedGet { inner_ty, shared_struct } => MirIntrinsic::SharedGet {
                    inner_ty: remap_ty(inner_ty),
                    shared_struct: struct_map[shared_struct],
                },
                MirIntrinsic::SharedRefCount { shared_struct } => MirIntrinsic::SharedRefCount {
                    shared_struct: struct_map[shared_struct],
                },
                MirIntrinsic::SharedDrop { inner_ty, shared_struct, drop_fn } => MirIntrinsic::SharedDrop {
                    inner_ty: remap_ty(inner_ty),
                    shared_struct: struct_map[shared_struct],
                    drop_fn: drop_fn.map(|df| func_map[&df]),
                },
                MirIntrinsic::FatPtrMake { fat_struct, vtable, data_ty, owned } => MirIntrinsic::FatPtrMake {
                    fat_struct: struct_map[fat_struct],
                    vtable: vtable_map[vtable],
                    data_ty: remap_ty(data_ty),
                    owned: *owned,
                },
                MirIntrinsic::FatPtrCall { fat_struct, method_index, consumes } => MirIntrinsic::FatPtrCall {
                    fat_struct: struct_map[fat_struct],
                    method_index: *method_index,
                    consumes: *consumes,
                },
                MirIntrinsic::FatPtrDrop { fat_struct } => MirIntrinsic::FatPtrDrop {
                    fat_struct: struct_map[fat_struct],
                },
                MirIntrinsic::ChanNew { elem_ty } => MirIntrinsic::ChanNew { elem_ty: remap_ty(elem_ty) },
                MirIntrinsic::ChanNewRendezvous { elem_ty } => MirIntrinsic::ChanNewRendezvous { elem_ty: remap_ty(elem_ty) },
                MirIntrinsic::ChanSend { elem_ty } => MirIntrinsic::ChanSend { elem_ty: remap_ty(elem_ty) },
                MirIntrinsic::ChanTrySendOwned { elem_ty } => MirIntrinsic::ChanTrySendOwned { elem_ty: remap_ty(elem_ty) },
                MirIntrinsic::ChanRecv { elem_ty } => MirIntrinsic::ChanRecv { elem_ty: remap_ty(elem_ty) },
                MirIntrinsic::ChanTryRecv { elem_ty } => MirIntrinsic::ChanTryRecv { elem_ty: remap_ty(elem_ty) },
                MirIntrinsic::ChanRecvState { elem_ty } => MirIntrinsic::ChanRecvState { elem_ty: remap_ty(elem_ty) },
                MirIntrinsic::ChanRecvWait { elem_ty } => MirIntrinsic::ChanRecvWait { elem_ty: remap_ty(elem_ty) },
                MirIntrinsic::ChanSendWait { elem_ty } => MirIntrinsic::ChanSendWait { elem_ty: remap_ty(elem_ty) },
                MirIntrinsic::NetWait { elem_ty } => MirIntrinsic::NetWait { elem_ty: remap_ty(elem_ty) },
                MirIntrinsic::LockNew { elem_ty } => MirIntrinsic::LockNew { elem_ty: remap_ty(elem_ty) },
                MirIntrinsic::LockWith { elem_ty, callback } => MirIntrinsic::LockWith {
                    elem_ty: remap_ty(elem_ty),
                    callback: func_map[callback],
                },
                MirIntrinsic::TaskScopeRun { tasks, on_cancel } => MirIntrinsic::TaskScopeRun {
                    tasks: tasks.iter().map(|id| func_map[id]).collect(),
                    on_cancel: on_cancel.iter().map(|id| func_map[id]).collect(),
                },
                MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard } => MirIntrinsic::TaskSpawn {
                    task_fn: func_map[task_fn],
                    discard: discard.map(|c| func_map[&c]),
                    on_cancel: on_cancel.map(|c| func_map[&c]),
                },
                MirIntrinsic::ParForReduce { elem_ty, map_leaf, merge } => MirIntrinsic::ParForReduce {
                    elem_ty: remap_ty(elem_ty),
                    map_leaf: func_map[map_leaf],
                    merge: func_map[merge],
                },
                MirIntrinsic::ExternCall { extern_id, args } => MirIntrinsic::ExternCall {
                    extern_id: extern_map[extern_id],
                    args: args
                        .iter()
                        .map(|mode| match mode {
                            crate::ir::ExternArgMode::Direct => crate::ir::ExternArgMode::Direct,
                            crate::ir::ExternArgMode::Slice { mutable, elem, narrow_bits, signed } => {
                                crate::ir::ExternArgMode::Slice {
                                    mutable: *mutable,
                                    elem: remap_ty(elem),
                                    narrow_bits: *narrow_bits,
                                    signed: *signed,
                                }
                            }
                            crate::ir::ExternArgMode::ScalarRef { mutable, elem, narrow_bits, signed } => {
                                crate::ir::ExternArgMode::ScalarRef {
                                    mutable: *mutable,
                                    elem: remap_ty(elem),
                                    narrow_bits: *narrow_bits,
                                    signed: *signed,
                                }
                            }
                        })
                        .collect(),
                },
                other => other.clone(),
            }
        });
        for l in &mut nf.locals {
            l.ty = remap_ty(&l.ty);
        }
        nf.ret_ty = remap_ty(&nf.ret_ty);
        nf.blocks = f
            .blocks
            .iter()
            .map(|b| BasicBlock {
                id: b.id,
                stmts: b
                    .stmts
                    .iter()
                    .map(|s| match s {
                        Statement::Assign {
                            place,
                            rvalue,
                            span,
                        } => Statement::Assign {
                            place: place.clone(),
                            rvalue: match rvalue {
                                Rvalue::Use(op) => Rvalue::Use(remap_op(op)),
                                Rvalue::Borrow { mutable, place } => Rvalue::Borrow {
                                    mutable: *mutable,
                                    place: place.clone(),
                                },
                                Rvalue::BinaryOp { op, lhs, rhs } => Rvalue::BinaryOp {
                                    op: *op,
                                    lhs: remap_op(lhs),
                                    rhs: remap_op(rhs),
                                },
                                Rvalue::UnaryOp { op, operand } => Rvalue::UnaryOp {
                                    op: *op,
                                    operand: remap_op(operand),
                                },
                                Rvalue::Cast { kind, operand } => Rvalue::Cast {
                                    kind: *kind,
                                    operand: remap_op(operand),
                                },
                                Rvalue::Aggregate { kind, operands } => Rvalue::Aggregate {
                                    kind: match kind {
                                        AggregateKind::Struct(sid) => {
                                            AggregateKind::Struct(struct_map[sid])
                                        }
                                        AggregateKind::Enum { enum_id, variant } => {
                                            AggregateKind::Enum {
                                                enum_id: enum_map[enum_id],
                                                variant: *variant,
                                            }
                                        }
                                        AggregateKind::Array(t) => AggregateKind::Array(remap_ty(t)),
                                        other => other.clone(),
                                    },
                                    operands: operands.iter().map(remap_op).collect(),
                                },
                                Rvalue::EnumTag(p) => Rvalue::EnumTag(p.clone()),
                                Rvalue::Subslice { place, start, end, mutable } => Rvalue::Subslice {
                                    place: place.clone(),
                                    start: remap_op(start),
                                    end: remap_op(end),
                                    mutable: *mutable,
                                },
                                Rvalue::SliceOffset { base, sub } => Rvalue::SliceOffset {
                                    base: base.clone(),
                                    sub: sub.clone(),
                                },
                                Rvalue::Len(p) => Rvalue::Len(p.clone()),
                                Rvalue::StaticBytes(bytes) => Rvalue::StaticBytes(bytes.clone()),
                                Rvalue::ReadGlobal(gid) => Rvalue::ReadGlobal(global_map[gid]),
                                Rvalue::TableNew { table_id, capacity } => Rvalue::TableNew {
                                    table_id: table_map[table_id],
                                    capacity: remap_op(capacity),
                                },
                                Rvalue::BufferView { table, mutable } => Rvalue::BufferView {
                                    table: table.clone(), mutable: *mutable,
                                },
                                Rvalue::FreezeBuffer { table } => Rvalue::FreezeBuffer {
                                    table: table.clone(),
                                },
                                Rvalue::TableLen { table } => Rvalue::TableLen {
                                    table: table.clone(),
                                },
                                Rvalue::TableContains { table, handle } => Rvalue::TableContains {
                                    table: table.clone(),
                                    handle: remap_op(handle),
                                },
                                Rvalue::TableInsert { table, value } => Rvalue::TableInsert {
                                    table: table.clone(),
                                    value: remap_op(value),
                                },
                                Rvalue::TableTryInsert {
                                    table,
                                    value,
                                    result_enum,
                                } => Rvalue::TableTryInsert {
                                    table: table.clone(),
                                    value: remap_op(value),
                                    result_enum: enum_map[result_enum],
                                },
                                Rvalue::TableGet { table, handle } => Rvalue::TableGet {
                                    table: table.clone(),
                                    handle: remap_op(handle),
                                },
                                Rvalue::TableGetMut { table, handle } => Rvalue::TableGetMut {
                                    table: table.clone(),
                                    handle: remap_op(handle),
                                },
                                Rvalue::TableGetAt { table, dense_index } => Rvalue::TableGetAt {
                                    table: table.clone(),
                                    dense_index: remap_op(dense_index),
                                },
                                Rvalue::TableHandleAt { table, dense_index } => {
                                    Rvalue::TableHandleAt {
                                        table: table.clone(),
                                        dense_index: remap_op(dense_index),
                                    }
                                }
                                Rvalue::ColumnsNew { elem_type, capacity } => Rvalue::ColumnsNew {
                                    elem_type: tt_map[elem_type],
                                    capacity: remap_op(capacity),
                                },
                                Rvalue::ColumnsLen { columns } => Rvalue::ColumnsLen {
                                    columns: columns.clone(),
                                },
                                Rvalue::ColumnsCap { columns } => Rvalue::ColumnsCap {
                                    columns: columns.clone(),
                                },
                                Rvalue::ColumnsTryPush {
                                    columns,
                                    value,
                                    result_enum,
                                } => Rvalue::ColumnsTryPush {
                                    columns: columns.clone(),
                                    value: remap_op(value),
                                    result_enum: enum_map[result_enum],
                                },
                                Rvalue::ColumnsGetAt { columns, index } => Rvalue::ColumnsGetAt {
                                    columns: columns.clone(),
                                    index: remap_op(index),
                                },
                                Rvalue::ColumnsProject {
                                    columns,
                                    fields,
                                    mutable,
                                } => Rvalue::ColumnsProject {
                                    columns: columns.clone(),
                                    fields: fields.clone(),
                                    mutable: *mutable,
                                },
                                Rvalue::ColumnsViewLen { view } => Rvalue::ColumnsViewLen {
                                    view: view.clone(),
                                },
                                Rvalue::ColumnsViewField { view, field_pos } => {
                                    Rvalue::ColumnsViewField {
                                        view: view.clone(),
                                        field_pos: *field_pos,
                                    }
                                }
                                Rvalue::TableIntoColumns { table } => Rvalue::TableIntoColumns {
                                    table: table.clone(),
                                },
                                Rvalue::ColumnsIntoTable { columns, table_id } => {
                                    Rvalue::ColumnsIntoTable {
                                        columns: columns.clone(),
                                        table_id: table_map[table_id],
                                    }
                                }
                                Rvalue::Alloc { ty, count } => Rvalue::Alloc {
                                    ty: remap_ty(ty),
                                    count: remap_op(count),
                                },
                            },
                            span: *span,
                        },
                        Statement::WriteGlobal {
                            global,
                            value,
                            span,
                        } => Statement::WriteGlobal {
                            global: global_map[global],
                            value: remap_op(value),
                            span: *span,
                        },
                        Statement::TableReserve {
                            table,
                            additional,
                            span,
                        } => Statement::TableReserve {
                            table: table.clone(),
                            additional: remap_op(additional),
                            span: *span,
                        },
                        Statement::TableSet {
                            table,
                            handle,
                            value,
                            span,
                        } => Statement::TableSet {
                            table: table.clone(),
                            handle: remap_op(handle),
                            value: remap_op(value),
                            span: *span,
                        },
                        Statement::TableSetAt {
                            table,
                            dense_index,
                            value,
                            span,
                        } => Statement::TableSetAt {
                            table: table.clone(),
                            dense_index: remap_op(dense_index),
                            value: remap_op(value),
                            span: *span,
                        },
                        Statement::TableRemove {
                            table,
                            handle,
                            dst,
                            span,
                        } => Statement::TableRemove {
                            table: table.clone(),
                            handle: remap_op(handle),
                            dst: dst.clone(),
                            span: *span,
                        },
                        Statement::TableSwapRemove {
                            table,
                            handle,
                            dst,
                            span,
                        } => Statement::TableSwapRemove {
                            table: table.clone(),
                            handle: remap_op(handle),
                            dst: dst.clone(),
                            span: *span,
                        },
                        Statement::TableRetainMut {
                            table,
                            callback,
                            extra_args,
                            span,
                        } => Statement::TableRetainMut {
                            table: table.clone(),
                            callback: func_map[callback],
                            extra_args: extra_args.iter().map(remap_op).collect(),
                            span: *span,
                        },
                        Statement::ColumnsReserve {
                            columns,
                            additional,
                            span,
                        } => Statement::ColumnsReserve {
                            columns: columns.clone(),
                            additional: remap_op(additional),
                            span: *span,
                        },
                        Statement::ColumnsClear { columns, span } => Statement::ColumnsClear {
                            columns: columns.clone(),
                            span: *span,
                        },
                        Statement::ColumnsPush {
                            columns,
                            value,
                            span,
                        } => Statement::ColumnsPush {
                            columns: columns.clone(),
                            value: remap_op(value),
                            span: *span,
                        },
                        Statement::ColumnsSetAt {
                            columns,
                            index,
                            value,
                            span,
                        } => Statement::ColumnsSetAt {
                            columns: columns.clone(),
                            index: remap_op(index),
                            value: remap_op(value),
                            span: *span,
                        },
                        Statement::ColumnsPop { columns, dst, span } => Statement::ColumnsPop {
                            columns: columns.clone(),
                            dst: dst.clone(),
                            span: *span,
                        },
                        Statement::ColumnsRemove {
                            columns,
                            index,
                            dst,
                            span,
                        } => Statement::ColumnsRemove {
                            columns: columns.clone(),
                            index: remap_op(index),
                            dst: dst.clone(),
                            span: *span,
                        },
                        Statement::ColumnsSwapRemove {
                            columns,
                            index,
                            dst,
                            span,
                        } => Statement::ColumnsSwapRemove {
                            columns: columns.clone(),
                            index: remap_op(index),
                            dst: dst.clone(),
                            span: *span,
                        },
                        Statement::ColumnsRetainMut {
                            columns,
                            callback,
                            extra_args,
                            span,
                        } => Statement::ColumnsRetainMut {
                            columns: columns.clone(),
                            callback: func_map[callback],
                            extra_args: extra_args.iter().map(remap_op).collect(),
                            span: *span,
                        },
                        Statement::ColumnsWithAt {
                            columns,
                            index,
                            mutable,
                            callback,
                            extra_args,
                            dst,
                            span,
                        } => Statement::ColumnsWithAt {
                            columns: columns.clone(),
                            index: remap_op(index),
                            mutable: *mutable,
                            callback: func_map[callback],
                            extra_args: extra_args.iter().map(remap_op).collect(),
                            dst: dst.clone(),
                            span: *span,
                        },
                        Statement::Swap { a, b, span } => Statement::Swap {
                            a: a.clone(),
                            b: b.clone(),
                            span: *span,
                        },
                        Statement::TablePairMut {
                            table,
                            handle_a,
                            handle_b,
                            callback,
                            extra_args,
                            span,
                        } => Statement::TablePairMut {
                            table: table.clone(),
                            handle_a: remap_op(handle_a),
                            handle_b: remap_op(handle_b),
                            callback: func_map[callback],
                            extra_args: extra_args.iter().map(remap_op).collect(),
                            span: *span,
                        },
                        Statement::TableForEachPairMut {
                            table,
                            callback,
                            extra_args,
                            span,
                        } => Statement::TableForEachPairMut {
                            table: table.clone(),
                            callback: func_map[callback],
                            extra_args: extra_args.iter().map(remap_op).collect(),
                            span: *span,
                        },
                        Statement::CapabilityCall {
                            cap,
                            method,
                            args,
                            dst,
                            span,
                        } => Statement::CapabilityCall {
                            cap: cap.clone(),
                            method: method.clone(),
                            args: args.iter().map(remap_op).collect(),
                            dst: dst.clone(),
                            span: *span,
                        },
                        Statement::Print {
                            format,
                            value,
                            newline,
                            span,
                        } => Statement::Print {
                            format: *format,
                            value: value.as_ref().map(remap_op),
                            newline: *newline,
                            span: *span,
                        },
                        Statement::Assert { cond, code, span } => Statement::Assert {
                            cond: remap_op(cond),
                            code: *code,
                            span: *span,
                        },
                        other => other.clone(),
                    })
                    .collect(),
                terminator: match &b.terminator {
                    Terminator::Branch {
                        cond,
                        then_block,
                        else_block,
                        span,
                    } => Terminator::Branch {
                        cond: remap_op(cond),
                        then_block: *then_block,
                        else_block: *else_block,
                        span: *span,
                    },
                    Terminator::SwitchInt {
                        discr,
                        targets,
                        otherwise,
                        span,
                    } => Terminator::SwitchInt {
                        discr: remap_op(discr),
                        targets: targets.clone(),
                        otherwise: *otherwise,
                        span: *span,
                    },
                    Terminator::Call {
                        callee,
                        args,
                        dst,
                        next,
                        span,
                    } => Terminator::Call {
                        callee: remap_op(callee),
                        args: args.iter().map(remap_op).collect(),
                        dst: dst.clone(),
                        next: *next,
                        span: *span,
                    },
                    Terminator::Return { value, span } => Terminator::Return {
                        value: remap_op(value),
                        span: *span,
                    },
                    other => other.clone(),
                },
            })
            .collect();
        out.functions.push(nf);
    }

    out.entry_points = roots
        .iter()
        .filter_map(|r| func_map.get(r).copied())
        .collect();

    let stats = ShakeStats {
        funcs_before: module.functions.len(),
        funcs_after: out.functions.len(),
        globals_before: module.globals.len(),
        globals_after: out.globals.len(),
        structs_before: module.structs.len(),
        structs_after: out.structs.len(),
        enums_before: module.enums.len(),
        enums_after: out.enums.len(),
    };
    (out, stats)
}

fn mark_type(
    module: &Module,
    ty: &Type,
    structs: &mut BTreeSet<StructId>,
    enums: &mut BTreeSet<EnumId>,
    tts: &mut BTreeSet<ElemTypeId>,
    tables: &mut BTreeSet<TableId>,
    sigs: &mut BTreeSet<FuncSigId>,
) {
    match ty {
        Type::Struct(sid) => mark_struct(module, *sid, structs, enums, tts, tables, sigs),
        Type::Enum(eid) => mark_enum(module, *eid, structs, enums, tts, tables, sigs),
        Type::Table(etid) | Type::Columns(etid) => mark_table_type(module, *etid, structs, enums, tts, tables, sigs),
        Type::ColumnsView { elem_type, .. } => mark_table_type(module, *elem_type, structs, enums, tts, tables, sigs),
        Type::Handle(tid) => {
            if tables.insert(*tid) {
                if let Some(td) = module.tables.get(tid.index()) {
                    mark_table_type(module, td.elem_type, structs, enums, tts, tables, sigs);
                }
            }
        }
        Type::Tuple(elems) => {
            for e in elems {
                mark_type(module, e, structs, enums, tts, tables, sigs);
            }
        }
        Type::Array(elem, _) => mark_type(module, elem, structs, enums, tts, tables, sigs),
        Type::Ref { inner, .. } => mark_type(module, inner, structs, enums, tts, tables, sigs),
        Type::Slice { elem, .. } => mark_type(module, elem, structs, enums, tts, tables, sigs),
        Type::Func(sid) if sigs.insert(*sid) => {
            if let Some(sig) = module.func_sigs.get(sid.index()) {
                for p in &sig.params {
                    mark_type(module, p, structs, enums, tts, tables, sigs);
                }
                mark_type(module, &sig.ret, structs, enums, tts, tables, sigs);
            }
        }
        Type::Func(_) => {}
        _ => {}
    }
}

fn mark_struct(
    module: &Module,
    sid: StructId,
    structs: &mut BTreeSet<StructId>,
    enums: &mut BTreeSet<EnumId>,
    tts: &mut BTreeSet<ElemTypeId>,
    tables: &mut BTreeSet<TableId>,
    sigs: &mut BTreeSet<FuncSigId>,
) {
    if structs.insert(sid) {
        if let Some(s) = module.structs.get(sid.index()) {
            for f in &s.fields {
                mark_type(module, &f.ty, structs, enums, tts, tables, sigs);
            }
        }
    }
}

fn mark_enum(
    module: &Module,
    eid: EnumId,
    structs: &mut BTreeSet<StructId>,
    enums: &mut BTreeSet<EnumId>,
    tts: &mut BTreeSet<ElemTypeId>,
    tables: &mut BTreeSet<TableId>,
    sigs: &mut BTreeSet<FuncSigId>,
) {
    if enums.insert(eid) {
        if let Some(e) = module.enums.get(eid.index()) {
            for v in &e.variants {
                for p in &v.payload {
                    mark_type(module, p, structs, enums, tts, tables, sigs);
                }
            }
        }
    }
}

fn mark_table_type(
    module: &Module,
    etid: ElemTypeId,
    structs: &mut BTreeSet<StructId>,
    enums: &mut BTreeSet<EnumId>,
    tts: &mut BTreeSet<ElemTypeId>,
    tables: &mut BTreeSet<TableId>,
    sigs: &mut BTreeSet<FuncSigId>,
) {
    if tts.insert(etid) {
        if let Some(tt) = module.table_types.get(etid.index()) {
            mark_type(module, &tt.elem_ty, structs, enums, tts, tables, sigs);
        }
    }
}

fn remap_type(
    ty: &Type,
    struct_map: &HashMap<StructId, StructId>,
    enum_map: &HashMap<EnumId, EnumId>,
    tt_map: &HashMap<ElemTypeId, ElemTypeId>,
    table_map: &HashMap<TableId, TableId>,
    sig_map: &HashMap<FuncSigId, FuncSigId>,
) -> Type {
    match ty {
        Type::Struct(sid) => Type::Struct(struct_map[sid]),
        Type::Enum(eid) => Type::Enum(enum_map[eid]),
        Type::Table(etid) => Type::Table(tt_map[etid]),
        Type::Handle(tid) => Type::Handle(table_map[tid]),
        Type::Tuple(elems) => Type::Tuple(
            elems
                .iter()
                .map(|e| remap_type(e, struct_map, enum_map, tt_map, table_map, sig_map))
                .collect(),
        ),
        Type::Array(elem, n) => Type::Array(
            Box::new(remap_type(
                elem, struct_map, enum_map, tt_map, table_map, sig_map,
            )),
            *n,
        ),
        Type::Ref { mutable, inner } => Type::Ref {
            mutable: *mutable,
            inner: Box::new(remap_type(
                inner, struct_map, enum_map, tt_map, table_map, sig_map,
            )),
        },
        Type::Slice { mutable, elem } => Type::Slice {
            mutable: *mutable,
            elem: Box::new(remap_type(
                elem, struct_map, enum_map, tt_map, table_map, sig_map,
            )),
        },
        Type::Func(sid) => Type::Func(sig_map[sid]),
        other => other.clone(),
    }
}
