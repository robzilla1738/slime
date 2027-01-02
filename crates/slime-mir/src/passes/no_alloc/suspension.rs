use std::collections::{HashMap, HashSet, VecDeque};

use crate::ir::{Function, MirIntrinsic, Module, Rvalue, Statement};
use crate::span::{MirDiagnostic, Span};
use crate::types::FuncId;

use super::callees_of;

/// Execution/suspension safety class of a function or call chain.
///
/// Ordered from strictest (`RealTimeSafe`) to least predictable (`Unknown`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExecutionClass {
    /// Zero heap allocation, zero task parking, zero worker-thread blocking,
    /// and no unverified indirect or foreign calls.
    RealTimeSafe,
    /// May cooperatively park a task on a channel, timer, join, or `Net.wait`,
    /// without blocking the OS worker thread.
    MayPark,
    /// May block the OS worker thread (blocking I/O, mutex wait, print, foreign call).
    WorkerBlocking,
    /// Reaches an unresolved indirect call or unannotated provider boundary.
    Unknown,
}

impl ExecutionClass {
    /// Canonical lowercase name for diagnostics and reports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RealTimeSafe => "real_time_safe",
            Self::MayPark => "may_park",
            Self::WorkerBlocking => "worker_blocking",
            Self::Unknown => "unknown",
        }
    }
}

/// Shortest call-graph path from a root function to a non-real-time operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuspensionPath {
    /// Classification of the terminal site.
    pub class: ExecutionClass,
    /// Short stable label for the operation (e.g. `"ChanRecv"`, `"Fs.open"`).
    pub reason: &'static str,
    /// Ordered call chain from root to the offending operation.
    pub hops: Vec<(FuncId, Span)>,
}

struct Site {
    class: ExecutionClass,
    reason: &'static str,
    span: Span,
}

fn classify_cap_call(cap: &str, method: &str) -> (ExecutionClass, &'static str) {
    match (cap, method) {
        ("Net", "wait") => (ExecutionClass::MayPark, "Net.wait"),
        ("Clock", "sleep_until_ns") => (ExecutionClass::MayPark, "Clock.sleep_until_ns"),
        ("Fs", _) => (ExecutionClass::WorkerBlocking, "Fs"),
        ("Db", _) => (ExecutionClass::WorkerBlocking, "Db"),
        ("Stdio", _) => (ExecutionClass::WorkerBlocking, "Stdio"),
        ("Process", _) => (ExecutionClass::WorkerBlocking, "Process"),
        ("Net", op) if op.starts_with("h3_") => (ExecutionClass::WorkerBlocking, "NetBlocking"),
        ("Http", _) => (ExecutionClass::WorkerBlocking, "Http"),
        ("Tls", _) => (ExecutionClass::WorkerBlocking, "Tls"),
        ("Desktop", _) => (ExecutionClass::WorkerBlocking, "Desktop"),
        ("Console", _) => (ExecutionClass::WorkerBlocking, "Console"),
        (
            "Net",
            "tcp_listen"
            | "tcp_listen_addr"
            | "tcp_connect"
            | "tcp_connect_host"
            | "tcp_connect_host_phased"
            | "tcplistener_accept"
            | "tcpstream_read_into"
            | "tcpstream_write",
        ) => (ExecutionClass::WorkerBlocking, "NetBlocking"),
        ("Input", _) | ("Audio", _) | ("Window", _) | ("Clock", _) | ("Random", _)
        | ("Env", _) | ("Args", _) | ("Gpu", _) => (ExecutionClass::Unknown, "ProviderCall"),
        _ => (ExecutionClass::Unknown, "ProviderCall"),
    }
}

