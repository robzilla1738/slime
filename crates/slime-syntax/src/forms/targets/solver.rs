//! Exact finite decision procedure over P08's 29 target profiles and feature sets.
//!
//! Uses Tseitin CNF encoding plus an iterative DPLL solver with unit propagation
//! and pure-literal elimination so queries over up to [`MAX_SOLVER_FEATURES`]
//! features (and transitively closed `enables`/`conflicts` rules) complete without
//! exponential enumeration, failing closed only on true resource/bound limits.

use std::collections::{BTreeMap, BTreeSet};

use crate::forms::targets::{TargetCond, TargetProfile, ALL_TARGETS};

/// Maximum distinct feature predicates solved per target profile before failing closed.
pub const MAX_SOLVER_FEATURES: usize = 64;
/// Maximum DPLL decision steps per satisfiability query before failing closed.
const MAX_SOLVER_STEPS: usize = 65_536;

/// Positive literal `(var, true)` or negative literal `(var, false)`.
type Lit = (usize, bool);

struct Cnf {
    num_vars: usize,
    clauses: Vec<Vec<Lit>>,
    true_var: usize,
}

impl Cnf {
    fn new(num_feature_vars: usize) -> Self {
        let true_var = num_feature_vars;
        Self {
            num_vars: num_feature_vars + 1,
            clauses: vec![vec![(true_var, true)]],
            true_var,
        }
    }

    fn fresh_var(&mut self) -> usize {
        let v = self.num_vars;
        self.num_vars += 1;
        v
    }

    fn encode_cond(&mut self, cond: &TargetCond, var_map: &BTreeMap<String, usize>) -> Lit {
        match cond {
            TargetCond::Bool(true) => (self.true_var, true),
            TargetCond::Bool(false) => (self.true_var, false),
            TargetCond::Feature(name) => {
                let &v = var_map
                    .get(name)
                    .expect("feature must be registered in var_map");
                (v, true)
            }
            TargetCond::Not(inner) => {
                let (v, p) = self.encode_cond(inner, var_map);
                (v, !p)
            }
            TargetCond::All(items) => {
                if items.is_empty() {
                    return (self.true_var, true);
                }
                let lits: Vec<Lit> = items.iter().map(|c| self.encode_cond(c, var_map)).collect();
                if lits.len() == 1 {
                    return lits[0];
                }
                let g = self.fresh_var();
                let mut back = Vec::with_capacity(lits.len() + 1);
                back.push((g, true));
                for &(lv, lp) in &lits {
                    // g -> l_i
                    self.clauses.push(vec![(g, false), (lv, lp)]);
                    back.push((lv, !lp));
                }
                // (all l_i) -> g
                self.clauses.push(back);
                (g, true)
            }
            TargetCond::Any(items) => {
                if items.is_empty() {
                    return (self.true_var, false);
                }
                let lits: Vec<Lit> = items.iter().map(|c| self.encode_cond(c, var_map)).collect();
                if lits.len() == 1 {
                    return lits[0];
                }
                let g = self.fresh_var();
                let mut fwd = Vec::with_capacity(lits.len() + 1);
                fwd.push((g, false));
                for &(lv, lp) in &lits {
                    // l_i -> g
                    self.clauses.push(vec![(g, true), (lv, !lp)]);
                    fwd.push((lv, lp));
                }
                // g -> (any l_i)
                self.clauses.push(fwd);
                (g, true)
            }
            TargetCond::TargetCmp { .. } | TargetCond::Cap(_) => {
                unreachable!("target and capability predicates must be folded per profile first")
            }
        }
    }

    fn add_feature_rules(
        &mut self,
        offset: usize,
        feat_set: &BTreeSet<String>,
        var_map: &BTreeMap<String, usize>,
        conflicts: &[(String, String)],
        enables: &[(String, String)],
    ) {
        for (a, b) in conflicts {
            if feat_set.contains(a) && feat_set.contains(b) {
                let va = var_map[a] + offset;
                let vb = var_map[b] + offset;
                if va == vb {
                    self.clauses.push(vec![(va, false)]);
                } else {
                    self.clauses.push(vec![(va, false), (vb, false)]);
                }
            }
        }
        for (from, to) in enables {
            if from != to && feat_set.contains(from) && feat_set.contains(to) {
                let vf = var_map[from] + offset;
                let vt = var_map[to] + offset;
                self.clauses.push(vec![(vf, false), (vt, true)]);
            }
        }
    }

