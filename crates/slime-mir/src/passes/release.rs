use std::collections::{HashMap, HashSet, VecDeque};

use crate::ir::{Function, Module, Operand, Statement, Terminator};
use crate::span::{MirDiagnostic, Span};
use crate::types::FuncId;

/// Returns `true` if `func` is a test/dev-only entry function excluded from release reachability.
pub fn is_test_or_dev_fn(func: &Function) -> bool {
    func.name.starts_with("__test_") || func.name.starts_with("__slime_test_")
}

/// Computes the release entry-point roots excluding all test/dev functions.
pub fn release_roots(module: &Module, explicit: &[FuncId]) -> Vec<FuncId> {
    if !explicit.is_empty() {
        return explicit
            .iter()
            .copied()
            .filter(|fid| {
                module
                    .functions
                    .get(fid.index())
                    .is_some_and(|f| !is_test_or_dev_fn(f))
            })
            .collect();
    }
    let mut roots = Vec::new();
    for &fid in &module.entry_points {
        if module
            .functions
            .get(fid.index())
            .is_some_and(|f| !is_test_or_dev_fn(f))
            && !roots.contains(&fid)
        {
            roots.push(fid);
        }
    }
    for f in &module.functions {
        if !is_test_or_dev_fn(f)
            && (f.is_pub || f.name == "main")
            && !roots.contains(&f.id)
        {
            roots.push(f.id);
        }
    }
    roots
}

fn direct_replay_caps(func: &Function) -> Vec<(String, Span)> {
    let mut out = Vec::new();
    for block in &func.blocks {
        for stmt in &block.stmts {
            if let Statement::CapabilityCall {
                cap, method, span, ..
            } = stmt
            {
                if cap == "Replay" {
                    out.push((format!("{}.{}", cap, method), *span));
                }
            }
        }
    }
    out
}

fn callees_of(func: &Function) -> Vec<(FuncId, Span)> {
    let mut out = Vec::new();
    for block in &func.blocks {
        for stmt in &block.stmts {
            match stmt {
                Statement::TableRetainMut { callback, span, .. }
                | Statement::ColumnsRetainMut { callback, span, .. }
                | Statement::ColumnsWithAt { callback, span, .. }
                | Statement::TablePairMut { callback, span, .. }
                | Statement::TableForEachPairMut { callback, span, .. } => {
                    out.push((*callback, *span));
                }
                _ => {}
            }
        }
        if let Terminator::Call {
            callee: Operand::FuncRef(fid),
            span,
            ..
        } = &block.terminator
        {
            out.push((*fid, *span));
        }
    }
    out.sort_by_key(|(fid, sp)| (fid.0, sp.start));
    out
}

/// Hard §13 release invariant check:
/// Rejects any release root that transitively reaches a dev-only `"Replay"` capability call
/// or a test function, reporting the exact source span and shortest call chain.
pub fn check_release_invariants(
    module: &Module,
    roots: &[FuncId],
) -> Result<(), Vec<MirDiagnostic>> {
    let mut diags = Vec::new();

    for &root_id in roots {
        let Some(root) = module.functions.get(root_id.index()) else {
            continue;
        };
        let mut visited = HashSet::new();
        let mut parent: HashMap<FuncId, FuncId> = HashMap::new();
        let mut queue = VecDeque::new();
        visited.insert(root_id);
        queue.push_back(root_id);

        while let Some(fid) = queue.pop_front() {
            let Some(f) = module.functions.get(fid.index()) else {
                continue;
            };
            let shortest_chain = |target: FuncId| -> String {
                let mut chain = vec![module.functions[target.index()].name.clone()];
                let mut cur = target;
                while let Some(&p) = parent.get(&cur) {
                    chain.push(module.functions[p.index()].name.clone());
                    cur = p;
                }
                chain.reverse();
                chain.join(" -> ")
            };

            if fid != root_id && is_test_or_dev_fn(f) {
                let path = shortest_chain(fid);
                diags.push(
                    MirDiagnostic::error(
                        "E_RELEASE_DEV_CAP",
                        format!(
                            "release build root `{}` reaches dev-only test function via shortest path: {}",
                            root.name, path
                        ),
                        f.span,
                    )
                    .with_func(&root.name)
                    .with_note(format!("shortest call path: {}", path)),
                );
            }

            for (cap_method, span) in direct_replay_caps(f) {
                let path = format!("{} -> {}", shortest_chain(fid), cap_method);
                diags.push(
                    MirDiagnostic::error(
                        "E_RELEASE_DEV_CAP",
                        format!(
                            "release build root `{}` reaches dev-only capability `{}` via shortest path: {}",
                            root.name, cap_method, path
                        ),
                        span,
                    )
                    .with_func(&root.name)
                    .with_note(format!("shortest call path: {}", path))
                    .with_note("move Replay/history usage into a test block or build with BuildProfile::Dev"),
                );
            }

            for (callee, _) in callees_of(f) {
                if visited.insert(callee) {
                    parent.insert(callee, fid);
                    queue.push_back(callee);
                }
            }
        }
    }

    if diags.is_empty() {
        Ok(())
    } else {
        Err(diags)
    }
}