fn classify_intrinsic(func: &Function) -> Option<(ExecutionClass, &'static str)> {
    if func.extern_c.is_some() {
        return Some((ExecutionClass::WorkerBlocking, "ForeignCall"));
    }
    match func.intrinsic.as_ref()? {
        MirIntrinsic::ExternCall { .. } => Some((ExecutionClass::WorkerBlocking, "ForeignCall")),
        MirIntrinsic::ChanSend { .. } => Some((ExecutionClass::MayPark, "ChanSend")),
        MirIntrinsic::ChanRecv { .. } => Some((ExecutionClass::MayPark, "ChanRecv")),
        MirIntrinsic::ChanRecvWait { .. } => Some((ExecutionClass::MayPark, "ChanRecvWait")),
        MirIntrinsic::ChanSendWait { .. } => Some((ExecutionClass::MayPark, "ChanSendWait")),
        MirIntrinsic::ChanTrySendOwned { .. } => {
            Some((ExecutionClass::WorkerBlocking, "ChanTrySendOwned"))
        }
        MirIntrinsic::ChanTryRecv { .. } => Some((ExecutionClass::WorkerBlocking, "ChanTryRecv")),
        MirIntrinsic::ChanRecvState { .. } => {
            Some((ExecutionClass::WorkerBlocking, "ChanRecvState"))
        }
        MirIntrinsic::NetWait { .. } => Some((ExecutionClass::MayPark, "NetWait")),
        MirIntrinsic::TaskScopeRun { .. } => Some((ExecutionClass::MayPark, "TaskScopeRun")),
        MirIntrinsic::TaskScopeJoin => Some((ExecutionClass::MayPark, "TaskScopeJoin")),
        MirIntrinsic::TaskScopeSetDeadline => {
            Some((ExecutionClass::WorkerBlocking, "TaskScopeSetDeadline"))
        }
        MirIntrinsic::TaskScopeCancel => {
            Some((ExecutionClass::WorkerBlocking, "TaskScopeCancel"))
        }
        MirIntrinsic::TaskScopeStat => Some((ExecutionClass::WorkerBlocking, "TaskScopeStat")),
        MirIntrinsic::ChanSelectWait => Some((ExecutionClass::MayPark, "ChanSelectWait")),
        MirIntrinsic::TaskSpawn { .. } => Some((ExecutionClass::MayPark, "TaskSpawn")),
        MirIntrinsic::ParForReduce { .. } => Some((ExecutionClass::MayPark, "ParForReduce")),
        MirIntrinsic::LockAcquire => Some((ExecutionClass::WorkerBlocking, "LockAcquire")),
        MirIntrinsic::LockRelease => Some((ExecutionClass::WorkerBlocking, "LockRelease")),
        MirIntrinsic::LockWith { .. } => Some((ExecutionClass::WorkerBlocking, "LockWith")),
        MirIntrinsic::HandleSlot { .. } => Some((ExecutionClass::WorkerBlocking, "HandleSlot")),
        MirIntrinsic::LockDrop { .. } => Some((ExecutionClass::WorkerBlocking, "LockDrop")),
        MirIntrinsic::LockClone | MirIntrinsic::LockRefCount => None,
        MirIntrinsic::LockSet { .. } => Some((ExecutionClass::WorkerBlocking, "LockSet")),
        MirIntrinsic::OnceLockBegin { .. } => Some((ExecutionClass::WorkerBlocking, "OnceLockBegin")),
        MirIntrinsic::OnceLockNew { .. } | MirIntrinsic::OnceLockClone { .. } | MirIntrinsic::OnceLockDrop { .. }
        | MirIntrinsic::OnceLockIsInit { .. } | MirIntrinsic::OnceLockCommit { .. }
        | MirIntrinsic::OnceLockAbort { .. } | MirIntrinsic::OnceLockRead { .. }
        | MirIntrinsic::FatPtrClone { .. } => None,
        MirIntrinsic::ChanClose => Some((ExecutionClass::WorkerBlocking, "ChanClose")),
        MirIntrinsic::ChanStat => Some((ExecutionClass::WorkerBlocking, "ChanStat")),
        MirIntrinsic::ChanDrop => Some((ExecutionClass::WorkerBlocking, "ChanDrop")),
        MirIntrinsic::FatPtrCall { .. } | MirIntrinsic::FatPtrDrop { .. } => {
            Some((ExecutionClass::Unknown, "IndirectCall"))
        }
        MirIntrinsic::AtomicU64Load
        | MirIntrinsic::AtomicU64Store
        | MirIntrinsic::AtomicU64FetchAdd
        | MirIntrinsic::AtomicU64CompareExchange
        | MirIntrinsic::AtomicBoolLoad
        | MirIntrinsic::AtomicBoolStore
        | MirIntrinsic::AtomicBoolSwap
        | MirIntrinsic::FAsinF32
        | MirIntrinsic::FAcosF32
        | MirIntrinsic::FAsinF64
        | MirIntrinsic::FAcosF64
        | MirIntrinsic::SecretMarkBuf => None,
        _ => None,
    }
}

