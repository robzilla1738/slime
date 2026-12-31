//! Simplify only newly generated replay control flow. Source locations
//! travel with their statements and terminators. The entry stays first,
//! and debug/cleanup maps and disconnected graphs are left untouched.
use crate::ir::{Function, Terminator};
use crate::types::BlockId;

fn fully_reachable(f: &Function) -> bool {
    let mut pending = vec![f.entry_block];
    let mut seen = vec![false; f.blocks.len()];
    while let Some(id) = pending.pop() {
        let Some(visited) = seen.get_mut(id.index()) else {
            return false;
        };
        if !*visited {
            *visited = true;
            pending.extend(f.blocks[id.index()].terminator.successors());
        }
    }
    seen.into_iter().all(|v| v)
}

// Replay emits separate blocks for conditional saves and temporary joins.
// Thread empty hops and concatenate exclusive fallthroughs without copying
// statements or crossing a call, a branch, or a cleanup boundary.
pub(super) fn join_blocks(f: &mut Function) {
    if f.blocks.len() < 2
        || f.entry_block != BlockId(0)
        || !f.call_cleanup.is_empty()
        || !f.trap_cleanup.is_empty()
        || !f.lexical_scopes.is_empty()
        || !fully_reachable(f)
    {
        return;
    }
    let n = f.blocks.len();
    let mut dest = vec![None; n];
    dest[f.entry_block.index()] = Some(f.entry_block);
    let mut path = Vec::new();
    for block in &f.blocks {
        let mut id = block.id;
        while dest[id.index()].is_none() {
            // A cycle of empty jumps keeps a single self-loop.
            dest[id.index()] = Some(id);
            let current = &f.blocks[id.index()];
            let Terminator::Goto(next) = current.terminator else {
                break;
            };
            if !current.stmts.is_empty() {
                break;
            }
            path.push(id);
            id = next;
        }
        for from in path.drain(..) {
            dest[from.index()] = dest[id.index()];
        }
    }
    let target = |id: BlockId| dest[id.index()].expect("assigned jump target");
    let mut incoming = vec![0usize; n];
    let entry = target(f.entry_block);
    incoming[entry.index()] += 1;
    for block in &f.blocks {
        if target(block.id) == block.id {
            for succ in block.terminator.successors() {
                incoming[target(succ).index()] += 1;
            }
        }
    }

    let mut old: Vec<_> = std::mem::take(&mut f.blocks)
        .into_iter()
        .map(Some)
        .collect();
    let mut pending = vec![entry];
    let mut ids = vec![None; n];
    ids[entry.index()] = Some(f.entry_block);
    while f.blocks.len() < pending.len() {
        let src = pending[f.blocks.len()];
        let mut block = old[src.index()].take().expect("unique block");
        block.id = BlockId(f.blocks.len() as u32);
        while let Terminator::Goto(next) = block.terminator {
            let next = target(next);
            if src == entry || incoming[next.index()] != 1 {
                break;
            }
            let tail = old[next.index()].take().expect("exclusive successor");
            block.stmts.extend(tail.stmts);
            block.terminator = tail.terminator;
        }
        let mut remap = |edge: &mut BlockId| {
            let dst = target(*edge);
            *edge = *ids[dst.index()].get_or_insert_with(|| {
                let id = BlockId(pending.len() as u32);
                pending.push(dst);
                id
            });
        };
        match &mut block.terminator {
            Terminator::Goto(next) | Terminator::Call { next, .. } => remap(next),
            Terminator::Branch {
                then_block,
                else_block,
                ..
            } => {
                remap(then_block);
                remap(else_block);
            }
            Terminator::SwitchInt {
                targets, otherwise, ..
            } => {
                for (_, edge) in targets {
                    remap(edge);
                }
                remap(otherwise);
            }
            Terminator::Return { .. }
            | Terminator::Trap { .. }
            | Terminator::Unreachable { .. } => {}
        }
        f.blocks.push(block);
    }
}

#[cfg(test)]
#[path = "tests/join.rs"]
mod tests;
