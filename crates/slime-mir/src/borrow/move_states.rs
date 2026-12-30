//! Compact bitplane snapshots grouped into shared chunks of 512 locals.
//! Simple states (`Uninit`, `Init`, `Moved`, `MaybeMoved`) join 64 at a time
//! in four bitwise operations; `PartialMoved` path sets allocate only when used.
use super::{MoveState, StaticProj};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

const WORD_BITS: usize = 64;
// Each write to a shared snapshot detaches one group. Keep that copy at
// four 64-byte cache lines on 64-bit hosts even when there are many locals.
const GROUP_WORDS: usize = 8;
const GROUP_LOCALS: usize = WORD_BITS * GROUP_WORDS;

type Group = Rc<[MoveWord]>;

/// Read-only view of one local's move state without cloning path sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MoveStateView<'a> {
    Uninit,
    Init,
    Moved,
    MaybeMoved,
    PartialMoved(&'a BTreeSet<Vec<StaticProj>>),
    PartialUnknown,
}

impl MoveStateView<'_> {
    #[cfg(test)]
    pub(crate) fn owns_storage(self) -> bool {
        matches!(self, Self::Init | Self::PartialMoved(_) | Self::PartialUnknown)
    }

    pub(crate) fn to_owned(self) -> MoveState {
        match self {
            Self::Uninit => MoveState::Uninit,
            Self::Init => MoveState::Init,
            Self::Moved => MoveState::Moved,
            Self::MaybeMoved => MoveState::MaybeMoved,
            Self::PartialMoved(paths) => MoveState::PartialMoved(paths.clone()),
            Self::PartialUnknown => MoveState::PartialUnknown,
        }
    }
}

/// Bitplane encoding for up to 64 locals:
/// - `partial = 0`: `Uninit=(0,0)`, `Init=(1,0)`, `Moved=(0,1)`, `MaybeMoved=(1,1)`
/// - `partial = 1`: `PartialUnknown=(0,0)`, `PartialMoved=(0,1)` (set stored in `extra`)
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct MoveWord {
    p0: u64,
    p1: u64,
    partial: u64,
    // Mutating a different local detaches the group, but not its partial paths.
    extra: Option<Rc<BTreeMap<u8, BTreeSet<Vec<StaticProj>>>>>,
}

impl MoveWord {
    fn get(&self, bit: u8) -> MoveStateView<'_> {
        let mask = 1u64 << bit;
        if (self.partial & mask) != 0 {
            if (self.p1 & mask) != 0 {
                let paths = self
                    .extra
                    .as_ref()
                    .and_then(|map| map.get(&bit))
                    .expect("PartialMoved bit must have an entry in extra");
                MoveStateView::PartialMoved(paths)
            } else {
                MoveStateView::PartialUnknown
            }
        } else {
            match ((self.p0 & mask) != 0, (self.p1 & mask) != 0) {
                (false, false) => MoveStateView::Uninit,
                (true, false) => MoveStateView::Init,
                (false, true) => MoveStateView::Moved,
                (true, true) => MoveStateView::MaybeMoved,
            }
        }
    }

    fn owns_mask(&self) -> u64 {
        (self.p0 & !self.p1 & !self.partial) | self.partial
    }

    #[cfg(test)]
    fn moved_or_maybe_mask(&self) -> u64 {
        self.p1 & !self.partial
    }

    fn moved_or_partial_mask(&self) -> u64 {
        self.p1
    }

    fn set(&mut self, bit: u8, state: MoveState) -> bool {
        let mask = 1u64 << bit;
        let (b0, b1, bp, paths) = match state {
            MoveState::Uninit => (false, false, false, None),
            MoveState::Init => (true, false, false, None),
            MoveState::Moved => (false, true, false, None),
            MoveState::MaybeMoved => (true, true, false, None),
            MoveState::PartialUnknown => (false, false, true, None),
            MoveState::PartialMoved(set) => (false, true, true, Some(set)),
        };
        let was_partial_moved = (self.partial & mask) != 0 && (self.p1 & mask) != 0;
        let same_bits = ((self.p0 & mask) != 0) == b0
            && ((self.p1 & mask) != 0) == b1
            && ((self.partial & mask) != 0) == bp;
        if same_bits {
            if let Some(new_paths) = &paths {
                if self.extra.as_ref().and_then(|m| m.get(&bit)) == Some(new_paths) {
                    return false;
                }
            } else {
                return false;
            }
        }
        if b0 { self.p0 |= mask; } else { self.p0 &= !mask; }
        if b1 { self.p1 |= mask; } else { self.p1 &= !mask; }
        if bp { self.partial |= mask; } else { self.partial &= !mask; }
        if let Some(new_paths) = paths {
            Rc::make_mut(self.extra.get_or_insert_with(Rc::default)).insert(bit, new_paths);
        } else if was_partial_moved {
            self.remove_extra(bit);
        }
        true
    }

    fn remove_extra(&mut self, bit: u8) {
        if let Some(map) = self.extra.as_mut() {
            if map.len() == 1 {
                self.extra = None;
            } else {
                Rc::make_mut(map).remove(&bit);
            }
        }
    }

    fn partial_paths_mut(&mut self, bit: u8) -> &mut BTreeSet<Vec<StaticProj>> {
        self.extra.as_mut()
            .and_then(|map| Rc::make_mut(map).get_mut(&bit))
            .expect("PartialMoved bit must have an entry in extra")
    }

    fn matches_simple(&self, bit: u8, b0: bool, b1: bool) -> bool {
        let mask = 1u64 << bit;
        (self.partial & mask) == 0
            && ((self.p0 & mask) != 0) == b0
            && ((self.p1 & mask) != 0) == b1
    }
}

