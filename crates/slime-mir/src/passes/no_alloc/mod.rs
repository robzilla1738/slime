use std::collections::{HashMap, HashSet, VecDeque};

use crate::ir::{ConstValue, Function, MirIntrinsic, Module, Operand, Rvalue, Statement, Terminator};
use crate::span::{MirDiagnostic, Span};
use crate::types::{FuncId, TableId};

#[derive(Clone, Debug)]
struct DirectAllocSite {
    kind: &'static str,
    span: Span,
}

/// Only a dense buffer with a proven zero capacity has an inline descriptor
/// and no heap storage. Generational tables also allocate slot metadata.
pub fn table_new_may_allocate(module: &Module, table_id: TableId, capacity: &Operand) -> bool {
    let empty_buffer = matches!(capacity, Operand::Const(ConstValue::U32(0)))
        && module.tables.get(table_id.index())
            .and_then(|table| module.table_types.get(table.elem_type.index()))
            .is_some_and(|ty| ty.buffer.is_some());
    !empty_buffer
}

fn direct_alloc_sites(module: &Module, func: &Function) -> Vec<DirectAllocSite> {
    let mut sites = Vec::new();
    for block in &func.blocks {
        for stmt in &block.stmts {
            match stmt {
                Statement::Assign {
                    rvalue: Rvalue::Alloc { .. },
                    span,
                    ..
                } => sites.push(DirectAllocSite {
                    kind: "Alloc",
                    span: *span,
                }),
                Statement::Assign {
                    rvalue: Rvalue::TableNew { table_id, capacity },
                    span,
                    ..
                } if table_new_may_allocate(module, *table_id, capacity) => sites.push(DirectAllocSite {
                    kind: "TableNew",
                    span: *span,
                }),
                Statement::Assign {
                    rvalue: Rvalue::TableInsert { .. },
                    span,
                    ..
                } => sites.push(DirectAllocSite {
                    kind: "TableInsert",
                    span: *span,
                }),
                Statement::TableReserve { span, .. } => sites.push(DirectAllocSite {
                    kind: "TableReserve",
                    span: *span,
                }),
                Statement::Assign {
                    rvalue: Rvalue::ColumnsNew { .. },
                    span,
                    ..
                } => sites.push(DirectAllocSite {
                    kind: "ColumnsNew",
                    span: *span,
                }),
                Statement::Assign {
                    rvalue: Rvalue::ColumnsIntoTable { .. },
                    span,
                    ..
                } => sites.push(DirectAllocSite {
                    kind: "ColumnsIntoTable",
                    span: *span,
                }),
                Statement::ColumnsPush { span, .. } => sites.push(DirectAllocSite {
                    kind: "ColumnsPush",
                    span: *span,
                }),
                Statement::ColumnsReserve { span, .. } => sites.push(DirectAllocSite {
                    kind: "ColumnsReserve",
                    span: *span,
                }),
                // The provider can be supplied by the host. An effect
                // declaration alone says nothing about its heap behavior.
                Statement::CapabilityCall { span, .. } => sites.push(DirectAllocSite {
                    kind: "ProviderCall",
                    span: *span,
                }),
                Statement::Print { span, .. } => sites.push(DirectAllocSite {
                    kind: "Print",
                    span: *span,
                }),
                _ => {}
            }
        }
    }
    sites
}

