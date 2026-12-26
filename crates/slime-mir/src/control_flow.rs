//! One iterative Tarjan traversal computes cycle membership for constant
//! propagation and the reachable reverse postorder used by ownership analysis.
use crate::{BlockId, Function};

pub(super) fn order_and_cycles(func: &Function) -> (Vec<usize>, Vec<bool>) {
    traverse(func.blocks.len(), func.entry_block.index(), |b| {
        func.blocks[b].terminator.successors()
    })
}

#[derive(Default, Clone, Copy)]
struct Visit {
    number: usize,
    low: usize,
    active: bool,
}

fn traverse(
    n: usize,
    entry: usize,
    mut successors: impl FnMut(usize) -> Vec<BlockId>,
) -> (Vec<usize>, Vec<bool>) {
    let mut visits = vec![Visit::default(); n];
    let mut cyclic = vec![false; n];
    let mut order = Vec::with_capacity(n);
    let mut component = Vec::new();
    let mut stack = Vec::new();
    let mut discover = |b, visits: &mut [Visit], component: &mut Vec<usize>| {
        let number = component.len() + 1;
        visits[b] = Visit {
            number,
            low: number,
            active: true,
        };
        component.push(b);
        (b, successors(b).into_iter())
    };

    // Unreachable blocks still need correct cycle facts. They must never
    // enter the ownership pass, which starts with the function's arguments.
    for start in std::iter::once(entry).chain(0..n) {
        if visits[start].number != 0 {
            continue;
        }
        stack.push(discover(start, &mut visits, &mut component));
        while let Some((block, edges)) = stack.last_mut() {
            let b = *block;
            if let Some(target) = edges.next() {
                let s = target.index();
                if s >= n {
                    continue;
                }
                if visits[s].number == 0 {
                    stack.push(discover(s, &mut visits, &mut component));
                } else if visits[s].active {
                    visits[b].low = visits[b].low.min(visits[s].number);
                    cyclic[b] |= s == b;
                }
                continue;
            }

            stack.pop();
            if start == entry {
                order.push(b);
            }
            if visits[b].low == visits[b].number {
                let first = visits[b].number - 1;
                let multiple = component.len() > first + 1;
                for member in component.drain(first..) {
                    cyclic[member] |= multiple;
                    visits[member].active = false;
                }
            }
            if let Some((parent, _)) = stack.last() {
                visits[*parent].low = visits[*parent].low.min(visits[b].low);
            }
        }
    }
    order.reverse();
    (order, cyclic)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn postorder(graph: &[u16; 4], b: usize, seen: &mut [bool; 4], order: &mut Vec<usize>) {
        if seen[b] {
            return;
        }
        seen[b] = true;
        for i in 0..4 {
            if graph[b] & (1 << i) != 0 {
                postorder(graph, i, seen, order);
            }
        }
        order.push(b);
    }

    #[test]
    fn all_four_block_graphs_match_transitive_closure() {
        // Includes self loops, unreachable cycles, diamonds and cycles
        // with more than one entry. Each block's edges are read only once.
        for mask in 0..=u16::MAX {
            let mut reach = [0u16; 4];
            for (i, edges) in reach.iter_mut().enumerate() {
                *edges = (mask >> (4 * i)) & 15;
            }
            let entry = usize::from(mask % 4);
            let mut calls = [0; 4];
            let (order, cycles) = traverse(4, entry, |i| {
                calls[i] += 1;
                (0..4)
                    .filter(|j| reach[i] & (1 << j) != 0)
                    .map(BlockId)
                    .collect()
            });
            assert_eq!(calls, [1; 4]);
            let mut expected = Vec::new();
            postorder(&reach, entry, &mut [false; 4], &mut expected);
            expected.reverse();
            assert_eq!(order, expected, "{mask:#x}");
            for k in 0..4 {
                for i in 0..4 {
                    if reach[i] & (1 << k) != 0 {
                        reach[i] |= reach[k];
                    }
                }
            }
            for i in 0..4 {
                assert_eq!(cycles[i], reach[i] & (1 << i) != 0, "{mask:#x}");
            }
        }
    }

    #[test]
    fn deep_chain_with_a_back_edge_keeps_the_prefix_acyclic() {
        let n = 100_000;
        let (order, cycles) = traverse(n, 0, |i| {
            vec![BlockId(if i + 1 == n { 50_000 } else { (i + 1) as u32 })]
        });
        assert!(order.iter().copied().eq(0..n));
        assert!(cycles[..50_000].iter().all(|&x| !x));
        assert!(cycles[50_000..].iter().all(|&x| x));
    }
}
