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

fn enables_hold(features: &BTreeSet<String>, enables: &[(&str, &str)]) -> bool {
    enables
        .iter()
        .all(|&(from, to)| !features.contains(from) || features.contains(to))
}

fn relevant_enables<'a>(
    feat_set: &BTreeSet<String>,
    enables: &'a [(String, String)],
) -> Vec<(&'a str, &'a str)> {
    enables
        .iter()
        .filter(|(from, to)| feat_set.contains(from) && feat_set.contains(to))
        .map(|(from, to)| (from.as_str(), to.as_str()))
        .collect()
}

fn format_model(profile: &TargetProfile, features: &BTreeSet<String>) -> String {
    if features.is_empty() {
        profile.id.to_owned()
    } else {
        let list = features.iter().cloned().collect::<Vec<_>>().join(", ");
        format!("{} (features: {list})", profile.id)
    }
}

fn find_model_with_enables(
    cond: &TargetCond,
    conflicts: &[(String, String)],
    enables: &[(String, String)],
) -> Result<Option<String>, ()> {
    let mut active = BTreeSet::new();
    for profile in ALL_TARGETS {
        let simplified = cond.simplify_for_profile(profile);
        if matches!(simplified, TargetCond::Bool(false)) {
            continue;
        }
        let mut feat_set = BTreeSet::new();
        simplified.collect_features(&mut feat_set);
        if feat_set.len() > MAX_SOLVER_FEATURES {
            return Err(());
        }
        let rel_enables = relevant_enables(&feat_set, enables);
        let feats: Vec<String> = feat_set.into_iter().collect();
        let combos = 1usize << feats.len();
        for mask in 0..combos {
            active.clear();
            for (bit, name) in feats.iter().enumerate() {
                if (mask & (1usize << bit)) != 0 {
                    active.insert(name.clone());
                }
            }
            if conflicts_hold(&active, conflicts) || !enables_hold(&active, &rel_enables) {
                continue;
            }
            if simplified.eval_with_features(profile, &active) {
                return Ok(Some(format_model(profile, &active)));
            }
        }
    }
    Ok(None)
}

/// Returns `true` if some valid `(target, features)` assignment satisfies `cond`.
pub fn is_satisfiable(cond: &TargetCond, conflicts: &[(String, String)]) -> bool {
    is_satisfiable_with_enables(cond, conflicts, &[])
}

/// Returns `true` if some valid `(target, features)` assignment (respecting `enables`) satisfies `cond`.
pub fn is_satisfiable_with_enables(
    cond: &TargetCond,
    conflicts: &[(String, String)],
    enables: &[(String, String)],
) -> bool {
    match find_model_with_enables(cond, conflicts, enables) {
        Ok(model) => model.is_some(),
        Err(()) => true,
    }
}

/// Returns `true` if `a` and `b` can never both hold simultaneously.
pub fn disjoint(a: &TargetCond, b: &TargetCond, conflicts: &[(String, String)]) -> bool {
    disjoint_with_enables(a, b, conflicts, &[])
}

/// Returns `true` if `a` and `b` can never both hold simultaneously under `conflicts` and `enables`.
pub fn disjoint_with_enables(
    a: &TargetCond,
    b: &TargetCond,
    conflicts: &[(String, String)],
    enables: &[(String, String)],
) -> bool {
    let both = TargetCond::conjoin(a.clone(), b.clone());
    match find_model_with_enables(&both, conflicts, enables) {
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
    first_overlap_with_enables(a, b, conflicts, &[])
}

/// Returns a concrete witness where `a` and `b` both hold under `conflicts` and `enables`, if any.
pub fn first_overlap_with_enables(
    a: &TargetCond,
    b: &TargetCond,
    conflicts: &[(String, String)],
    enables: &[(String, String)],
) -> Option<String> {
    let both = TargetCond::conjoin(a.clone(), b.clone());
    match find_model_with_enables(&both, conflicts, enables) {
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
    first_counterexample_with_enables(premise, conclusion, conflicts, &[]).is_none()
}

/// Returns a concrete target/feature witness where `premise` holds and `conclusion` fails, if any.
pub fn first_counterexample(
    premise: &TargetCond,
    conclusion: &TargetCond,
    conflicts: &[(String, String)],
) -> Option<String> {
    first_counterexample_with_enables(premise, conclusion, conflicts, &[])
}

/// Returns a concrete witness where `premise` holds and `conclusion` fails under `conflicts` and `enables`.
pub fn first_counterexample_with_enables(
    premise: &TargetCond,
    conclusion: &TargetCond,
    conflicts: &[(String, String)],
    enables: &[(String, String)],
) -> Option<String> {
    if premise == conclusion {
        return None;
    }
    let violation = TargetCond::conjoin(premise.clone(), conclusion.clone().negate());
    match find_model_with_enables(&violation, conflicts, enables) {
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
    match first_counterexample_with_enables(&TargetCond::Bool(true), &union, conflicts, &[]) {
        None => Ok(()),
        Some(missing) => Err(missing),
    }
}

/// Returns `true` if enabling any additional non-conflicting feature can never
/// flip `cond` from `true` to `false` on any P08 target profile.
///
/// Falls back to the syntactic polarity check when more than
/// [`MAX_SOLVER_FEATURES`] distinct features survive for a profile.
pub fn is_semantically_monotone(cond: &TargetCond, conflicts: &[(String, String)]) -> bool {
    is_semantically_monotone_with_enables(cond, conflicts, &[])
}

/// Same as [`is_semantically_monotone`], honoring transitively closed `enables` edges.
pub fn is_semantically_monotone_with_enables(
    cond: &TargetCond,
    conflicts: &[(String, String)],
    enables: &[(String, String)],
) -> bool {
    if cond.is_feature_monotone() {
        return true;
    }
    let mut active = BTreeSet::new();
    let mut next = BTreeSet::new();
    for profile in ALL_TARGETS {
        let simplified = cond.simplify_for_profile(profile);
        if matches!(simplified, TargetCond::Bool(_)) {
            continue;
        }
        let mut feat_set = BTreeSet::new();
        simplified.collect_features(&mut feat_set);
        if feat_set.len() > MAX_SOLVER_FEATURES {
            return false;
        }
        let rel_enables = relevant_enables(&feat_set, enables);
        let feats: Vec<String> = feat_set.into_iter().collect();
        let combos = 1usize << feats.len();
        for mask in 0..combos {
            active.clear();
            for (bit, name) in feats.iter().enumerate() {
                if (mask & (1usize << bit)) != 0 {
                    active.insert(name.clone());
                }
            }
            if conflicts_hold(&active, conflicts)
                || !enables_hold(&active, &rel_enables)
                || !simplified.eval_with_features(profile, &active)
            {
                continue;
            }
            for (bit, name) in feats.iter().enumerate() {
                if (mask & (1usize << bit)) != 0 {
                    continue;
                }
                next.clone_from(&active);
                next.insert(name.clone());
                for &(from, to) in &rel_enables {
                    if from == name.as_str() {
                        next.insert(to.to_owned());
                    }
                }
                if conflicts_hold(&next, conflicts) {
                    continue;
                }
                if !simplified.eval_with_features(profile, &next) {
                    return false;
                }
            }
        }
    }
    true
}