fn direct_suspension_sites(func: &Function) -> Vec<Site> {
    let mut sites = Vec::new();
    for block in &func.blocks {
        for stmt in &block.stmts {
            match stmt {
                Statement::CapabilityCall {
                    cap, method, span, ..
                } => {
                    let (class, reason) = classify_cap_call(cap, method);
                    sites.push(Site {
                        class,
                        reason,
                        span: *span,
                    });
                }
                Statement::Print { span, .. } => sites.push(Site {
                    class: ExecutionClass::WorkerBlocking,
                    reason: "Print",
                    span: *span,
                }),
                _ => {}
            }
        }
    }
    sites
}

fn build_hops(
    parent: &HashMap<FuncId, (FuncId, Span)>,
    root: &Function,
    fid: FuncId,
    span: Span,
) -> Vec<(FuncId, Span)> {
    let mut hops = vec![(fid, span)];
    let mut cur = fid;
    while let Some(&(caller, call_span)) = parent.get(&cur) {
        hops.push((caller, call_span));
        cur = caller;
    }
    hops.reverse();
    let mut source = root.span;
    for (_, hop_span) in &mut hops {
        if hop_span.is_synthetic() || *hop_span == Span::default() {
            *hop_span = source;
        } else {
            source = *hop_span;
        }
    }
    hops
}