/// Direct call edges (including callbacks) and unresolved indirect call spans.
pub fn callees_of(func: &Function) -> (Vec<(FuncId, Span)>, Vec<Span>) {
    let mut direct = Vec::new();
    let mut indirect = Vec::new();
    // Some runtime calls enter Slime code without a Call terminator.
    // Keep the indirect paths unproved even when a concrete vtable is
    // present elsewhere in the module.
    match &func.intrinsic {
        Some(MirIntrinsic::FatPtrCall { .. } | MirIntrinsic::FatPtrDrop { .. }) => {
            indirect.push(func.span);
        }
        Some(MirIntrinsic::SharedDrop {
            drop_fn: Some(drop),
            ..
        }) => {
            direct.push((*drop, func.span));
        }
        Some(MirIntrinsic::LockWith { callback, .. }) => {
            direct.push((*callback, func.span));
        }
        Some(MirIntrinsic::TaskScopeRun { tasks, on_cancel }) => {
            direct.extend(tasks.iter().chain(on_cancel).map(|&id| (id, func.span)));
        }
        Some(MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard }) => {
            direct.push((*task_fn, func.span));
            direct.extend(on_cancel.iter().chain(discard).map(|&id| (id, func.span)));
        }
        Some(MirIntrinsic::ParForReduce {
            map_leaf, merge, ..
        }) => {
            direct.push((*map_leaf, func.span));
            direct.push((*merge, func.span));
        }
        _ => {}
    }
    for block in &func.blocks {
        for stmt in &block.stmts {
            match stmt {
                Statement::TableRetainMut { callback, span, .. }
                | Statement::ColumnsRetainMut { callback, span, .. }
                | Statement::ColumnsWithAt { callback, span, .. }
                | Statement::TablePairMut { callback, span, .. }
                | Statement::TableForEachPairMut { callback, span, .. } => {
                    direct.push((*callback, *span));
                }
                _ => {}
            }
        }
        if let Terminator::Call { callee, span, .. } = &block.terminator {
            // Failure-only drop glue is executable even if every normal
            // return path consumed the owned values.
            if let Some(cleanup) = func.call_cleanup.get(&block.id) {
                direct.extend(cleanup.iter().map(|&(_, drop)| (drop, *span)));
            }
            match callee {
                Operand::FuncRef(fid) => direct.push((*fid, *span)),
                _ => indirect.push(*span),
            }
        }
    }
    direct.sort_by_key(|(fid, sp)| (fid.0, sp.start));
    (direct, indirect)
}

/// A potential allocation, with each caller's call site and the final operation.
#[derive(Debug, Clone)]
pub struct AllocationPath {
    /// Possible allocation or call with no verified allocation summary.
    pub kind: &'static str,
    /// Ordered from the root to the site, including both endpoints.
    pub hops: Vec<(FuncId, Span)>,
}

/// Breadth-first search shared by the verifier and cost queries.
pub fn allocation_paths(module: &Module, root: &Function) -> Vec<AllocationPath> {
    let mut paths = Vec::new();
    let mut visited = HashSet::new();
    let mut parent: HashMap<FuncId, (FuncId, Span)> = HashMap::new();
    let mut queue = VecDeque::new();
    visited.insert(root.id);
    queue.push_back(root.id);

    while let Some(fid) = queue.pop_front() {
        let Some(f) = module.functions.get(fid.index()) else {
            continue;
        };
        let (direct, indirect) = callees_of(f);
        let intr_site = match &f.intrinsic {
            // Extern declarations are stubs, so an empty body cannot
            // establish allocation freedom. No foreign summary is currently
            // bound to the implementation that will be linked at runtime.
            _ if f.extern_c.is_some() => Some("ForeignCall"),
            Some(MirIntrinsic::ExternCall { .. }) => Some("ForeignCall"),
            Some(MirIntrinsic::SharedNew { .. }) => Some("SharedNew"),
            Some(MirIntrinsic::SharedClone { .. }) => Some("SharedClone"),
            Some(MirIntrinsic::SharedGet { .. }) => Some("SharedGet"),
            Some(MirIntrinsic::SharedRefCount { .. }) => Some("SharedRefCount"),
            Some(MirIntrinsic::SharedDrop { .. }) => Some("SharedDrop"),
            Some(MirIntrinsic::OnceGet { .. }) => Some("OnceInit"),
            Some(MirIntrinsic::OnceLockNew { .. }) => Some("OnceLockNew"),
            Some(MirIntrinsic::OnceLockCommit { .. }) => Some("OnceLockCommit"),
            Some(MirIntrinsic::FatPtrClone { .. }) => Some("FatPtrClone"),
            Some(MirIntrinsic::WeakDowngrade { .. }) => Some("WeakDowngrade"),
            Some(MirIntrinsic::WeakClone { .. }) => Some("WeakClone"),
            Some(MirIntrinsic::WeakUpgrade { .. }) => Some("WeakUpgrade"),
            Some(MirIntrinsic::WeakStrongCount { .. }) => Some("WeakStrongCount"),
            Some(MirIntrinsic::WeakWeakCount { .. }) => Some("WeakWeakCount"),
            Some(MirIntrinsic::WeakDrop { .. }) => Some("WeakDrop"),
            Some(MirIntrinsic::FatPtrMake { owned: true, .. }) => Some("BoxDynNew"),
            Some(MirIntrinsic::AtomicU64New) | Some(MirIntrinsic::AtomicBoolNew) => {
                Some("AtomicNew")
            }
            Some(MirIntrinsic::ChanNew { .. }) | Some(MirIntrinsic::ChanNewRendezvous { .. }) => {
                Some("ChanNew")
            }
            Some(MirIntrinsic::HandleSlot { op: crate::HandleOp::Publish, .. }) => Some("Box.publish"),
            Some(MirIntrinsic::LockNew { .. }) => Some("LockNew"),
            Some(MirIntrinsic::TaskScopeRun { .. })
            | Some(MirIntrinsic::TaskScopeNew)
            | Some(MirIntrinsic::TaskScopeSetLimit)
            | Some(MirIntrinsic::TaskSpawn { .. })
            | Some(MirIntrinsic::TaskScopeJoin) => Some("TaskScope"),
            Some(MirIntrinsic::ParForReduce { .. }) => Some("ParForReduce"),
            _ => None,
        }
        .map(|kind| DirectAllocSite { kind, span: f.span });
        let unknown = indirect.into_iter().map(|span| DirectAllocSite {
            kind: "IndirectCall",
            span,
        });
        for site in direct_alloc_sites(module, f)
            .into_iter()
            .chain(intr_site)
            .chain(unknown)
        {
            let mut hops = vec![(fid, site.span)];
            let mut cur = fid;
            while let Some(&(caller, span)) = parent.get(&cur) {
                hops.push((caller, span));
                cur = caller;
            }
            hops.reverse();
            // Synthesized dispatch shims have no source body. Attribute
            // those hops to the closest real call site in the chain.
            let mut source = root.span;
            for (_, span) in &mut hops {
                if span.is_synthetic() || *span == Span::default() {
                    *span = source;
                } else {
                    source = *span;
                }
            }
            paths.push(AllocationPath {
                kind: site.kind,
                hops,
            });
        }
        for (callee, span) in direct {
            if visited.insert(callee) {
                parent.insert(callee, (fid, span));
                queue.push_back(callee);
            }
        }
    }
    paths
}

