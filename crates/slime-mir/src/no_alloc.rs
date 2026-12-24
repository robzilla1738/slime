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
                _ => {}
            }
        }
    }
    sites
}

fn callees_of(func: &Function) -> (Vec<(FuncId, Span)>, Vec<Span>) {
    let mut direct = Vec::new();
    let mut indirect = Vec::new();
    for block in &func.blocks {
        for stmt in &block.stmts {
            match stmt {
                Statement::TableRetainMut { callback, span, .. }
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
    (direct, indirect)
}

/// Computes the transitive call-graph closure from every `@no_alloc` (and `@gpu`)
/// function and rejects any reachable allocation site, allocating table operation,
/// or unprovable indirect call.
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

        let mut visited = HashSet::new();
        let mut parent: HashMap<FuncId, (FuncId, Span)> = HashMap::new();
        let mut queue = VecDeque::new();
        visited.insert(root.id);
        queue.push_back(root.id);

        while let Some(fid) = queue.pop_front() {
            let Some(f) = module.functions.get(fid.index()) else {
                continue;
            };
            let chain_note = |target: FuncId| -> String {
                let mut chain = vec![module.functions[target.index()].name.clone()];
                let mut cur = target;
                while let Some(&(p, _)) = parent.get(&cur) {
                    chain.push(module.functions[p.index()].name.clone());
                    cur = p;
                }
                chain.reverse();
                format!("call chain: {}", chain.join(" -> "))
            };

            for site in direct_alloc_sites(f) {
                let mut d = MirDiagnostic::error(
                    "E_ALLOC_IN_NO_ALLOC",
                    format!(
                        "{} function `{}` transitively reaches allocation `{}` in `{}`",
                        attr, root.name, site.kind, f.name
                    ),
                    site.span,
                )
                .with_func(&root.name);
                if fid != root.id {
                    d = d.with_note(chain_note(fid));
                }
                diags.push(d);
            }

            let (direct, indirect) = callees_of(f);
            for span in indirect {
                let mut d = MirDiagnostic::error(
                    "E_INDIRECT_IN_NO_ALLOC",
                    format!(
                        "{} function `{}` reaches indirect function call in `{}` which cannot be statically proven allocation-free",
                        attr, root.name, f.name
                    ),
                    span,
                )
                .with_func(&root.name);
                if fid != root.id {
                    d = d.with_note(chain_note(fid));
                }
                diags.push(d);
            }

            for (callee, span) in direct {
                if visited.insert(callee) {
                    parent.insert(callee, (fid, span));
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