    fn solve(self) -> Result<Option<Vec<bool>>, ()> {
        let mut assign = vec![None; self.num_vars];
        let mut trail = Vec::with_capacity(self.num_vars);
        let mut steps = 0usize;
        if dpll(&self.clauses, &mut assign, &mut trail, &mut steps)? {
            Ok(Some(assign.into_iter().map(|v| v.unwrap_or(false)).collect()))
        } else {
            Ok(None)
        }
    }
}

fn unit_propagate(
    clauses: &[Vec<Lit>],
    assign: &mut [Option<bool>],
    trail: &mut Vec<usize>,
) -> bool {
    loop {
        let mut changed = false;
        for clause in clauses {
            let mut sat = false;
            let mut unassigned_count = 0usize;
            let mut last_unassigned: Lit = (0, true);
            for &(v, p) in clause {
                match assign[v] {
                    Some(val) if val == p => {
                        sat = true;
                        break;
                    }
                    Some(_) => {}
                    None => {
                        unassigned_count += 1;
                        last_unassigned = (v, p);
                        if unassigned_count > 1 {
                            break;
                        }
                    }
                }
            }
            if sat {
                continue;
            }
            if unassigned_count == 0 {
                return false;
            }
            if unassigned_count == 1 {
                let (v, p) = last_unassigned;
                assign[v] = Some(p);
                trail.push(v);
                changed = true;
            }
        }
        if !changed {
            return true;
        }
    }
}

fn assign_pure_literals(
    clauses: &[Vec<Lit>],
    assign: &mut [Option<bool>],
    trail: &mut Vec<usize>,
) {
    let mut seen_pos = vec![false; assign.len()];
    let mut seen_neg = vec![false; assign.len()];
    for clause in clauses {
        let mut sat = false;
        for &(v, p) in clause {
            if assign[v] == Some(p) {
                sat = true;
                break;
            }
        }
        if sat {
            continue;
        }
        for &(v, p) in clause {
            if assign[v].is_none() {
                if p {
                    seen_pos[v] = true;
                } else {
                    seen_neg[v] = true;
                }
            }
        }
    }
    for v in 0..assign.len() {
        if assign[v].is_none() {
            if seen_pos[v] && !seen_neg[v] {
                assign[v] = Some(true);
                trail.push(v);
            } else if seen_neg[v] && !seen_pos[v] {
                assign[v] = Some(false);
                trail.push(v);
            }
        }
    }
}

fn pick_branch_var(clauses: &[Vec<Lit>], assign: &[Option<bool>]) -> Option<usize> {
    let mut best: Option<(usize, usize)> = None;
    for clause in clauses {
        let mut sat = false;
        let mut len = 0usize;
        let mut first = 0usize;
        for &(v, p) in clause {
            match assign[v] {
                Some(val) if val == p => {
                    sat = true;
                    break;
                }
                Some(_) => {}
                None => {
                    if len == 0 {
                        first = v;
                    }
                    len += 1;
                }
            }
        }
        if !sat
            && len > 0
            && match best {
                None => true,
                Some((bl, _)) => len < bl,
            }
        {
            best = Some((len, first));
            if len == 2 {
                break;
            }
        }
    }
    best.map(|(_, v)| v)
}

fn undo_to(assign: &mut [Option<bool>], trail: &mut Vec<usize>, mark: usize) {
    while trail.len() > mark {
        if let Some(v) = trail.pop() {
            assign[v] = None;
        }
    }
}

fn dpll(
    clauses: &[Vec<Lit>],
    assign: &mut [Option<bool>],
    trail: &mut Vec<usize>,
    steps: &mut usize,
) -> Result<bool, ()> {
    *steps += 1;
    if *steps > MAX_SOLVER_STEPS {
        return Err(());
    }
    let mark = trail.len();
    if !unit_propagate(clauses, assign, trail) {
        undo_to(assign, trail, mark);
        return Ok(false);
    }
    assign_pure_literals(clauses, assign, trail);
    let Some(var) = pick_branch_var(clauses, assign) else {
        return Ok(true);
    };
    // Try `false` first to yield minimal-feature witnesses.
    for val in [false, true] {
        let branch_mark = trail.len();
        assign[var] = Some(val);
        trail.push(var);
        if dpll(clauses, assign, trail, steps)? {
            return Ok(true);
        }
        undo_to(assign, trail, branch_mark);
    }
    undo_to(assign, trail, mark);
    Ok(false)
}

