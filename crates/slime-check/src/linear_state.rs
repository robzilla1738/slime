//! Linear-state lattice, control-flow frames, parameter modes and pattern-local helpers.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ValState {
    Live(Span),
    MaybeLive(Span),
    Consumed,
}

impl ValState {
    pub(crate) fn is_potentially_live(self) -> bool {
        matches!(self, Self::Live(_) | Self::MaybeLive(_))
    }

    pub(crate) fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Consumed, Self::Consumed) => Self::Consumed,
            (Self::Live(s), Self::Live(_)) => Self::Live(s),
            (Self::Live(s), Self::Consumed)
            | (Self::Consumed, Self::Live(s))
            | (Self::MaybeLive(s), _)
            | (_, Self::MaybeLive(s)) => Self::MaybeLive(s),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Flow {
    pub(crate) states: HashMap<LocalId, ValState>,
    pub(crate) reachable: bool,
}

impl Flow {
    pub(crate) fn new() -> Self {
        Self {
            states: HashMap::new(),
            reachable: true,
        }
    }

    pub(crate) fn state(&self, lid: LocalId) -> ValState {
        self.states.get(&lid).copied().unwrap_or(ValState::Consumed)
    }

    pub(crate) fn set(&mut self, lid: LocalId, st: ValState) {
        self.states.insert(lid, st);
    }

    pub(crate) fn join_from(&mut self, other: &Self) -> bool {
        if !other.reachable {
            return false;
        }
        if !self.reachable {
            *self = other.clone();
            return true;
        }
        let mut changed = false;
        let keys: Vec<LocalId> = self
            .states
            .keys()
            .chain(other.states.keys())
            .copied()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        for k in keys {
            let a = self.state(k);
            let b = other.state(k);
            let j = a.join(b);
            if j != a {
                self.states.insert(k, j);
                changed = true;
            }
        }
        changed
    }
}

pub(crate) struct LoopFrame {
    pub(crate) entry_locals: HashSet<LocalId>,
    pub(crate) continue_states: Vec<Flow>,
    pub(crate) break_states: Vec<Flow>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UseMode {
    Consume,
    Borrow,
    Discard,
}

pub(crate) enum ParamModes {
    List(Vec<ParamMode>),
    AllTake,
}

impl ParamModes {
    pub(crate) fn is_take(&self, idx: usize) -> bool {
        match self {
            Self::List(v) => v.get(idx).copied() == Some(ParamMode::Take),
            Self::AllTake => true,
        }
    }
}

pub(crate) fn collect_pat_locals(pat: &HirPattern, out: &mut Vec<LocalId>) {
    match &pat.kind {
        HirPatternKind::Binding {
            local, subpattern, ..
        } => {
            out.push(*local);
            if let Some(sub) = subpattern {
                collect_pat_locals(sub, out);
            }
        }
        HirPatternKind::Tuple(ps) | HirPatternKind::Slice(ps) | HirPatternKind::Or(ps) => {
            for p in ps {
                collect_pat_locals(p, out);
            }
        }
        HirPatternKind::TupleStruct { fields, .. } => {
            for p in fields {
                collect_pat_locals(p, out);
            }
        }
        HirPatternKind::Struct { fields, .. } => {
            for f in fields {
                if let Some(l) = f.shorthand_local {
                    out.push(l);
                }
                if let Some(ref p) = f.pattern {
                    collect_pat_locals(p, out);
                }
            }
        }
        HirPatternKind::EnumShorthand { payload, .. } => match payload {
            HirEnumPatPayload::Unit => {}
            HirEnumPatPayload::Tuple(ps) => {
                for p in ps {
                    collect_pat_locals(p, out);
                }
            }
            HirEnumPatPayload::Struct { fields, .. } => {
                for f in fields {
                    if let Some(l) = f.shorthand_local {
                        out.push(l);
                    }
                    if let Some(ref p) = f.pattern {
                        collect_pat_locals(p, out);
                    }
                }
            }
        },
        HirPatternKind::Wildcard
        | HirPatternKind::Range { .. }
        | HirPatternKind::Literal { .. }
        | HirPatternKind::Path(..)
        | HirPatternKind::Error => {}
    }
}
