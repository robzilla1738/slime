use std::collections::{HashMap, HashSet, VecDeque};

use crate::ir::{Function, MirIntrinsic, Module, Statement};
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
        MirIntrinsic::NetWait { .. } => Some((ExecutionClass::MayPark, "NetWait")),
        MirIntrinsic::TaskScopeRun { .. } => Some((ExecutionClass::MayPark, "TaskScopeRun")),
        MirIntrinsic::TaskScopeJoin => Some((ExecutionClass::MayPark, "TaskScopeJoin")),
        MirIntrinsic::TaskSpawn { .. } => Some((ExecutionClass::MayPark, "TaskSpawn")),
        MirIntrinsic::ParForReduce { .. } => Some((ExecutionClass::MayPark, "ParForReduce")),
        MirIntrinsic::LockAcquire => Some((ExecutionClass::WorkerBlocking, "LockAcquire")),
        MirIntrinsic::LockWith { .. } => Some((ExecutionClass::WorkerBlocking, "LockWith")),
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
        | MirIntrinsic::ChanTrySendOwned { .. }
        | MirIntrinsic::ChanTryRecv { .. }
        | MirIntrinsic::ChanRecvState { .. }
        | MirIntrinsic::ChanClose
        | MirIntrinsic::LockRelease
        | MirIntrinsic::FAsinF32
        | MirIntrinsic::FAcosF32
        | MirIntrinsic::FAsinF64
        | MirIntrinsic::FAcosF64 => None,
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
        let attr_site = (f.is_worker_blocking && fid != root.id).then_some(Site {
            class: ExecutionClass::WorkerBlocking,
            reason: "WorkerBlocking",
            span: f.span,
        });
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

/// Classifies `root` across its transitive MIR call graph, including both
/// allocation freedom and parking/blocking/indirect behavior.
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
        && !super::allocation_paths(module, root).is_empty()
    {
        worst = ExecutionClass::WorkerBlocking;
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
/// no task parking, no worker-thread blocking, and no unverified indirect calls).
pub fn check_real_time_roots(module: &Module, roots: &[FuncId]) -> Result<(), Vec<MirDiagnostic>> {
    let mut diags = Vec::new();
    for &rid in roots {
        let Some(root) = module.functions.get(rid.index()) else {
            continue;
        };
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