/// Expands `feat_set` with transitively enabled features so indirect
/// `a -> b` + `conflict(b, c)` interactions participate in the query even if
/// callers did not pre-close `conflicts`. Stops cleanly with `Err(())` if the
/// expanded feature set exceeds [`MAX_SOLVER_FEATURES`].
fn expand_relevant_features(
    cond: &TargetCond,
    enables: &[(String, String)],
) -> Result<BTreeSet<String>, ()> {
    let mut feat_set = BTreeSet::new();
    cond.collect_features(&mut feat_set);
    if feat_set.len() > MAX_SOLVER_FEATURES {
        return Err(());
    }
    if enables.is_empty() {
        return Ok(feat_set);
    }
    let mut stack: Vec<String> = feat_set.iter().cloned().collect();
    while let Some(cur) = stack.pop() {
        for (from, to) in enables {
            if from == &cur && feat_set.insert(to.clone()) {
                if feat_set.len() > MAX_SOLVER_FEATURES {
                    return Err(());
                }
                stack.push(to.clone());
            }
        }
    }
    Ok(feat_set)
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
    for profile in ALL_TARGETS {
        let simplified = cond.simplify_for_profile(profile);
        if matches!(simplified, TargetCond::Bool(false)) {
            continue;
        }
        let feat_set = expand_relevant_features(&simplified, enables)?;
        let feats: Vec<String> = feat_set.iter().cloned().collect();
        let var_map: BTreeMap<String, usize> = feats
            .iter()
            .enumerate()
            .map(|(i, n)| (n.clone(), i))
            .collect();
        let mut cnf = Cnf::new(feats.len());
        cnf.add_feature_rules(0, &feat_set, &var_map, conflicts, enables);
        let root = cnf.encode_cond(&simplified, &var_map);
        cnf.clauses.push(vec![root]);
        if let Some(model) = cnf.solve()? {
            let mut active = BTreeSet::new();
            for (i, name) in feats.iter().enumerate() {
                if model[i] {
                    active.insert(name.clone());
                }
            }
            debug_assert!(simplified.eval_with_features(profile, &active));
            return Ok(Some(format_model(profile, &active)));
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
/// Fails closed (`false`) when more than [`MAX_SOLVER_FEATURES`] distinct
/// features survive for a profile or when the DPLL step budget is exceeded.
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
    for profile in ALL_TARGETS {
        let simplified = cond.simplify_for_profile(profile);
        if matches!(simplified, TargetCond::Bool(_)) {
            continue;
        }
        let Ok(feat_set) = expand_relevant_features(&simplified, enables) else {
            return false;
        };
        let n = feat_set.len();
        let var_map_s: BTreeMap<String, usize> = feat_set
            .iter()
            .enumerate()
            .map(|(i, name)| (name.clone(), i))
            .collect();
        let var_map_t: BTreeMap<String, usize> = feat_set
            .iter()
            .enumerate()
            .map(|(i, name)| (name.clone(), n + i))
            .collect();
        // Two-copy DPLL query: valid S and T with S <= T, cond(S) == true, cond(T) == false.
        let mut cnf = Cnf::new(2 * n);
        cnf.add_feature_rules(0, &feat_set, &var_map_s, conflicts, enables);
        cnf.add_feature_rules(n, &feat_set, &var_map_s, conflicts, enables);
        for i in 0..n {
            // S_i -> T_i
            cnf.clauses.push(vec![(i, false), (n + i, true)]);
        }
        let root_s = cnf.encode_cond(&simplified, &var_map_s);
        let root_t = cnf.encode_cond(&simplified, &var_map_t);
        cnf.clauses.push(vec![root_s]);
        cnf.clauses.push(vec![(root_t.0, !root_t.1)]);
        match cnf.solve() {
            Ok(None) => {}
            Ok(Some(_)) | Err(()) => return false,
        }
    }
    true
}