fn compare_word(left: &MoveWord, right: &MoveWord) -> (bool, bool) {
    let any_partial = left.partial | right.partial;
    if any_partial == 0 {
        let out0 = left.p0 | right.p0;
        let out1 = left.p1 | right.p1 | (left.p0 ^ right.p0);
        return (
            out0 != left.p0 || out1 != left.p1,
            out0 != right.p0 || out1 != right.p1,
        );
    }
    let simple = !any_partial;
    let out0 = (left.p0 | right.p0) & simple;
    let out1 = (left.p1 | right.p1 | (left.p0 ^ right.p0)) & simple;
    let mut lc = out0 != (left.p0 & simple) || out1 != (left.p1 & simple);
    let mut rc = out0 != (right.p0 & simple) || out1 != (right.p1 & simple);
    let mut bits = any_partial;
    while bits != 0 && !(lc && rc) {
        let bit = bits.trailing_zeros() as u8;
        bits &= bits - 1;
        let a = left.get(bit).to_owned();
        let b = right.get(bit).to_owned();
        if a != b {
            let joined = a.join(&b);
            lc |= joined != a;
            rc |= joined != b;
        }
    }
    (lc, rc)
}

fn join_word(left: &mut MoveWord, right: &MoveWord) -> bool {
    let any_partial = left.partial | right.partial;
    if any_partial == 0 {
        let out0 = left.p0 | right.p0;
        let out1 = left.p1 | right.p1 | (left.p0 ^ right.p0);
        let changed = out0 != left.p0 || out1 != left.p1;
        left.p0 = out0;
        left.p1 = out1;
        return changed;
    }
    let simple = !any_partial;
    let out0 = (left.p0 | right.p0) & simple;
    let out1 = (left.p1 | right.p1 | (left.p0 ^ right.p0)) & simple;
    let mut changed = out0 != (left.p0 & simple) || out1 != (left.p1 & simple);
    left.p0 = (left.p0 & any_partial) | out0;
    left.p1 = (left.p1 & any_partial) | out1;
    let mut bits = any_partial;
    while bits != 0 {
        let bit = bits.trailing_zeros() as u8;
        bits &= bits - 1;
        let a = left.get(bit).to_owned();
        let b = right.get(bit).to_owned();
        if a != b {
            let joined = a.join(&b);
            if joined != a {
                left.set(bit, joined);
                changed = true;
            }
        }
    }
    changed
}