/// Computes the shortest transitive call-graph path from every `@no_alloc` (and `@gpu`)
/// function to any reachable allocation site (including table growth/reserve),
/// cleanup allocation, or unprovable indirect call.
pub fn check_no_alloc(module: &Module) -> Result<(), Vec<MirDiagnostic>> {
    let mut diags = Vec::new();

    for root in &module.functions {
        if !root.is_no_alloc && !root.is_real_time && root.gpu_stage.is_none() {
            continue;
        }
        let attr = if root.gpu_stage.is_some() {
            "@gpu (implies @no_alloc)"
        } else {
            "@no_alloc"
        };

        for site in allocation_paths(module, root) {
            let path = site
                .hops
                .iter()
                .map(|(id, _)| module.functions[id.index()].name.as_str())
                .collect::<Vec<_>>()
                .join(" -> ");
            let Some(&(_, span)) = site.hops.last() else {
                continue;
            };
            let (code, message) = if site.kind == "IndirectCall" {
                ("E_INDIRECT_IN_NO_ALLOC", format!("{attr} function `{}` reaches indirect call via shortest path: {path} (cannot prove allocation-free)", root.name))
            } else if matches!(site.kind, "ForeignCall" | "ProviderCall") {
                let boundary = if site.kind == "ForeignCall" {
                    "foreign"
                } else {
                    "provider"
                };
                let code = if root.gpu_stage.is_some() && site.kind == "ProviderCall" {
                    "E_GPU_EFFECT"
                } else {
                    "E_INDIRECT_IN_NO_ALLOC"
                };
                (code, format!("{attr} function `{}` reaches a {boundary} call via shortest path: {path} (no verified allocation summary)", root.name))
            } else if site.kind == "Print" {
                ("E_ALLOC_IN_NO_ALLOC", format!("{attr} function `{}` reaches `print`/`println` via shortest path: {path} (I/O is forbidden in @no_alloc)", root.name))
            } else {
                ("E_ALLOC_IN_NO_ALLOC",format!("{attr} function `{}` reaches `{}` via shortest path: {path} [allocates via {}]",root.name,site.kind,site.kind))
            };
            let mut d = MirDiagnostic::error(code, message, span).with_func(&root.name);
            if site.hops.len() > 1 {
                d = d.with_note(format!("shortest call path: {path}"));
            }
            diags.push(d);
        }
    }
    if diags.is_empty() {
        Ok(())
    } else {
        Err(diags)
    }
}

/// Classification of copying, borrowing/aliasing, and shared-ownership costs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnershipCostKind {
    /// Value copy exceeding 64 bytes (or aggregate clone).
    LargeCopy,
    /// Zero-copy shared/mutable borrow or slice/column view.
    BorrowView,
    /// Operation guarded by a runtime aliasing or handle exclusivity check.
    RuntimeAliasCheck,
    /// Atomic reference-counted shared/weak ownership (`Shared<T>` / `Weak<T>`).
    SharedAtomic,
    /// Heap-boxed trait object (`Box<dyn Trait>`) with indirect dispatch.
    BoxDyn,
}

