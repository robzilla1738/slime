//! Exact finite decision procedure over P08's 29 target profiles and feature sets.

use std::collections::BTreeSet;

use crate::forms::targets::{TargetCond, TargetProfile, ALL_TARGETS};

/// Maximum distinct feature predicates exhaustively enumerated per query.
pub const MAX_SOLVER_FEATURES: usize = 12;

fn conflicts_hold(features: &BTreeSet<String>, conflicts: &[(String, String)]) -> bool {
    conflicts
        .iter()
        .any(|(a, b)| features.contains(a) && features.contains(b))
}

fn format_model(profile: &TargetProfile, features: &BTreeSet<String>) -> String {
    if features.is_empty() {
        profile.id.to_owned()
    } else {
        let list = features.iter().cloned().collect::<Vec<_>>().join(", ");
        format!("{} (features: {list})", profile.id)
    }
}

fn find_model(
    cond: &TargetCond,
    conflicts: &[(String, String)],
) -> Result<Option<String>, ()> {
    let mut feat_set = BTreeSet::new();
    cond.collect_features(&mut feat_set);
    let feats: Vec<String> = feat_set.into_iter().collect();
    if feats.len() > MAX_SOLVER_FEATURES {
        return Err(());
    }
    let combos = 1usize << feats.len();
    let mut active = BTreeSet::new();
    for profile in ALL_TARGETS {
        for mask in 0..combos {
            active.clear();
            for (bit, name) in feats.iter().enumerate() {
                if (mask & (1usize << bit)) != 0 {
                    active.insert(name.clone());
                }
            }
            if conflicts_hold(&active, conflicts) {
                continue;
            }
            if cond.eval_with_features(profile, &active) {
                return Ok(Some(format_model(profile, &active)));
            }
        }
    }
    Ok(None)
}

/// Returns `true` if some valid `(target, features)` assignment satisfies `cond`.
pub fn is_satisfiable(cond: &TargetCond, conflicts: &[(String, String)]) -> bool {
    match find_model(cond, conflicts) {
        Ok(model) => model.is_some(),
        Err(()) => true,
    }
}

/// Returns `true` if `a` and `b` can never both hold simultaneously.
pub fn disjoint(a: &TargetCond, b: &TargetCond, conflicts: &[(String, String)]) -> bool {
    let both = TargetCond::conjoin(a.clone(), b.clone());
    match find_model(&both, conflicts) {
        Ok(model) => model.is_none(),
        Err(()) => false,
    }
}

/// Returns a concrete target/feature witness where `a` and `b` both hold, if any.
pub fn first_overlap(
    a: &TargetCond,
    b: &TargetCond,
    conflicts: &[(String, String)],
) -> Option<String> {
    let both = TargetCond::conjoin(a.clone(), b.clone());
    match find_model(&both, conflicts) {
        Ok(model) => model,
        Err(()) => Some("too many distinct features to prove disjointness".to_owned()),
    }
}

/// Returns `true` if every valid `(target, features)` satisfying `premise` also satisfies `conclusion`.
pub fn implies(
    premise: &TargetCond,
    conclusion: &TargetCond,
    conflicts: &[(String, String)],
) -> bool {
    first_counterexample(premise, conclusion, conflicts).is_none()
}

/// Returns a concrete target/feature witness where `premise` holds and `conclusion` fails, if any.
pub fn first_counterexample(
    premise: &TargetCond,
    conclusion: &TargetCond,
    conflicts: &[(String, String)],
) -> Option<String> {
    if premise == conclusion {
        return None;
    }
    let violation = TargetCond::conjoin(premise.clone(), conclusion.clone().negate());
    match find_model(&violation, conflicts) {
        Ok(model) => model,
        Err(()) => Some("too many distinct features to prove guard implication".to_owned()),
    }
}

/// Checks whether the disjunction of `conds` covers every valid `(target, features)`.
pub fn covers_all(conds: &[TargetCond], conflicts: &[(String, String)]) -> Result<(), String> {
    let union = conds
        .iter()
        .cloned()
        .fold(TargetCond::Bool(false), TargetCond::disjoin);
    match first_counterexample(&TargetCond::Bool(true), &union, conflicts) {
        None => Ok(()),
        Some(missing) => Err(missing),
    }
}

/// Returns `true` if enabling any additional non-conflicting feature can never
/// flip `cond` from `true` to `false` on any P08 target profile.
///
/// Falls back to the syntactic polarity check when more than
/// [`MAX_SOLVER_FEATURES`] distinct features appear in `cond`.
pub fn is_semantically_monotone(cond: &TargetCond, conflicts: &[(String, String)]) -> bool {
    if cond.is_feature_monotone() {
        return true;
    }
    let mut feat_set = BTreeSet::new();
    cond.collect_features(&mut feat_set);
    let feats: Vec<String> = feat_set.into_iter().collect();
    if feats.len() > MAX_SOLVER_FEATURES {
        return false;
    }
    let combos = 1usize << feats.len();
    let mut active = BTreeSet::new();
    let mut next = BTreeSet::new();
    for profile in ALL_TARGETS {
        for mask in 0..combos {
            active.clear();
            for (bit, name) in feats.iter().enumerate() {
                if (mask & (1usize << bit)) != 0 {
                    active.insert(name.clone());
                }
            }
            if conflicts_hold(&active, conflicts) || !cond.eval_with_features(profile, &active) {
                continue;
            }
            for (bit, name) in feats.iter().enumerate() {
                if (mask & (1usize << bit)) != 0 {
                    continue;
                }
                next.clone_from(&active);
                next.insert(name.clone());
                if conflicts_hold(&next, conflicts) {
                    continue;
                }
                if !cond.eval_with_features(profile, &next) {
                    return false;
                }
            }
        }
    }
    true
}
