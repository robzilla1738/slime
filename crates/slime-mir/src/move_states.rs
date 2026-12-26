//! Per-block snapshots share unchanged groups of locals. A transfer
//! modifying one local copies at most one group, including partial moves.
use super::MoveState;
use std::ops::{Index, IndexMut};
use std::rc::Rc;

const WIDTH: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MoveStates(Vec<Rc<[MoveState]>>);

impl MoveStates {
    pub(super) fn entry(locals: usize, parameters: usize) -> Self {
        let pages = (0..locals)
            .step_by(WIDTH)
            .map(|start| {
                let mut page = vec![MoveState::Uninit; WIDTH.min(locals - start)];
                for value in page.iter_mut().take(parameters.saturating_sub(start)) {
                    *value = MoveState::Init;
                }
                Rc::from(page)
            })
            .collect();
        Self(pages)
    }

    pub(super) fn join_from(&mut self, other: &Self) -> bool {
        debug_assert_eq!(self.0.len(), other.0.len());
        let mut changed = false;
        for (page, right) in self.0.iter_mut().zip(&other.0) {
            if Rc::ptr_eq(page, right) {
                continue;
            }
            for (i, value) in right.iter().enumerate() {
                if page[i] != *value {
                    let joined = page[i].join(value);
                    if joined != page[i] {
                        Rc::make_mut(page)[i] = joined;
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &MoveState> {
        self.0.iter().flat_map(|page| page.iter())
    }

    /// An edge drop requires a state transition. Visit only distinct
    /// pages, retaining reverse declaration order across page boundaries.
    pub(super) fn edge_candidates<'a>(
        &'a self,
        other: &'a Self,
    ) -> impl Iterator<Item = usize> + 'a {
        self.0
            .iter()
            .zip(&other.0)
            .enumerate()
            .rev()
            .filter(|(_, (a, b))| !Rc::ptr_eq(a, b))
            .flat_map(|(index, (a, _))| (index * WIDTH..index * WIDTH + a.len()).rev())
    }
}

impl Index<usize> for MoveStates {
    type Output = MoveState;
    fn index(&self, index: usize) -> &MoveState {
        &self.0[index / WIDTH][index % WIDTH]
    }
}

impl IndexMut<usize> for MoveStates {
    fn index_mut(&mut self, index: usize) -> &mut MoveState {
        &mut Rc::make_mut(&mut self.0[index / WIDTH])[index % WIDTH]
    }
}

#[cfg(test)]
mod tests {
    use super::super::StaticProj;
    use super::{MoveState, MoveStates, WIDTH};
    use std::collections::BTreeSet;

    fn states() -> [MoveState; 7] {
        let moved = |n| MoveState::PartialMoved(BTreeSet::from([vec![StaticProj::Field(n)]]));
        [
            MoveState::Uninit,
            MoveState::Init,
            MoveState::Moved,
            MoveState::MaybeMoved,
            MoveState::PartialUnknown,
            moved(0),
            moved(1),
        ]
    }

    #[test]
    fn snapshot_joins_and_edge_order_match_flat_storage() {
        let variants = states();
        for len in [0, 1, WIDTH - 1, WIDTH, WIDTH + 1, WIDTH * 4 + 3] {
            for params in [0, len / 2, len] {
                let entry = MoveStates::entry(len, params);
                let flat: Vec<_> = (0..len)
                    .map(|i| {
                        if i < params {
                            MoveState::Init
                        } else {
                            MoveState::Uninit
                        }
                    })
                    .collect();
                assert_eq!(entry.iter().count(), len);
                assert_eq!(entry.edge_candidates(&entry.clone()).count(), 0);
                for x in &variants {
                    for y in &variants {
                        let mut a = entry.clone();
                        let mut b = entry.clone();
                        let mut expected = flat.clone();
                        for i in [0, WIDTH - 1, WIDTH, WIDTH * 3, WIDTH * 4 + 2] {
                            if i < len {
                                a[i] = x.clone();
                                b[i] = y.clone();
                                expected[i] = x.join(y);
                            }
                        }
                        assert!(entry.iter().eq(&flat));
                        let mut joined = a.clone();
                        assert_eq!(joined.join_from(&b), a.iter().ne(&expected));
                        assert!(!joined.join_from(&b));
                        assert!(joined.iter().eq(&expected));
                        let different = a.edge_candidates(&joined).filter(|&i| a[i] != joined[i]);
                        assert!(different.eq((0..len).rev().filter(|&i| a[i] != expected[i])));
                    }
                }
            }
        }
    }

    #[test]
    fn partial_move_paths_are_private_to_each_successor() {
        let mut left = MoveStates::entry(WIDTH + 1, 0);
        left[WIDTH] = states()[5].clone();
        let mut right = left.clone();
        let MoveState::PartialMoved(paths) = &mut right[WIDTH] else {
            unreachable!()
        };
        paths.insert(vec![StaticProj::Field(1)]);
        assert_eq!(left[WIDTH], states()[5]);
        assert_ne!(left, right);
        assert!(left.join_from(&right));
        assert_eq!(left, right);
    }
}
