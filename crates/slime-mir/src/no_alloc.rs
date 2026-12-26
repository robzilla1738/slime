use std::collections::{HashMap, HashSet, VecDeque};

use crate::ir::{Function, Module, Operand, Rvalue, Statement, Terminator};
use crate::span::{MirDiagnostic, Span};
use crate::types::FuncId;

#[derive(Clone, Debug)]
struct DirectAllocSite {
    kind: &'static str,
    span: Span,
}

fn direct_alloc_sites(func: &Function) -> Vec<DirectAllocSite> {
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
                    rvalue: Rvalue::TableNew { .. },
                    span,
                    ..
                } => sites.push(DirectAllocSite {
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
    /// Operation requiring memory or an indirect call with unknown effects.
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
            Some(crate::ir::MirIntrinsic::SharedNew { .. }) => Some("SharedNew"),
            Some(crate::ir::MirIntrinsic::SharedClone { .. }) => Some("SharedClone"),
            Some(crate::ir::MirIntrinsic::SharedGet { .. }) => Some("SharedGet"),
            Some(crate::ir::MirIntrinsic::SharedRefCount { .. }) => Some("SharedRefCount"),
            Some(crate::ir::MirIntrinsic::SharedDrop { .. }) => Some("SharedDrop"),
            Some(crate::ir::MirIntrinsic::FatPtrMake { owned: true, .. }) => Some("BoxDynNew"),
            Some(crate::ir::MirIntrinsic::AtomicU64New)
            | Some(crate::ir::MirIntrinsic::AtomicBoolNew) => Some("AtomicNew"),
            Some(crate::ir::MirIntrinsic::ChanNew { .. })
            | Some(crate::ir::MirIntrinsic::ChanNewRendezvous { .. }) => Some("ChanNew"),
            Some(crate::ir::MirIntrinsic::LockNew { .. }) => Some("LockNew"),
            Some(crate::ir::MirIntrinsic::TaskScopeRun { .. })
            | Some(crate::ir::MirIntrinsic::TaskScopeNew)
            | Some(crate::ir::MirIntrinsic::TaskSpawn { .. })
            | Some(crate::ir::MirIntrinsic::TaskScopeJoin) => Some("TaskScope"),
            Some(crate::ir::MirIntrinsic::ParForReduce { .. }) => Some("ParForReduce"),
            _ => None,
        }
        .map(|kind| DirectAllocSite { kind, span: f.span });
        let unknown = indirect.into_iter().map(|span| DirectAllocSite {
            kind: "IndirectCall",
            span,
        });
        for site in direct_alloc_sites(f)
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
        if !root.is_no_alloc && root.gpu_stage.is_none() {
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