/// Single ownership, copying, aliasing, or shared-ownership cost site in MIR.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnershipCostSite {
    pub kind: OwnershipCostKind,
    pub op: &'static str,
    pub estimated_bytes: Option<u32>,
    pub allocates: bool,
    pub atomic: bool,
    pub note: &'static str,
    pub span: Span,
}

fn mir_type_bytes_est(module: &Module, ty: &crate::Type, depth: u8) -> Option<u32> {
    use crate::Type;
    if depth > 8 {
        return None;
    }
    Some(match ty {
        Type::Unit => 0,
        Type::Bool => 1,
        Type::I32 | Type::U32 | Type::F32 => 4,
        Type::I64 | Type::U64 | Type::F64 | Type::Vec2 => 8,
        Type::Vec3 | Type::Handle(_) => 12,
        Type::Vec4 | Type::Slice { .. } | Type::Columns(_) => 16,
        Type::Mat4 => 64,
        Type::Table(_) => crate::type_size_align(module, ty, crate::LayoutRule::Abi)?.0,
        Type::Ref { .. } | Type::Func(_) => 8,
        Type::ColumnsView { fields, .. } => (fields.len() as u32).saturating_mul(8).saturating_add(8),
        Type::Array(elem, len) => mir_type_bytes_est(module, elem, depth + 1)?.saturating_mul(*len),
        Type::Tuple(elems) => elems.iter().try_fold(0u32, |acc, e| {
            Some(acc.saturating_add(mir_type_bytes_est(module, e, depth + 1)?))
        })?,
        Type::Struct(sid) => module.structs.get(sid.index())?.fields.iter().try_fold(0u32, |acc, f| {
            Some(acc.saturating_add(mir_type_bytes_est(module, &f.ty, depth + 1)?))
        })?,
        Type::Enum(eid) => {
            let max_p = module.enums.get(eid.index())?.variants.iter().try_fold(0u32, |m, v| {
                let sz = v.payload.iter().try_fold(0u32, |acc, p| {
                    Some(acc.saturating_add(mir_type_bytes_est(module, p, depth + 1)?))
                })?;
                Some(m.max(sz))
            })?;
            if max_p == 0 { 4 } else { 8u32.saturating_add(max_p) }
        }
    })
}

