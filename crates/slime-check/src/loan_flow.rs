//! Sparse branch state shared by forward invalidation and caller-loan analysis.
//! Record a binding once per arm, on its first change. An untouched binding
//! reaches the join with its entry value, even with no explicit else branch.
use slime_hir::LocalId;
use std::collections::HashMap;

pub(super) trait Join: Clone {
    fn join(&mut self, other: &Self);
}

pub(super) type Changes<T> = Vec<(LocalId, T)>;

pub(super) struct Branches<T>(Vec<Branch<T>>);

struct Branch<T> {
    undo: HashMap<LocalId, T>,
    exits: HashMap<LocalId, (T, usize)>,
    reachable: usize,
}

impl<T: Join> Branches<T> {
    pub(super) fn new() -> Self {
        Self(Vec::new())
    }

    pub(super) fn begin(&mut self) {
        self.0.push(Branch {
            undo: HashMap::new(),
            exits: HashMap::new(),
            reachable: 0,
        });
    }

    pub(super) fn changing(&mut self, id: LocalId, value: &T) {
        if let Some(branch) = self.0.last_mut() {
            branch.undo.entry(id).or_insert_with(|| value.clone());
        }
    }

    /// Restore the common entry state. The backward pass needs each arm's
    /// own outgoing loans, including arms returning before the join.
    pub(super) fn finish_arm(
        &mut self,
        values: &mut HashMap<LocalId, T>,
        reaches_join: bool,
    ) -> Changes<T> {
        let branch = self.0.last_mut().expect("branch entry");
        branch.reachable += usize::from(reaches_join);
        let mut outgoing = Vec::new();
        for (id, entry) in branch.undo.drain() {
            let exit = values.insert(id, entry).expect("changed binding");
            if reaches_join {
                branch
                    .exits
                    .entry(id)
                    .and_modify(|(joined, count)| {
                        joined.join(&exit);
                        *count += 1;
                    })
                    .or_insert_with(|| (exit.clone(), 1));
            }
            outgoing.push((id, exit));
        }
        outgoing
    }

    /// Install the joined values and return just the entries they replaced.
    pub(super) fn end(&mut self, values: &mut HashMap<LocalId, T>) -> Changes<T> {
        let branch = self.0.pop().expect("branch entry");
        debug_assert!(branch.undo.is_empty());
        let mut previous = Vec::new();
        for (id, (mut joined, changed)) in branch.exits {
            let value = values.get_mut(&id).expect("existing binding");
            if changed < branch.reachable {
                joined.join(value);
            }
            self.changing(id, value);
            previous.push((id, std::mem::replace(value, joined)));
        }
        previous
    }
}