/// Computes shortest transitive paths from `root` to every parking, blocking,
/// or unknown execution site.
pub fn suspension_paths(module: &Module, root: &Function) -> Vec<SuspensionPath> {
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
        let intr_site = classify_intrinsic(f).map(|(class, reason)| Site {
            class,
            reason,
            span: f.span,
        });
        let attr_site = if f.is_worker_blocking && fid != root.id {
            Some(Site {
                class: ExecutionClass::WorkerBlocking,
                reason: "WorkerBlocking",
                span: f.span,
            })
        } else if f.is_may_park && fid != root.id {
            Some(Site {
                class: ExecutionClass::MayPark,
                reason: "MayPark",
                span: f.span,
            })
        } else {
            None
        };
        let indirect_sites = indirect.into_iter().map(|span| Site {
            class: ExecutionClass::Unknown,
            reason: "IndirectCall",
            span,
        });
        for site in direct_suspension_sites(f)
            .into_iter()
            .chain(intr_site)
            .chain(attr_site)
            .chain(indirect_sites)
        {
            paths.push(SuspensionPath {
                class: site.class,
                reason: site.reason,
                hops: build_hops(&parent, root, fid, site.span),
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

/// Real-time hazard outside parking/blocking (heap-freeing drop, hidden mutable global init).
struct RealTimeExtraPath {
    code: &'static str,
    detail: String,
    hops: Vec<(FuncId, Span)>,
}

struct DfsFrame {
    fid: FuncId,
    edges: Vec<(FuncId, Span)>,
    next_idx: usize,
}

fn find_call_cycle(module: &Module, root: &Function) -> Option<Vec<(FuncId, Span)>> {
    let mut state: HashMap<FuncId, u8> = HashMap::new();
    let mut path: Vec<(FuncId, Span)> = vec![(root.id, root.span)];
    let (direct, _) = callees_of(root);
    state.insert(root.id, 1);
    let mut stack = vec![DfsFrame {
        fid: root.id,
        edges: direct,
        next_idx: 0,
    }];

    while let Some(frame) = stack.last_mut() {
        if frame.next_idx >= frame.edges.len() {
            state.insert(frame.fid, 2);
            stack.pop();
            path.pop();
            continue;
        }
        let (callee, call_span) = frame.edges[frame.next_idx];
        frame.next_idx += 1;
        match state.get(&callee).copied().unwrap_or(0) {
            1 => {
                let start = path.iter().position(|(id, _)| *id == callee).unwrap_or(0);
                let mut cyc = path[start..].to_vec();
                cyc.push((callee, call_span));
                return Some(cyc);
            }
            2 => continue,
            _ => {
                let Some(f) = module.functions.get(callee.index()) else {
                    continue;
                };
                state.insert(callee, 1);
                path.push((callee, call_span));
                let (next_edges, _) = callees_of(f);
                stack.push(DfsFrame {
                    fid: callee,
                    edges: next_edges,
                    next_idx: 0,
                });
            }
        }
    }
    None
}

fn real_time_extra_paths(module: &Module, root: &Function) -> Vec<RealTimeExtraPath> {
    let mut out = Vec::new();
    let mut visited = HashSet::new();
    let mut parent: HashMap<FuncId, (FuncId, Span)> = HashMap::new();
    let mut queue = VecDeque::new();
    visited.insert(root.id);
    queue.push_back(root.id);

    while let Some(fid) = queue.pop_front() {
        let Some(f) = module.functions.get(fid.index()) else {
            continue;
        };
        let mut push_extra = |code: &'static str, detail: String, span: Span| {
            out.push(RealTimeExtraPath {
                code,
                detail,
                hops: build_hops(&parent, root, fid, span),
            });
        };
        match f.intrinsic.as_ref() {
            Some(MirIntrinsic::AtomicU64Drop) => {
                push_extra("E_ALLOC_IN_REAL_TIME", "AtomicU64Drop".to_owned(), f.span);
            }
            Some(MirIntrinsic::AtomicBoolDrop) => {
                push_extra("E_ALLOC_IN_REAL_TIME", "AtomicBoolDrop".to_owned(), f.span);
            }
            _ => {}
        }
        for block in &f.blocks {
            for stmt in &block.stmts {
                match stmt {
                    Statement::WriteGlobal { global, span, .. } => {
                        let gname = module
                            .globals
                            .get(global.index())
                            .map_or("?", |g| g.name.as_str());
                        push_extra(
                            "E_HIDDEN_INIT_IN_REAL_TIME",
                            format!("mutable global write `{gname}`"),
                            *span,
                        );
                    }
                    Statement::Assign {
                        rvalue: Rvalue::ReadGlobal(global),
                        span,
                        ..
                    } => {
                        let g = module.globals.get(global.index());
                        if g.is_none_or(|def| def.is_mut) {
                            let gname = g.map_or("?", |def| def.name.as_str());
                            push_extra(
                                "E_HIDDEN_INIT_IN_REAL_TIME",
                                format!("mutable global read `{gname}`"),
                                *span,
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        let (direct, _) = callees_of(f);
        for (callee, span) in direct {
            if visited.insert(callee) {
                parent.insert(callee, (fid, span));
                queue.push_back(callee);
            }
        }
    }
    out
}

/// Classifies `root` across its transitive MIR call graph, including allocation
/// freedom, parking/blocking/indirect behavior, recursion, and hidden mutable-global init.
pub fn classify_function_execution(
    module: &Module,
    root: &Function,
) -> (ExecutionClass, Vec<SuspensionPath>) {
    let paths = suspension_paths(module, root);
    let mut worst = paths
        .iter()
        .map(|p| p.class)
        .max()
        .unwrap_or(ExecutionClass::RealTimeSafe);
    if worst == ExecutionClass::RealTimeSafe
        && module.functions.iter().any(|f| f.id == root.id)
    {
        if !super::allocation_paths(module, root).is_empty()
            || !real_time_extra_paths(module, root).is_empty()
        {
            worst = ExecutionClass::WorkerBlocking;
        } else if find_call_cycle(module, root).is_some() {
            worst = ExecutionClass::Unknown;
        }
    }
    (worst, paths)
}

fn format_path(module: &Module, hops: &[(FuncId, Span)]) -> String {
    hops.iter()
        .map(|(id, _)| module.functions[id.index()].name.as_str())
        .collect::<Vec<_>>()
        .join(" -> ")
}

/// Verifies every function in `roots` is strictly real-time safe (no allocation,
/// no heap-freeing sync drops, no hidden mutable-global initialization, no
/// unbounded recursion, no task parking, no worker-thread blocking, and no
/// unverified indirect or foreign calls).
pub fn check_real_time_roots(module: &Module, roots: &[FuncId]) -> Result<(), Vec<MirDiagnostic>> {
    let mut diags = Vec::new();
    for &rid in roots {
        let Some(root) = module.functions.get(rid.index()) else {
            continue;
        };
        if let Some(cycle) = find_call_cycle(module, root) {
            let path = format_path(module, &cycle);
            let span = cycle.last().map_or(root.span, |&(_, sp)| sp);
            let mut d = MirDiagnostic::error(
                "E_RECURSION_IN_REAL_TIME",
                format!(
                    "@real_time function `{}` reaches unbounded recursion cycle: {path}",
                    root.name
                ),
                span,
            )
            .with_func(&root.name);
            d = d.with_note(format!("recursion cycle: {path}"));
            diags.push(d);
        }
        for site in real_time_extra_paths(module, root) {
            let Some(&(_, span)) = site.hops.last() else {
                continue;
            };
            let path = format_path(module, &site.hops);
            let mut d = MirDiagnostic::error(
                site.code,
                format!(
                    "@real_time function `{}` reaches {} via shortest path: {path}",
                    root.name, site.detail
                ),
                span,
            )
            .with_func(&root.name);
            if site.hops.len() > 1 {
                d = d.with_note(format!("shortest call path: {path}"));
            }
            diags.push(d);
        }
        for site in super::allocation_paths(module, root) {
            if site.kind == "IndirectCall" || site.kind == "ProviderCall" || site.kind == "ForeignCall" {
                continue;
            }
            let Some(&(_, span)) = site.hops.last() else {
                continue;
            };
            let path = format_path(module, &site.hops);
            let mut d = MirDiagnostic::error(
                "E_ALLOC_IN_REAL_TIME",
                format!(
                    "@real_time function `{}` reaches `{}` via shortest path: {path}",
                    root.name, site.kind
                ),
                span,
            )
            .with_func(&root.name);
            if site.hops.len() > 1 {
                d = d.with_note(format!("shortest call path: {path}"));
            }
            diags.push(d);
        }
        for site in suspension_paths(module, root) {
            let Some(&(_, span)) = site.hops.last() else {
                continue;
            };
            let path = format_path(module, &site.hops);
            let (code, kind) = match site.class {
                ExecutionClass::RealTimeSafe => continue,
                ExecutionClass::MayPark => ("E_PARK_IN_REAL_TIME", "parking operation"),
                ExecutionClass::WorkerBlocking => {
                    ("E_BLOCKING_IN_REAL_TIME", "worker-blocking operation")
                }
                ExecutionClass::Unknown => ("E_INDIRECT_IN_REAL_TIME", "unverified call"),
            };
            let mut d = MirDiagnostic::error(
                code,
                format!(
                    "@real_time function `{}` reaches {kind} `{}` via shortest path: {path}",
                    root.name, site.reason
                ),
                span,
            )
            .with_func(&root.name);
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

/// Verifies every function in `roots` may park cooperatively but never blocks an
/// OS worker thread or calls an unverified target that could block.
pub fn check_may_park_roots(module: &Module, roots: &[FuncId]) -> Result<(), Vec<MirDiagnostic>> {
    let mut diags = Vec::new();
    for &rid in roots {
        let Some(root) = module.functions.get(rid.index()) else {
            continue;
        };
        for site in suspension_paths(module, root) {
            let (code, kind) = match site.class {
                ExecutionClass::RealTimeSafe | ExecutionClass::MayPark => continue,
                ExecutionClass::WorkerBlocking => {
                    ("E_BLOCKING_IN_MAY_PARK", "worker-blocking operation")
                }
                ExecutionClass::Unknown => (
                    "E_INDIRECT_IN_MAY_PARK",
                    "unverified call that may block",
                ),
            };
            let Some(&(_, span)) = site.hops.last() else {
                continue;
            };
            let path = format_path(module, &site.hops);
            let mut d = MirDiagnostic::error(
                code,
                format!(
                    "@may_park function `{}` reaches {kind} `{}` via shortest path: {path}",
                    root.name, site.reason
                ),
                span,
            )
            .with_func(&root.name);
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