/// Collects copying, aliasing, borrow-view, and shared-ownership cost sites for one function.
pub fn ownership_cost_sites(module: &Module, func: &Function) -> Vec<OwnershipCostSite> {
    let mut sites = Vec::new();
    match &func.intrinsic {
        Some(MirIntrinsic::SharedNew { .. }) => sites.push(OwnershipCostSite {
            kind: OwnershipCostKind::SharedAtomic,
            op: "SharedNew",
            estimated_bytes: None,
            allocates: true,
            atomic: true,
            note: "Heap-allocates Shared<T> control block with atomic refcounts.",
            span: func.span,
        }),
        Some(MirIntrinsic::SharedClone { .. }) => sites.push(OwnershipCostSite {
            kind: OwnershipCostKind::SharedAtomic,
            op: "SharedClone",
            estimated_bytes: Some(0),
            allocates: false,
            atomic: true,
            note: "Atomic fetch_add refcount increment (cache-line contention across threads).",
            span: func.span,
        }),
        Some(MirIntrinsic::SharedDrop { .. }) => sites.push(OwnershipCostSite {
            kind: OwnershipCostKind::SharedAtomic,
            op: "SharedDrop",
            estimated_bytes: Some(0),
            allocates: false,
            atomic: true,
            note: "Atomic fetch_sub refcount decrement; frees control block at zero.",
            span: func.span,
        }),
        Some(MirIntrinsic::OnceGet { .. }) => sites.push(OwnershipCostSite {
            kind: OwnershipCostKind::SharedAtomic,
            op: "OnceInit",
            estimated_bytes: None,
            allocates: true,
            atomic: true,
            note: "Thread-safe lazy once-initialization of `@once const` storage.",
            span: func.span,
        }),
        Some(MirIntrinsic::WeakDowngrade { .. })
        | Some(MirIntrinsic::WeakClone { .. })
        | Some(MirIntrinsic::WeakUpgrade { .. })
        | Some(MirIntrinsic::WeakDrop { .. }) => sites.push(OwnershipCostSite {
            kind: OwnershipCostKind::SharedAtomic,
            op: "WeakAtomicOp",
            estimated_bytes: Some(0),
            allocates: false,
            atomic: true,
            note: "Atomic weak/strong refcount operation on Shared<T> control block.",
            span: func.span,
        }),
        Some(MirIntrinsic::FatPtrMake { owned: true, .. }) => sites.push(OwnershipCostSite {
            kind: OwnershipCostKind::BoxDyn,
            op: "BoxDynNew",
            estimated_bytes: None,
            allocates: true,
            atomic: false,
            note: "Heap-allocates owned Box<dyn Trait> payload with dynamic vtable dispatch.",
            span: func.span,
        }),
        _ => {}
    }

    let push_large_copy = |sites: &mut Vec<OwnershipCostSite>, operand: &Operand, span: Span| {
        if let Operand::Copy(src) = operand {
            if let Ok((ty, _)) = crate::verify::place_type(module, func, src) {
                if let Some(bytes) = mir_type_bytes_est(module, &ty, 0) {
                    if bytes > 64 && !matches!(ty, crate::Type::Ref { .. }) {
                        sites.push(OwnershipCostSite {
                            kind: OwnershipCostKind::LargeCopy,
                            op: "LargeValueCopy",
                            estimated_bytes: Some(bytes),
                            allocates: false,
                            atomic: false,
                            note: "Copies >64 bytes by value; prefer passing a view or mut borrow.",
                            span,
                        });
                    }
                }
            }
        }
    };

    for block in &func.blocks {
        for stmt in &block.stmts {
            match stmt {
                Statement::Assign { rvalue, span, .. } => match rvalue {
                    Rvalue::Use(op @ Operand::Copy(_)) => push_large_copy(&mut sites, op, *span),
                    Rvalue::Borrow { .. }
                    | Rvalue::BufferView { .. }
                    | Rvalue::FreezeBuffer { .. }
                    | Rvalue::ColumnsProject { .. } => {
                        let op = match rvalue {
                            Rvalue::Borrow { mutable: true, .. } => "MutBorrow",
                            Rvalue::Borrow { mutable: false, .. } => "SharedBorrow",
                            Rvalue::BufferView { .. } => "BufferView",
                            Rvalue::FreezeBuffer { .. } => "FreezeBuffer",
                            Rvalue::ColumnsProject { .. } => "ColumnsProject",
                            _ => unreachable!(),
                        };
                        sites.push(OwnershipCostSite {
                            kind: OwnershipCostKind::BorrowView,
                            op,
                            estimated_bytes: Some(0),
                            allocates: false,
                            atomic: false,
                            note: "Zero-copy borrow/view (checked statically, no heap allocation).",
                            span: *span,
                        });
                    }
                    Rvalue::TableGetMut { .. } => sites.push(OwnershipCostSite {
                        kind: OwnershipCostKind::RuntimeAliasCheck,
                        op: "TableGetMut",
                        estimated_bytes: Some(0),
                        allocates: false,
                        atomic: false,
                        note: "Runtime generational handle validation (StaleHandle / WrongTable).",
                        span: *span,
                    }),
                    _ => {}
                },
                Statement::TablePairMut { span, .. } => sites.push(OwnershipCostSite {
                    kind: OwnershipCostKind::RuntimeAliasCheck,
                    op: "TablePairMut",
                    estimated_bytes: Some(0),
                    allocates: false,
                    atomic: false,
                    note: "Runtime exclusivity check verifying a != b (traps AliasedPairMut).",
                    span: *span,
                }),
                Statement::TableForEachPairMut { span, .. } => sites.push(OwnershipCostSite {
                    kind: OwnershipCostKind::RuntimeAliasCheck,
                    op: "TableForEachPairMut",
                    estimated_bytes: Some(0),
                    allocates: false,
                    atomic: false,
                    note: "Disjoint unordered pair iteration (O(n^2) visits, zero heap allocation).",
                    span: *span,
                }),
                _ => {}
            }
        }
        match &block.terminator {
            Terminator::Call { args, span, .. } => {
                for arg in args {
                    push_large_copy(&mut sites, arg, *span);
                }
            }
            Terminator::Return { value, span } => {
                push_large_copy(&mut sites, value, *span);
            }
            _ => {}
        }
    }
    sites
}

pub mod suspension;
pub use suspension::{
    check_may_park_roots, check_real_time_roots, classify_function_execution, suspension_paths,
    ExecutionClass, SuspensionPath,
};

#[cfg(test)]
mod tests;