fn join_group(left: &mut Group, right: &Group) -> bool {
    if Rc::ptr_eq(left, right) {
        return false;
    }
    let mut any_diff = false;
    let mut all_replace = true;
    for (lw, rw) in left.iter().zip(right.iter()) {
        if lw == rw {
            continue;
        }
        let (lc, rc) = compare_word(lw, rw);
        any_diff |= lc;
        all_replace &= !rc;
        if any_diff && !all_replace {
            break;
        }
    }
    if !any_diff {
        return false;
    }
    if all_replace {
        *left = Rc::clone(right);
        return true;
    }
    let mut changed = false;
    let dst = Rc::make_mut(left);
    for (lw, rw) in dst.iter_mut().zip(right.iter()) {
        if lw != rw {
            changed |= join_word(lw, rw);
        }
    }
    changed
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MoveStates(Vec<Group>);

impl MoveStates {
    pub(crate) fn entry(locals: usize, parameters: usize) -> Self {
        let uninit_group: Group = Rc::from(vec![MoveWord::default(); GROUP_WORDS]);
        let groups = (0..locals)
            .step_by(GROUP_LOCALS)
            .map(|group_start| {
                let group_end = (group_start + GROUP_LOCALS).min(locals);
                if group_start >= parameters && group_end - group_start == GROUP_LOCALS {
                    return Rc::clone(&uninit_group);
                }
                let words: Vec<MoveWord> = (group_start..group_end)
                    .step_by(WORD_BITS)
                    .map(|word_start| {
                        let count = parameters.saturating_sub(word_start).min(WORD_BITS);
                        let p0 = if count == WORD_BITS {
                            u64::MAX
                        } else {
                            (1u64 << count) - 1
                        };
                        MoveWord { p0, ..MoveWord::default() }
                    })
                    .collect();
                Rc::from(words)
            })
            .collect();
        Self(groups)
    }

    pub(crate) fn get(&self, index: usize) -> MoveStateView<'_> {
        let rem = index % GROUP_LOCALS;
        self.0[index / GROUP_LOCALS][rem / WORD_BITS].get((rem % WORD_BITS) as u8)
    }

    pub(crate) fn owns_storage(&self, index: usize) -> bool {
        let rem = index % GROUP_LOCALS;
        let word = &self.0[index / GROUP_LOCALS][rem / WORD_BITS];
        (word.owns_mask() & (1u64 << (rem % WORD_BITS))) != 0
    }

    fn set_simple(&mut self, index: usize, b0: bool, b1: bool) {
        let gi = index / GROUP_LOCALS;
        let rem = index % GROUP_LOCALS;
        let wi = rem / WORD_BITS;
        let bit = (rem % WORD_BITS) as u8;
        if self.0[gi][wi].matches_simple(bit, b0, b1) {
            return;
        }
        let state = match (b0, b1) {
            (false, false) => MoveState::Uninit,
            (true, false) => MoveState::Init,
            (false, true) => MoveState::Moved,
            (true, true) => MoveState::MaybeMoved,
        };
        Rc::make_mut(&mut self.0[gi])[wi].set(bit, state);
    }

    pub(crate) fn set_uninit(&mut self, index: usize) {
        self.set_simple(index, false, false);
    }

    pub(crate) fn set_init(&mut self, index: usize) {
        self.set_simple(index, true, false);
    }

    pub(crate) fn set_moved(&mut self, index: usize) {
        self.set_simple(index, false, true);
    }

    pub(crate) fn set_partial_unknown(&mut self, index: usize) {
        let gi = index / GROUP_LOCALS;
        let rem = index % GROUP_LOCALS;
        let wi = rem / WORD_BITS;
        let bit = (rem % WORD_BITS) as u8;
        let mask = 1u64 << bit;
        let word = &self.0[gi][wi];
        if (word.partial & mask) != 0 && (word.p1 & mask) == 0 {
            return;
        }
        Rc::make_mut(&mut self.0[gi])[wi].set(bit, MoveState::PartialUnknown);
    }

    pub(crate) fn add_partial_move(&mut self, index: usize, path: Vec<StaticProj>) {
        let gi = index / GROUP_LOCALS;
        let rem = index % GROUP_LOCALS;
        let wi = rem / WORD_BITS;
        let bit = (rem % WORD_BITS) as u8;
        match self.0[gi][wi].get(bit) {
            MoveStateView::Init => {
                let mut set = BTreeSet::new();
                set.insert(path);
                Rc::make_mut(&mut self.0[gi])[wi].set(bit, MoveState::PartialMoved(set));
            }
            MoveStateView::PartialMoved(paths) => {
                if paths.contains(&path) {
                    return;
                }
                let word = &mut Rc::make_mut(&mut self.0[gi])[wi];
                word.partial_paths_mut(bit).insert(path);
            }
            _ => {}
        }
    }

    pub(crate) fn restore_partial_move(&mut self, index: usize, written: &[StaticProj]) {
        let gi = index / GROUP_LOCALS;
        let rem = index % GROUP_LOCALS;
        let wi = rem / WORD_BITS;
        let bit = (rem % WORD_BITS) as u8;
        let MoveStateView::PartialMoved(paths) = self.0[gi][wi].get(bit) else {
            return;
        };
        if !paths.iter().any(|moved| moved.starts_with(written)) {
            return;
        }
        let word = &mut Rc::make_mut(&mut self.0[gi])[wi];
        let paths = word.partial_paths_mut(bit);
        paths.retain(|moved| !moved.starts_with(written));
        if paths.is_empty() {
            word.set(bit, MoveState::Init);
        }
    }

    pub(crate) fn join_from(&mut self, other: &Self) -> bool {
        debug_assert_eq!(self.0.len(), other.0.len());
        let mut changed = false;
        for (group, right) in self.0.iter_mut().zip(&other.0) {
            changed |= join_group(group, right);
        }
        changed
    }

    pub(crate) fn for_each_owning(&self, limit: usize, mut f: impl FnMut(usize, MoveStateView<'_>)) {
        for (gi, group) in self.0.iter().enumerate() {
            for (wi, word) in group.iter().enumerate() {
                let mut mask = word.owns_mask();
                let base = gi * GROUP_LOCALS + wi * WORD_BITS;
                while mask != 0 {
                    let bit = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    let idx = base + bit;
                    if idx >= limit {
                        return;
                    }
                    f(idx, word.get(bit as u8));
                }
            }
        }
    }

    /// Visit locals that own storage in `self` and are `Moved`/`MaybeMoved`/`PartialMoved`
    /// in `other`, in strict reverse declaration order.
    pub(crate) fn edge_drop_candidates_with_partial<'a>(
        &'a self,
        other: &'a Self,
        mut f: impl FnMut(usize),
    ) {
        for (gi, (ga, gb)) in self.0.iter().zip(&other.0).enumerate().rev() {
            if Rc::ptr_eq(ga, gb) {
                continue;
            }
            for (wi, (wa, wb)) in ga.iter().zip(gb.iter()).enumerate().rev() {
                let mut mask = wa.owns_mask() & wb.moved_or_partial_mask();
                let base = gi * GROUP_LOCALS + wi * WORD_BITS;
                while mask != 0 {
                    let bit = (WORD_BITS - 1) - mask.leading_zeros() as usize;
                    mask &= !(1u64 << bit);
                    f(base + bit);
                }
            }
        }
    }

    /// Visit locals that own storage in `self` and are `Moved`/`MaybeMoved` in `other`,
    /// in strict reverse declaration order.
    #[cfg(test)]
    pub(crate) fn edge_drop_candidates<'a>(
        &'a self,
        other: &'a Self,
        mut f: impl FnMut(usize),
    ) {
        for (gi, (ga, gb)) in self.0.iter().zip(&other.0).enumerate().rev() {
            if Rc::ptr_eq(ga, gb) {
                continue;
            }
            for (wi, (wa, wb)) in ga.iter().zip(gb.iter()).enumerate().rev() {
                let mut mask = wa.owns_mask() & wb.moved_or_maybe_mask();
                let base = gi * GROUP_LOCALS + wi * WORD_BITS;
                while mask != 0 {
                    let bit = (WORD_BITS - 1) - mask.leading_zeros() as usize;
                    mask &= !(1u64 << bit);
                    f(base + bit);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::StaticProj;
    use super::{MoveState, MoveStates, GROUP_LOCALS, WORD_BITS};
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

    fn set_state(moves: &mut MoveStates, idx: usize, state: &MoveState) {
        match state {
            MoveState::Uninit => moves.set_uninit(idx),
            MoveState::Init => moves.set_init(idx),
            MoveState::Moved => moves.set_moved(idx),
            MoveState::PartialUnknown => moves.set_partial_unknown(idx),
            MoveState::PartialMoved(paths) => {
                moves.set_init(idx);
                for p in paths {
                    moves.add_partial_move(idx, p.clone());
                }
            }
            MoveState::MaybeMoved => {
                let gi = idx / GROUP_LOCALS;
                let rem = idx % GROUP_LOCALS;
                std::rc::Rc::make_mut(&mut moves.0[gi])[rem / WORD_BITS]
                    .set((rem % WORD_BITS) as u8, MoveState::MaybeMoved);
            }
        }
    }

    #[test]
    fn snapshot_joins_and_edge_order_match_flat_storage() {
        let variants = states();
        let probes = [
            0,
            WORD_BITS - 1,
            WORD_BITS,
            GROUP_LOCALS - 1,
            GROUP_LOCALS,
            GROUP_LOCALS + WORD_BITS + 2,
        ];
        for len in [
            0,
            1,
            WORD_BITS - 1,
            WORD_BITS,
            WORD_BITS + 1,
            GROUP_LOCALS - 1,
            GROUP_LOCALS,
            GROUP_LOCALS + 1,
            GROUP_LOCALS * 2 + 3,
        ] {
            for params in [0, len / 2, len] {
                let entry = MoveStates::entry(len, params);
                let flat: Vec<_> = (0..len)
                    .map(|i| if i < params { MoveState::Init } else { MoveState::Uninit })
                    .collect();
                for (i, exp) in flat.iter().enumerate() {
                    assert_eq!(entry.get(i).to_owned(), *exp);
                }
                let mut edge_empty = Vec::new();
                entry.edge_drop_candidates(&entry.clone(), |i| edge_empty.push(i));
                assert!(edge_empty.is_empty());
                for x in &variants {
                    for y in &variants {
                        let mut a = entry.clone();
                        let mut b = entry.clone();
                        let mut expected = flat.clone();
                        for i in probes {
                            if i < len {
                                set_state(&mut a, i, x);
                                set_state(&mut b, i, y);
                                expected[i] = x.join(y);
                            }
                        }
                        let mut joined = a.clone();
                        assert_eq!(
                            joined.join_from(&b),
                            (0..len).any(|i| a.get(i).to_owned() != expected[i])
                        );
                        assert!(!joined.join_from(&b));
                        for (i, exp) in expected.iter().enumerate() {
                            assert_eq!(joined.get(i).to_owned(), *exp);
                        }
                        let mut edge = Vec::new();
                        a.edge_drop_candidates(&joined, |i| edge.push(i));
                        let expected_edge: Vec<usize> = (0..len)
                            .rev()
                            .filter(|&i| {
                                a.get(i).owns_storage()
                                    && matches!(joined.get(i).to_owned(), MoveState::Moved | MoveState::MaybeMoved)
                            })
                            .collect();
                        assert_eq!(edge, expected_edge);
                    }
                }
            }
        }
    }

    #[test]
    fn unrelated_moves_share_partial_paths_until_a_write() {
        let mut original = MoveStates::entry(2, 2);
        original.add_partial_move(0, vec![StaticProj::Field(0)]);
        let mut branch = original.clone();
        branch.set_moved(1);
        assert!(std::ptr::eq(
            original.0[0][0].extra.as_deref().expect("partial move"),
            branch.0[0][0].extra.as_deref().expect("partial move"),
        ));
        branch.restore_partial_move(0, &[StaticProj::Field(0)]);
        assert_eq!(branch.get(0).to_owned(), MoveState::Init);
        assert_eq!(original.get(0).to_owned(), states()[5]);
    }

    #[test]
    fn partial_move_paths_are_private_to_each_successor() {
        let mut left = MoveStates::entry(GROUP_LOCALS + 1, 0);
        set_state(&mut left, GROUP_LOCALS, &states()[5]);
        let mut right = left.clone();
        right.add_partial_move(GROUP_LOCALS, vec![StaticProj::Field(1)]);
        assert_eq!(left.get(GROUP_LOCALS).to_owned(), states()[5]);
        assert_ne!(left, right);
        assert!(left.join_from(&right));
        assert_eq!(left, right);
        left.restore_partial_move(GROUP_LOCALS, &[StaticProj::Field(0)]);
        left.restore_partial_move(GROUP_LOCALS, &[StaticProj::Field(1)]);
        assert_eq!(left.get(GROUP_LOCALS).to_owned(), MoveState::Init);
    }
}
