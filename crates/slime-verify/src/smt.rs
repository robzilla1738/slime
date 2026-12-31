//! Sound SMT-LIB2 encoder, Z3 runner with hard wall-clock timeout, vacuity & precondition
//! well-formedness checks, Hoare loop invariants, and strict S-expression model parser.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::ir::{AssignTarget, VBinOp, VExpr, VExprKind, VFunction, VPattern, VProgram, VStmt, VUnaryOp};
use crate::smt_int::verify_with_smt_int;
use crate::types::{FailureKind, PointerBits, Ty, Value};

mod entry;

#[cfg(test)]
mod entry_tests;

/// Configuration for the SMT solver rung (rung 4).
#[derive(Clone, Debug)]
pub struct SmtConfig {
    /// Hard wall-clock timeout in milliseconds (kept <= 10_000 by C05 default).
    pub timeout_ms: u64,
    /// Optional explicit path to Z3 binary (`SLIME_Z3_BIN` or `z3` on `PATH`).
    pub z3_bin: Option<String>,
}

impl Default for SmtConfig {
    fn default() -> Self {
        Self {
            timeout_ms: 9_000,
            z3_bin: None,
        }
    }
}

/// Honest outcome of running the SMT solver rung.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SmtOutcome {
    /// Every verification condition (no-trap, loop invariants/variants, ensures) was proved unsat-negated.
    Proved {
        /// True when `requires` conjunction is unsatisfiable (vacuous proof warning).
        vacuous_precondition: bool,
        /// True when every loop has a proved termination variant (or there are no loops).
        termination_proved: bool,
        /// Exact SMT-LIB2 query emitted.
        query: String,
    },
    /// Solver found a failing VC or checked every input of a concrete failure.
    Counterexample {
        /// Exact failure category of the violated VC.
        kind: FailureKind,
        /// Diagnostic description of the failing VC.
        detail: String,
        /// Parsed concrete parameter assignment (empty if model omitted a param).
        witness: Vec<(String, Value)>,
        /// Exact SMT-LIB2 query emitted.
        query: String,
    },
    /// Solver returned `unknown` or produced an unparseable model.
    Unknown {
        /// Reason.
        reason: String,
        /// Query emitted.
        query: String,
    },
    /// Wall-clock timeout reached.
    Timeout {
        /// Configured limit.
        limit_ms: u64,
        /// Query emitted.
        query: String,
    },
    /// No `z3` binary found.
    Unavailable {
        /// Reason.
        reason: String,
    },
    /// Program or contract uses features outside the sound solver fragment.
    Unsupported {
        /// Reason.
        reason: String,
    },
}

/// Verifies `program.target` across all inputs using Z3 over exact bit-vectors and arrays.
pub fn verify_with_smt(program: &VProgram, cfg: &SmtConfig) -> SmtOutcome {
    verify_with_step_limit(program, cfg, crate::LadderConfig::default().max_eval_steps)
}

pub(crate) fn verify_with_step_limit(program: &VProgram, cfg: &SmtConfig, max_steps: usize) -> SmtOutcome {
    let z3 = resolve_z3_bin(cfg.z3_bin.as_deref());
    let Some(z3_path) = z3 else {
        return SmtOutcome::Unavailable {
            reason: "z3 solver binary not found (set SLIME_Z3_BIN or install z3)".to_owned(),
        };
    };

    let deadline = Instant::now() + Duration::from_millis(cfg.timeout_ms);
    let rem_ms = || -> u64 {
        deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u64
    };

    // Prefer the exact pure-Int+Array encoder when decimal-parser or `.sum()` ghost specs appear
    // or non-bitwise unsigned multiplication+division triggers BV bit-blast blowup.
    // Every `uW`/`iW` variable keeps exact `[min, max]` range bounds and no-trap VCs.
    if crate::smt_int::uses_dec_ghost(&program.target)
        || crate::smt_int::uses_sum(&program.target)
        || crate::smt_int::prefers_int_solver(&program.target)
    {
        let budget = rem_ms();
        if budget == 0 {
            return SmtOutcome::Timeout {
                limit_ms: cfg.timeout_ms,
                query: String::new(),
            };
        }
        if let Some(outcome) = verify_with_smt_int(program, &z3_path, budget) {
            if matches!(outcome, SmtOutcome::Proved { .. } | SmtOutcome::Timeout { .. }) {
                return outcome;
            }
        }
    }

    // Separate loop paths before solving a large quantified function.
    // Guarded stores can still share the proof of the following loops.
    if has_quantified_multi_loop(&program.target) {
        let budget = rem_ms();
        if budget > 0 {
            if let Some(outcome) =
                verify_with_branch_splits(program, &z3_path, budget, cfg.timeout_ms, max_steps)
            {
                return outcome;
            }
        }
    }

    let mut enc = Encoder::new(program);
    let encoded = match enc.encode_function(&program.target) {
        Ok(e) => e,
        Err(reason) => return SmtOutcome::Unsupported { reason },
    };

    // 1. Check `requires` well-formedness (does a precondition itself trap?).
    if !encoded.pre_traps.is_empty() {
        let budget = rem_ms();
        if budget == 0 {
            return SmtOutcome::Timeout {
                limit_ms: cfg.timeout_ms,
                query: String::new(),
            };
        }
        let script = encoded.render_check(&encoded.pre_traps, true, false);
        match run_z3(&z3_path, &script, budget) {
            Z3Run::Sat(model) => {
                let iso_budget = rem_ms().max(1);
                if let Some((kind, detail, w)) =
                    isolate_first_failure(&z3_path, &encoded, &encoded.pre_traps, true, iso_budget, &model)
                {
                    return SmtOutcome::Counterexample {
                        kind: FailureKind::ContractTrap,
                        detail: format!("precondition trap ({}): {detail}", kind.as_str()),
                        witness: w,
                        query: script,
                    };
                }
                return SmtOutcome::Unknown {
                    reason: "solver returned sat for precondition trap check but model could not be parsed cleanly".to_owned(),
                    query: script,
                };
            }
            Z3Run::Timeout => {
                return SmtOutcome::Timeout {
                    limit_ms: cfg.timeout_ms,
                    query: script,
                };
            }
            Z3Run::Unknown(r) => {
                return SmtOutcome::Unknown {
                    reason: format!("precondition well-formedness unknown: {r}"),
                    query: script,
                };
            }
            Z3Run::Unsat => {}
        }
    }

    // 2. Main proof query: assert all preconditions and negate conjunction of all VCs.
    let combined_script = encoded.render_check(&encoded.vcs, false, true);
    let main_budget = rem_ms();
    if main_budget == 0 {
        return SmtOutcome::Timeout {
            limit_ms: cfg.timeout_ms,
            query: combined_script,
        };
    }
    match run_z3(&z3_path, &combined_script, main_budget) {
        Z3Run::Unsat => {
            // 3. Vacuity check: warn honestly if `requires` itself is unsatisfiable!
            let vacuous = if encoded.preconds.is_empty() {
                false
            } else {
                let vacuous_script = encoded.render_vacuity_check();
                let vac_budget = rem_ms().min(2_000);
                if vac_budget == 0 {
                    return SmtOutcome::Timeout {
                        limit_ms: cfg.timeout_ms,
                        query: vacuous_script,
                    };
                }
                match run_z3(&z3_path, &vacuous_script, vac_budget) {
                    Z3Run::Unsat => true,
                    Z3Run::Sat(_) => false,
                    Z3Run::Timeout => {
                        return SmtOutcome::Timeout {
                            limit_ms: cfg.timeout_ms,
                            query: vacuous_script,
                        };
                    }
                    Z3Run::Unknown(reason) => {
                        return SmtOutcome::Unknown {
                            reason: format!("vacuity check unknown: {reason}"),
                            query: vacuous_script,
                        };
                    }
                }
            };
            SmtOutcome::Proved {
                vacuous_precondition: vacuous,
                termination_proved: encoded.all_loops_terminate,
                query: combined_script,
            }
        }
        Z3Run::Sat(model) => {
            let iso_budget = rem_ms().max(1);
            if let Some((kind, detail, witness)) =
                isolate_first_failure(&z3_path, &encoded, &encoded.vcs, false, iso_budget, &model)
            {
                SmtOutcome::Counterexample {
                    kind,
                    detail,
                    witness,
                    query: combined_script,
                }
            } else {
                SmtOutcome::Unknown {
                    reason: "solver returned sat but model could not be parsed cleanly".to_owned(),
                    query: combined_script,
                }
            }
        }
        Z3Run::Timeout => {
            let fb_budget = rem_ms();
            if fb_budget > 0 {
                if let Some(outcome) = verify_with_branch_splits(program, &z3_path, fb_budget, cfg.timeout_ms, max_steps) {
                    return outcome;
                }
            }
            let fb_budget2 = rem_ms();
            if fb_budget2 > 0 {
                if let Some(outcome) = verify_with_smt_int(program, &z3_path, fb_budget2) {
                    return outcome;
                }
            }
            SmtOutcome::Timeout {
                limit_ms: cfg.timeout_ms,
                query: combined_script,
            }
        }
        Z3Run::Unknown(reason) => SmtOutcome::Unknown {
            reason,
            query: combined_script,
        },
    }
}

/// Re-verifies a timed-out `QF_BV` function by splitting slice-mutating/looping `if`
/// branches into independent `ite`-free straight-line paths (deduplicating identical VCs
/// across paths and running up to 4 paths in parallel within the shared deadline).
fn has_quantified_multi_loop(f: &VFunction) -> bool {
    fn count_loops(stmts: &[VStmt]) -> usize {
        stmts
            .iter()
            .map(|s| match s {
                VStmt::While { body, .. } | VStmt::ForRange { body, .. } => 1 + count_loops(body),
                VStmt::If {
                    then_body,
                    else_body,
                    ..
                } => count_loops(then_body) + count_loops(else_body),
                _ => 0,
            })
            .sum()
    }
    count_loops(&f.body) >= 2 && crate::smt_int::prefers_int_solver_has_quant(f)
}

fn verify_with_branch_splits(
    program: &VProgram,
    z3_path: &str,
    budget_ms: u64,
    limit_ms: u64,
    max_steps: usize,
) -> Option<SmtOutcome> {
    let deadline = Instant::now() + Duration::from_millis(budget_ms);
    let rem_ms = || deadline.saturating_duration_since(Instant::now()).as_millis() as u64;

    // Enumerate up to 32 binary branch assignments via BFS over split points.
    let mut queue: Vec<Vec<bool>> = vec![Vec::new()];
    let mut leaves: Vec<EncodedQuery<'_>> = Vec::new();
    let mut all_loops_terminate = true;
    let mut saw_split = false;
    while let Some(choices) = queue.pop() {
        if leaves.len() + queue.len() > 64 {
            return None;
        }
        let mut enc = Encoder::new_split(program, choices.clone());
        let encoded = enc.encode_function(&program.target).ok()?;
        all_loops_terminate &= encoded.all_loops_terminate;
        if let Some(split_depth) = enc.first_unsplit_branch {
            saw_split = true;
            let mut f_branch = choices[..split_depth].to_vec();
            f_branch.push(false);
            let mut t_branch = choices[..split_depth].to_vec();
            t_branch.push(true);
            queue.push(t_branch);
            queue.push(f_branch);
        } else {
            leaves.push(encoded);
        }
    }
    if !saw_split || leaves.is_empty() {
        return None;
    }

    type ScopeMeta = (usize, usize, usize, Vec<Vc>);
    type ScopeJob = (String, Option<ScopeMeta>);
    type QfBatchJob = (String, usize, usize, usize, Vec<Vc>);
    type QfiScopeGroup = (usize, usize, usize, String, Vec<(String, Vc)>);

    // Run independent leaf queries concurrently (capped at 4 workers) and fail closed on any non-unsat.
    let max_workers = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(4);
    let mut seen_scripts: BTreeSet<String> = BTreeSet::new();
    let mut job_scripts: Vec<ScopeJob> = Vec::new();
    let l0 = &leaves[0];
    if !l0.pre_traps.is_empty() {
        let mut seen_pt = BTreeSet::new();
        let uniq_pt: Vec<Vc> = l0
            .pre_traps
            .iter()
            .filter(|v| !is_tautological_vc(&v.formula) && seen_pt.insert(v.formula.clone()))
            .cloned()
            .collect();
        let chunk_sz = uniq_pt.len().div_ceil(max_workers).max(1);
        for chunk in uniq_pt.chunks(chunk_sz) {
            job_scripts.push((l0.render_check(chunk, true, false), None));
        }
    }
    // Schedule pure-QF jobs:
    // - `qf_groups`: batched `QF_AUFBV` per `(leaf, dl, al)` for quantifier-free VCs (150ms budget).
    // - `qfi_scopes`: `(push)/(pop)`-scoped lean `QF_AUFBV` universal-instantiation cases sharing
    //   each `(leaf, dl, al)` prefix (40ms/case; misses retry standalone with E-matching at 350ms).
    let mut qf_groups: BTreeMap<(usize, usize, usize), Vec<Vc>> = BTreeMap::new();
    let mut qfi_by_scope: BTreeMap<(usize, usize, usize), Vec<Vc>> = BTreeMap::new();
    let mut seen_qfi_formulas: BTreeSet<(usize, usize, usize, String)> = BTreeSet::new();
    let mut qf_group_jobs: Vec<QfBatchJob> = Vec::new();
    for (li, leaf) in leaves.iter().enumerate() {
        let mut by_scope: BTreeMap<(usize, usize, u8), Vec<Vc>> = BTreeMap::new();
        for vc in &leaf.vcs {
            if is_tautological_vc(&vc.formula) {
                continue;
            }
            let dl = vc.decl_len.min(leaf.decls.len());
            let al = vc.axiom_len.min(leaf.axioms.len());
            if !needs_logic_all(&vc.formula) {
                qf_groups.entry((li, dl, al)).or_default().push(vc.clone());
                continue;
            }
            if leaf.can_qf_inst(vc, dl) {
                if seen_qfi_formulas.insert((li, dl, al, vc.formula.clone())) {
                    qfi_by_scope.entry((li, dl, al)).or_default().push(vc.clone());
                }
                continue;
            }
            let bucket = if vc.formula.contains("probe_dist0") {
                1
            } else if vc.formula.contains("(exists ") && !vc.formula.contains("(forall ") {
                2
            } else {
                0
            };
            by_scope.entry((dl, al, bucket)).or_default().push(vc.clone());
        }
        for ((dl, al, bucket), group) in by_scope {
            if bucket >= 1 {
                // Sound weakening upfront for every `probe_dist0` / `exists` VC individually;
                // batching them unpruned explodes E-matching. Any non-`unsat` falls back cleanly
                // to the full `ALL` query.
                let mode = if bucket == 1 { 1 } else { 2 };
                for vc in group {
                    let script = leaf.render_check_pruned(&vc, dl, al, mode);
                    if seen_scripts.insert(script.clone()) {
                        job_scripts.push((script, Some((li, dl, al, vec![vc]))));
                    }
                }
            } else {
                let script = leaf.render_check_prefix(&group, false, dl, al);
                if seen_scripts.insert(script.clone()) {
                    job_scripts.push((script, Some((li, dl, al, group))));
                }
            }
        }
    }
    let leaf_caches: Vec<ParsedLeafCache> = leaves.iter().map(ParsedLeafCache::new).collect();
    type ScopeEntry = ((usize, usize, usize), Vec<Vc>);
    let scope_entries: Vec<ScopeEntry> = qfi_by_scope.into_iter().collect();
    let built_scopes: Vec<(QfiScopeGroup, Vec<ScopeJob>)> = if scope_entries.is_empty() {
        Vec::new()
    } else {
        let bw = scope_entries.len().min(max_workers).max(1);
        let chunk_sz = scope_entries.len().div_ceil(bw);
        let chunks: Vec<&[ScopeEntry]> = scope_entries.chunks(chunk_sz).collect();
        let (leaves_ref, caches_ref) = (&leaves, &leaf_caches);
        thread::scope(|s| {
            let handles: Vec<_> = chunks
                .into_iter()
                .map(|chunk| {
                    s.spawn(move || {
                        let mut out = Vec::with_capacity(chunk.len());
                        for ((li, dl, al), vcs) in chunk {
                            let leaf = &leaves_ref[*li];
                            let cache = &caches_ref[*li];
                            let prefix = leaf.render_qf_scope_prefix(*dl, *al, vcs, cache);
                            let mut cases = Vec::new();
                            let mut unrendered = Vec::new();
                            for vc in vcs {
                                if let Some(delta) = leaf.render_qf_inst_delta(vc, *al, cache) {
                                    cases.push((delta, vc.clone()));
                                } else {
                                    let full = leaf.render_check_prefix(
                                        std::slice::from_ref(vc),
                                        false,
                                        *dl,
                                        *al,
                                    );
                                    unrendered.push((full, Some((*li, *dl, *al, vec![vc.clone()]))));
                                }
                            }
                            let prefix = if cases.is_empty() {
                                prefix
                            } else {
                                let roots: Vec<&str> = cases.iter().map(|(d, _)| d.as_str()).collect();
                                coi_prune_qf_script(&prefix, &roots)
                            };
                            out.push(((*li, *dl, *al, prefix, cases), unrendered));
                        }
                        out
                    })
                })
                .collect();
            let mut merged = Vec::with_capacity(scope_entries.len());
            let mut scope_panicked = false;
            for h in handles {
                match h.join() {
                    Ok(mut part) => merged.append(&mut part),
                    Err(_) => scope_panicked = true,
                }
            }
            if scope_panicked {
                return None;
            }
            Some(merged)
        })?
    };
    let mut qfi_scopes: Vec<QfiScopeGroup> = Vec::new();
    let mut seen_qfi_cases: BTreeSet<String> = BTreeSet::new();
    for ((li, dl, al, prefix, cases), unrendered) in built_scopes {
        for (full, meta) in unrendered {
            if seen_scripts.insert(full.clone()) {
                job_scripts.push((full, meta));
            }
        }
        let deduped: Vec<(String, Vc)> = cases
            .into_iter()
            .filter(|(d, _)| seen_qfi_cases.insert(format!("{prefix}\n{d}")))
            .collect();
        if !deduped.is_empty() {
            qfi_scopes.push((li, dl, al, prefix, deduped));
        }
    }
    qfi_scopes.sort_by_key(|x| std::cmp::Reverse(x.4.len()));
    for ((li, dl, al), group) in qf_groups {
        let qf = leaves[li].render_check_qf_group(&group, dl, al, &leaf_caches[li]);
        if seen_scripts.insert(qf.clone()) {
            qf_group_jobs.push((qf, li, dl, al, group));
        }
    }
    let representative = leaves[0].render_check(&leaves[0].vcs, false, true);

    let failed = std::sync::atomic::AtomicBool::new(false);
    let timed_out = std::sync::atomic::AtomicBool::new(false);
    // Phase 1: run grouped `QF_AUFBV` batches (450ms) and `(push)/(pop)`-scoped unbatched lean
    // `qfi` cases (40ms/case) LPT-balanced across `max_workers` persistent `z3 -in` streams.
    // Phase 2: single unified work-stealing queue across `max_workers` threads combining tiered
    // `QF_AUFBV` retries (`t0` 180ms -> `t1` 450ms -> `t2` 700ms; timeouts retry `QF_AUFBV` up to
    // 3.5s instead of falling back to slow `ALL` E-matching!) and the remaining `ALL` jobs, so zero
    // threads stall at tier barriers.
    let qfi_fallback: std::sync::Mutex<Vec<ScopeJob>> = std::sync::Mutex::new(Vec::new());
    let qfi_retry_t1: std::sync::Mutex<Vec<QfBatchJob>> = std::sync::Mutex::new(Vec::new());
    let saw_sat = std::sync::atomic::AtomicBool::new(false);
    if !qf_group_jobs.is_empty() || !qfi_scopes.is_empty() {
        enum P1Item<'a> {
            Qfg(&'a QfBatchJob),
            Qfi(&'a QfiScopeGroup),
        }
        let workers = (qf_group_jobs.len() + qfi_scopes.len()).min(max_workers).max(1);
        let mut buckets: Vec<Vec<P1Item<'_>>> = (0..workers).map(|_| Vec::new()).collect();
        let mut loads: Vec<usize> = vec![0; workers];
        let min_bucket = |ls: &[usize]| -> usize {
            ls.iter()
                .enumerate()
                .min_by_key(|(_, &l)| l)
                .map(|(i, _)| i)
                .unwrap_or(0)
        };
        // LPT bin-packing: `qfi_scopes` is already sorted descending by case count, so assigning
        // each scope (and then each `qfg` batch) to the lightest bucket balances Z3 load evenly.
        for sc in &qfi_scopes {
            let b = min_bucket(&loads);
            loads[b] += sc.4.len();
            buckets[b].push(P1Item::Qfi(sc));
        }
        for qfg in &qf_group_jobs {
            let b = min_bucket(&loads);
            loads[b] += 1;
            buckets[b].push(P1Item::Qfg(qfg));
        }
        let (
            timed_out_ref,
            failed_ref,
            rem_ms_ref,
            leaves_ref,
            caches_ref,
            qfi_fallback_ref,
            qfi_retry_t1_ref,
        ) = (
            &timed_out,
            &failed,
            &rem_ms,
            &leaves,
            &leaf_caches,
            &qfi_fallback,
            &qfi_retry_t1,
        );
        thread::scope(|s| {
            for bucket in buckets {
                let saw_sat = &saw_sat;
                s.spawn(move || {
                    let b = rem_ms_ref();
                    if b == 0 {
                        timed_out_ref.store(true, std::sync::atomic::Ordering::Relaxed);
                        failed_ref.store(true, std::sync::atomic::Ordering::Relaxed);
                        return;
                    }
                    enum Meta<'b> {
                        Qfg(usize, usize, usize, &'b [Vc]),
                        Qfi(usize, usize, usize, &'b Vc),
                    }
                    let mut combined = String::new();
                    let mut metas: Vec<Meta<'_>> = Vec::new();
                    for item in bucket {
                        match item {
                            P1Item::Qfg((sc, li, dl, al, vcs)) => {
                                let idx = metas.len();
                                let q = match qf_aufbv_to_auflia(sc) {
                                    // Sound: `Meta::Qfg` only skips `ResetVerdict::Unsat` and falls
                                    // back to exact `QF_AUFBV` on any other result.
                                    Some((lia, _)) => lia,
                                    None => sc.clone(),
                                };
                                append_isolated_check(&mut combined, idx, &q, 450);
                                metas.push(Meta::Qfg(*li, *dl, *al, vcs));
                            }
                            P1Item::Qfi((li, dl, al, prefix, cases)) => {
                                let deltas: Vec<&str> = cases.iter().map(|(d, _)| d.as_str()).collect();
                                let lia_cases = qf_scope_to_auflia(prefix, &deltas);
                                if let Some((lia_prefix, ref lia_deltas)) = lia_cases {
                                    let any_lia = lia_deltas.iter().any(Option::is_some);
                                    if any_lia {
                                        combined.push_str("(set-option :timeout 40)\n");
                                        combined.push_str(&lia_prefix);
                                        for (ld, (_, vc)) in lia_deltas.iter().zip(cases) {
                                            if let Some(d) = ld {
                                                let idx = metas.len();
                                                combined.push_str("(push)\n");
                                                combined.push_str(d);
                                                combined.push_str(&format!("(check-sat)\n(echo \"__SLIME_QEND_{idx}__\")\n(pop)\n"));
                                                metas.push(Meta::Qfi(*li, *dl, *al, vc));
                                            }
                                        }
                                        combined.push_str("(reset)\n");
                                    }
                                    if lia_deltas.iter().any(Option::is_none) {
                                        combined.push_str("(set-option :timeout 40)\n");
                                        combined.push_str(prefix);
                                        for (ld, (delta, vc)) in lia_deltas.iter().zip(cases) {
                                            if ld.is_none() {
                                                let idx = metas.len();
                                                combined.push_str("(push)\n");
                                                combined.push_str(delta);
                                                combined.push_str(&format!("(check-sat)\n(echo \"__SLIME_QEND_{idx}__\")\n(pop)\n"));
                                                metas.push(Meta::Qfi(*li, *dl, *al, vc));
                                            }
                                        }
                                        combined.push_str("(reset)\n");
                                    }
                                } else {
                                    combined.push_str("(set-option :timeout 40)\n");
                                    combined.push_str(prefix);
                                    for (delta, vc) in cases {
                                        let idx = metas.len();
                                        combined.push_str("(push)\n");
                                        combined.push_str(delta);
                                        combined.push_str(&format!("(check-sat)\n(echo \"__SLIME_QEND_{idx}__\")\n(pop)\n"));
                                        metas.push(Meta::Qfi(*li, *dl, *al, vc));
                                    }
                                    combined.push_str("(reset)\n");
                                }
                            }
                        }
                    }
                    let verdicts = run_z3_sentinel_script(z3_path, &combined, metas.len(), b);
                    for (meta, v) in metas.into_iter().zip(verdicts) {
                        if v == ResetVerdict::Unsat {
                            continue;
                        }
                        if v == ResetVerdict::Sat {
                            saw_sat.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                        match meta {
                            Meta::Qfg(li, dl, al, vcs) => {
                                if let Some(inst_qfg) = leaves_ref[li].render_check_qf_group_inst(vcs, dl, al, &caches_ref[li]) {
                                    if let Ok(mut rt) = qfi_retry_t1_ref.lock() {
                                        rt.push((inst_qfg, li, dl, al, vcs.to_vec()));
                                    }
                                } else {
                                    let full = leaves_ref[li].render_check_prefix(vcs, false, dl, al);
                                    if let Ok(mut fb) = qfi_fallback_ref.lock() {
                                        fb.push((full, Some((li, dl, al, vcs.to_vec()))));
                                    }
                                }
                            }
                            Meta::Qfi(li, dl, al, vc) => {
                                let _ = v;
                                if let Some(s) = leaves_ref[li].render_check_qf_inst(vc, dl, al, 2) {
                                    if let Ok(mut rt) = qfi_retry_t1_ref.lock() {
                                        rt.push((s, li, dl, al, vec![vc.clone()]));
                                    }
                                } else {
                                    let full = leaves_ref[li].render_check_prefix(std::slice::from_ref(vc), false, dl, al);
                                    if let Ok(mut fb) = qfi_fallback_ref.lock() {
                                        fb.push((full, Some((li, dl, al, vec![vc.clone()]))));
                                    }
                                }
                            }
                        }
                    }
                });
            }
        });
    }
    // A relaxed SAT result can be spurious. Before issuing the expensive
    // retries, check whether a reachable input violates the original contract.
    if saw_sat.into_inner() {
        if let Some(witness) = entry::search(&leaves[0], z3_path, rem_ms(), max_steps) {
            return Some(witness);
        }
    }
    enum WorkItem {
        Qf {
            script: String,
            li: usize,
            dl: usize,
            al: usize,
            vcs: Vec<Vc>,
            tier: u8,
            cap_ms: u64,
        },
        QfBatch(Vec<QfBatchJob>),
        AllBatch(Vec<ScopeJob>),
        All {
            script: String,
            meta: Option<ScopeMeta>,
        },
    }
    fn all_budget(meta: &Option<ScopeMeta>, remaining: u64) -> u64 {
        match meta {
            Some((_, _, _, g)) if g.len() >= 10 => remaining.min(100),
            Some((_, _, _, g)) if g.len() > 1 => remaining.min(1_200),
            Some((_, _, _, g))
                if g[0].formula.contains("probe_dist0") || g[0].formula.contains("(exists ") =>
            {
                remaining.min(600)
            }
            _ => remaining,
        }
    }
    // Singleton checks do not need models. Share process startup across a
    // handful of them, with independent solver contexts and unchanged caps.
    fn singleton_jobs(jobs: Vec<ScopeJob>, workers: usize) -> Vec<WorkItem> {
        let size = jobs.len().div_ceil(workers).clamp(1, 6);
        let mut items = Vec::new();
        let mut jobs = jobs.into_iter();
        while let Some((script, meta)) = jobs.next() {
            if size == 1 || jobs.len() == 0 {
                items.push(WorkItem::All { script, meta });
            } else {
                let mut chunk = Vec::with_capacity(size);
                chunk.push((script, meta));
                chunk.extend(jobs.by_ref().take(size - 1));
                items.push(WorkItem::AllBatch(chunk));
            }
        }
        items
    }
    struct QueueState {
        items: std::collections::VecDeque<WorkItem>,
        inflight: usize,
        seen: BTreeSet<String>,
    }
    let mut initial_items = std::collections::VecDeque::new();
    let mut t1_init = qfi_retry_t1.into_inner().unwrap_or_default();
    t1_init.sort_by_key(|j| std::cmp::Reverse(j.0.len()));
    if t1_init.len() >= 4 {
        // LPT bin-pack across `2 * max_workers` batches so heavy `tier=2` scripts spread evenly
        // across workers without stalling behind a barrier or piling into one chunk.
        let bw = t1_init.len().min(max_workers * 2).max(1);
        let mut buckets: Vec<Vec<QfBatchJob>> = (0..bw).map(|_| Vec::new()).collect();
        let mut loads: Vec<usize> = vec![0; bw];
        for job in t1_init {
            let b = loads
                .iter()
                .enumerate()
                .min_by_key(|(_, &l)| l)
                .map(|(i, _)| i)
                .unwrap_or(0);
            loads[b] += job.0.len();
            buckets[b].push(job);
        }
        for bucket in buckets {
            if !bucket.is_empty() {
                initial_items.push_back(WorkItem::QfBatch(bucket));
            }
        }
    } else {
        for (script, li, dl, al, vcs) in t1_init {
            initial_items.push_back(WorkItem::Qf { script, li, dl, al, vcs, tier: 2, cap_ms: 1_500 });
        }
    }
    if let Ok(mut fb) = qfi_fallback.lock() {
        for (s, m) in fb.drain(..) {
            if seen_scripts.insert(s.clone()) {
                job_scripts.push((s, m));
            }
        }
    }
    let mut singles = Vec::new();
    for (script, meta) in job_scripts {
        if meta.is_none() {
            initial_items.push_front(WorkItem::All { script, meta });
        } else if matches!(&meta, Some((_, _, _, g)) if g.len() == 1) {
            singles.push((script, meta));
        } else {
            initial_items.push_back(WorkItem::All { script, meta });
        }
    }
    initial_items.extend(singleton_jobs(singles, max_workers));
    let total_init = initial_items.len();
    let qstate = std::sync::Mutex::new(QueueState {
        items: initial_items,
        inflight: 0,
        seen: seen_scripts,
    });
    let qcv = std::sync::Condvar::new();
    let workers = total_init.min(max_workers).max(1);
    thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let item = {
                        let Ok(mut st) = qstate.lock() else {
                            break;
                        };
                        loop {
                            if failed.load(std::sync::atomic::Ordering::Relaxed) {
                                return;
                            }
                            if let Some(it) = st.items.pop_front() {
                                st.inflight += 1;
                                break it;
                            }
                            if st.inflight == 0 {
                                return;
                            }
                            let Ok(guard) = qcv.wait(st) else {
                                return;
                            };
                            st = guard;
                        }
                    };
                    let b = rem_ms();
                    if b == 0 {
                        timed_out.store(true, std::sync::atomic::Ordering::Relaxed);
                        failed.store(true, std::sync::atomic::Ordering::Relaxed);
                        if let Ok(mut st) = qstate.lock() {
                            st.inflight = st.inflight.saturating_sub(1);
                        }
                        qcv.notify_all();
                        return;
                    }
                    let mut spawned: Vec<WorkItem> = Vec::new();
                    match item {
                        WorkItem::QfBatch(bucket) => {
                            // Sound: only `ResetVerdict::Unsat` is retired; any other verdict
                            // falls back to standalone `WorkItem::Qf` (and then `WorkItem::All`).
                            let mut combined = String::new();
                            for (idx, job) in bucket.iter().enumerate() {
                                let q = match render_auflia(&job.0, AufliaCheck::Retry) {
                                    Some((lia, _)) => lia,
                                    None => job.0.clone(),
                                };
                                append_isolated_check(&mut combined, idx, &q, 700);
                            }
                            let verdicts = run_z3_sentinel_script(z3_path, &combined, bucket.len(), b);
                            for ((script, li, dl, al, vcs), v) in bucket.into_iter().zip(verdicts) {
                                if v != ResetVerdict::Unsat {
                                    spawned.push(WorkItem::Qf { script, li, dl, al, vcs, tier: 2, cap_ms: 1_500 });
                                }
                            }
                        }
                        WorkItem::Qf {
                            script,
                            li,
                            dl,
                            al,
                            vcs,
                            tier,
                            cap_ms,
                        } => match run_qf_auflia_first(z3_path, &script, b.min(cap_ms), tier < 2) {
                            Z3Run::Unsat => {}
                            Z3Run::Sat(_) => {
                                if tier == 0 && vcs.len() == 1 {
                                    if let Some(ns) = leaves[li].render_check_qf_inst(&vcs[0], dl, al, 1) {
                                        spawned.push(WorkItem::Qf {
                                            script: ns, li, dl, al, vcs, tier: 1, cap_ms: 250,
                                        });
                                    } else {
                                        let full = leaves[li].render_check_prefix(&vcs, false, dl, al);
                                        spawned.push(WorkItem::All { script: full, meta: Some((li, dl, al, vcs)) });
                                    }
                                } else if tier == 1 && vcs.len() == 1 {
                                    if let Some(ns) = leaves[li].render_check_qf_inst(&vcs[0], dl, al, 2) {
                                        spawned.push(WorkItem::Qf {
                                            script: ns, li, dl, al, vcs, tier: 2, cap_ms: 3_500,
                                        });
                                    } else {
                                        let full = leaves[li].render_check_prefix(&vcs, false, dl, al);
                                        spawned.push(WorkItem::All { script: full, meta: Some((li, dl, al, vcs)) });
                                    }
                                } else {
                                    let full = leaves[li].render_check_prefix(&vcs, false, dl, al);
                                    spawned.push(WorkItem::All { script: full, meta: Some((li, dl, al, vcs)) });
                                }
                            }
                            Z3Run::Timeout | Z3Run::Unknown(_) => {
                                if tier < 2 && vcs.len() == 1 {
                                    let next_tier = tier + 1;
                                    let next_cap = if next_tier == 1 { 250 } else { 3_500 };
                                    if let Some(ns) = leaves[li].render_check_qf_inst(&vcs[0], dl, al, next_tier) {
                                        spawned.push(WorkItem::Qf {
                                            script: ns, li, dl, al, vcs, tier: next_tier, cap_ms: next_cap,
                                        });
                                    } else {
                                        timed_out.store(true, std::sync::atomic::Ordering::Relaxed);
                                        failed.store(true, std::sync::atomic::Ordering::Relaxed);
                                    }
                                } else if cap_ms < 2_500 && b > cap_ms {
                                    spawned.push(WorkItem::Qf {
                                        script, li, dl, al, vcs, tier, cap_ms: b.min(3_500),
                                    });
                                } else {
                                    timed_out.store(true, std::sync::atomic::Ordering::Relaxed);
                                    failed.store(true, std::sync::atomic::Ordering::Relaxed);
                                }
                            }
                        },
                        WorkItem::AllBatch(jobs) => {
                            let mut combined = String::new();
                            for (idx, (script, meta)) in jobs.iter().enumerate() {
                                append_isolated_check(&mut combined, idx, script, all_budget(meta, b));
                            }
                            let results = run_z3_sentinel_script(z3_path, &combined, jobs.len(), b);
                            // These items have already passed exact script deduplication.
                            // All inconclusive results use the original standalone path.
                            if let Ok(mut st) = qstate.lock() {
                                st.inflight = st.inflight.saturating_sub(1);
                                for ((script, meta), v) in jobs.into_iter().zip(results).rev() {
                                    if v != ResetVerdict::Unsat {
                                        st.items.push_front(WorkItem::All { script, meta });
                                    }
                                }
                            }
                            qcv.notify_all();
                            continue;
                        }
                        WorkItem::All { script, meta } => {
                            let batch_b = all_budget(&meta, b);
                            match run_z3(z3_path, &script, batch_b) {
                                Z3Run::Unsat => {}
                                Z3Run::Timeout | Z3Run::Unknown(_) => {
                                    if let Some((li, dl, al, group)) = &meta {
                                        if group.len() >= 4 {
                                            // Fan out timed-out multi-VC `ALL` batches onto the
                                            // work-stealing queue so all workers share the load.
                                            let leaf = &leaves[*li];
                                            let mut singles = Vec::with_capacity(group.len());
                                            let has_pd0_ax = leaf.axioms.iter().take(*al).any(|a| a.contains("probe_dist0"));
                                            for vc in group {
                                                let s_vc = if has_pd0_ax
                                                    && !vc.formula.contains("probe_dist0")
                                                    && !vc.formula.contains("(forall ")
                                                    && !vc.formula.contains("(exists ")
                                                {
                                                    leaf.render_check_pruned(vc, *dl, *al, 3)
                                                } else {
                                                    leaf.render_check_prefix(std::slice::from_ref(vc), false, *dl, *al)
                                                };
                                                singles.push((s_vc, Some((*li, *dl, *al, vec![vc.clone()]))));
                                            }
                                            if let Ok(mut st) = qstate.lock() {
                                                st.inflight = st.inflight.saturating_sub(1);
                                                singles.retain(|(script, _)| st.seen.insert(script.clone()));
                                                for next in singleton_jobs(singles, workers).into_iter().rev() {
                                                    st.items.push_front(next);
                                                }
                                            }
                                            qcv.notify_all();
                                            continue;
                                        }
                                        if prove_scope_group_individually(
                                            z3_path,
                                            &leaves[*li],
                                            group,
                                            *dl,
                                            *al,
                                            &rem_ms,
                                        ) {
                                            if let Ok(mut st) = qstate.lock() {
                                                st.inflight = st.inflight.saturating_sub(1);
                                            }
                                            qcv.notify_all();
                                            continue;
                                        }
                                    }
                                    timed_out.store(true, std::sync::atomic::Ordering::Relaxed);
                                    failed.store(true, std::sync::atomic::Ordering::Relaxed);
                                }
                                Z3Run::Sat(_) => {
                                    // If a pruned singleton returned `sat`, fall back to full unpruned check!
                                    if let Some((li, dl, al, group)) = &meta {
                                        if group.len() == 1
                                            && (group[0].formula.contains("probe_dist0")
                                                || group[0].formula.contains("(exists ")
                                                || leaves[*li].axioms.iter().take(*al).any(|a| a.contains("probe_dist0")))
                                        {
                                            let full = leaves[*li].render_check_prefix(group, false, *dl, *al);
                                            let b2 = rem_ms();
                                            if b2 > 0
                                                && matches!(run_z3(z3_path, &full, b2.min(2_500)), Z3Run::Unsat)
                                            {
                                                if let Ok(mut st) = qstate.lock() {
                                                    st.inflight = st.inflight.saturating_sub(1);
                                                }
                                                qcv.notify_all();
                                                continue;
                                            }
                                        }
                                    }
                                    failed.store(true, std::sync::atomic::Ordering::Relaxed);
                                }
                            }
                        }
                    }
                    if let Ok(mut st) = qstate.lock() {
                        st.inflight = st.inflight.saturating_sub(1);
                        for next in spawned.into_iter().rev() {
                            match &next {
                                WorkItem::All { script, .. } => {
                                    if st.seen.insert(script.clone()) {
                                        st.items.push_front(next);
                                    }
                                }
                                _ => st.items.push_front(next),
                            }
                        }
                    }
                    qcv.notify_all();
                }
            });
        }
    });
    if failed.load(std::sync::atomic::Ordering::Relaxed) {
        if timed_out.load(std::sync::atomic::Ordering::Relaxed) {
            return Some(SmtOutcome::Timeout {
                limit_ms,
                query: representative,
            });
        }
        return None;
    }

    let vac_script = if leaves[0].preconds.is_empty() {
        None
    } else {
        Some(leaves[0].render_vacuity_check())
    };
    let vacuous = match vac_script {
        None => false,
        Some(vs) => {
            let b = rem_ms().min(150);
            if b == 0 {
                return Some(SmtOutcome::Timeout {
                    limit_ms,
                    query: vs,
                });
            }
            match run_z3(z3_path, &vs, b) {
                Z3Run::Unsat => true,
                Z3Run::Sat(_) => false,
                Z3Run::Timeout => {
                    if rem_ms() > 0 && leaves[0].try_prove_preconds_sat(z3_path, &rem_ms) {
                        false
                    } else {
                        return Some(SmtOutcome::Timeout {
                            limit_ms,
                            query: vs,
                        });
                    }
                }
                Z3Run::Unknown(reason) => {
                    if rem_ms() > 0 && leaves[0].try_prove_preconds_sat(z3_path, &rem_ms) {
                        false
                    } else {
                        return Some(SmtOutcome::Unknown { reason, query: vs });
                    }
                }
            }
        }
    };
    Some(SmtOutcome::Proved {
        vacuous_precondition: vacuous,
        termination_proved: all_loops_terminate,
        query: representative,
    })
}

fn prove_scope_group_individually(
    z3_path: &str,
    leaf: &EncodedQuery<'_>,
    group: &[Vc],
    dl: usize,
    al: usize,
    rem_ms: &dyn Fn() -> u64,
) -> bool {
    for vc in group {
        let b = rem_ms();
        if b == 0 {
            return false;
        }
        // Single-VC groups already timed out unpruned; try sound QF universal instantiation
        // and conclusion-guided weakening (mode 1 first for `probe_dist0` VCs, which only need
        // `exists` witnesses and `pow2_ok`, not unrelated `forall` invariants).
        let has_pd0_ax = leaf.axioms.iter().take(al).any(|a| a.contains("probe_dist0"));
        if has_pd0_ax
            && !vc.formula.contains("probe_dist0")
            && !vc.formula.contains("(forall ")
            && !vc.formula.contains("(exists ")
        {
            let b_pd = rem_ms();
            if b_pd > 0 {
                let pd_q = leaf.render_check_pruned(vc, dl, al, 3);
                if matches!(run_z3(z3_path, &pd_q, b_pd.min(600)), Z3Run::Unsat) {
                    continue;
                }
            }
        }
        if group.len() == 1 {
            if let Some(qfi) = leaf.render_check_qf_inst(vc, dl, al, 2) {
                let b_now = rem_ms();
                if b_now == 0 {
                    return false;
                }
                if matches!(run_z3(z3_path, &qfi, b_now.min(1_500)), Z3Run::Unsat) {
                    return true;
                }
            }
            let modes: [u8; 3] = if vc.formula.contains("probe_dist0") {
                [1, 2, 0]
            } else if vc.formula.contains("(exists ") {
                [2, 0, 1]
            } else {
                [0, 2, 1]
            };
            for mode in modes {
                let b_now = rem_ms();
                if b_now == 0 {
                    return false;
                }
                let pruned = leaf.render_check_pruned(vc, dl, al, mode);
                if matches!(run_z3(z3_path, &pruned, b_now.min(1_200)), Z3Run::Unsat) {
                    return true;
                }
            }
            let b_full = rem_ms();
            if b_full == 0 {
                return false;
            }
            let full = leaf.render_check_prefix(std::slice::from_ref(vc), false, dl, al);
            return matches!(run_z3(z3_path, &full, b_full.min(2_500)), Z3Run::Unsat);
        }
        let s = leaf.render_check_prefix(std::slice::from_ref(vc), false, dl, al);
        let cap = if vc.formula.contains("probe_dist0") || vc.formula.contains("(exists ") {
            500
        } else {
            1_800
        };
        match run_z3(z3_path, &s, b.min(cap)) {
            Z3Run::Unsat => continue,
            Z3Run::Timeout | Z3Run::Unknown(_) => {
                // Sound fallback 1: universal instantiation + Skolemization to pure QF_AUFBV.
                if let Some(qfi) = leaf.render_check_qf_inst(vc, dl, al, 2) {
                    let b_q = rem_ms();
                    if b_q == 0 {
                        return false;
                    }
                    if matches!(run_z3(z3_path, &qfi, b_q.min(1_200)), Z3Run::Unsat) {
                        continue;
                    }
                }
                // Sound fallback 2: drop irrelevant quantified antecedents that never
                // participate in proving this VC (weakening assumptions strictly strengthens the VC).
                let modes: [u8; 3] = if vc.formula.contains("probe_dist0") {
                    [1, 2, 0]
                } else if vc.formula.contains("(exists ") {
                    [2, 0, 1]
                } else {
                    [0, 2, 1]
                };
                let mut ok = false;
                for mode in modes {
                    let b2 = rem_ms();
                    if b2 == 0 {
                        return false;
                    }
                    let pruned = leaf.render_check_pruned(vc, dl, al, mode);
                    if matches!(run_z3(z3_path, &pruned, b2.min(1_200)), Z3Run::Unsat) {
                        ok = true;
                        break;
                    }
                }
                if ok {
                    continue;
                }
                return false;
            }
            Z3Run::Sat(_) => return false,
        }
    }
    true
}

fn resolve_z3_bin(explicit: Option<&str>) -> Option<String> {
    if let Some(p) = explicit {
        return std::path::Path::new(p).is_file().then(|| p.to_owned());
    }
    if let Ok(env_p) = std::env::var("SLIME_Z3_BIN") {
        if !env_p.is_empty() && std::path::Path::new(&env_p).is_file() {
            return Some(env_p);
        }
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(if cfg!(windows) { "z3.exe" } else { "z3" });
        if cand.is_file() {
            return Some(cand.to_string_lossy().into_owned());
        }
    }
    None
}

pub(crate) enum Z3RawStatus {
    Unsat,
    Sat,
    Unknown(String),
    Timeout,
}

pub(crate) fn run_z3_raw(z3_path: &str, script: &str, timeout_ms: u64) -> Z3RawStatus {
    // Integer queries share a single proof deadline. Do not add the normal
    // process-exit grace period to their remaining time.
    if timeout_ms == 0 {
        return Z3RawStatus::Timeout;
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    match run_z3_with_deadline(z3_path, script, timeout_ms, Some(deadline)) {
        Z3Run::Unsat => Z3RawStatus::Unsat,
        Z3Run::Sat(_) => Z3RawStatus::Sat,
        Z3Run::Unknown(s) => Z3RawStatus::Unknown(s),
        Z3Run::Timeout => Z3RawStatus::Timeout,
    }
}

enum Z3Run {
    Unsat,
    Sat(String),
    Unknown(String),
    Timeout,
}

fn append_isolated_check(stream: &mut String, idx: usize, script: &str, cap_ms: u64) {
    stream.push_str(&format!("(set-option :timeout {cap_ms})\n"));
    stream.push_str(script);
    stream.push_str(&format!("\n(echo \"__SLIME_QEND_{idx}__\")\n(reset)\n"));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResetVerdict {
    Unsat,
    Sat,
    Other,
}

fn read_solver_output(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<std::io::Result<String>> {
    thread::spawn(move || {
        let mut buf = String::new();
        pipe.read_to_string(&mut buf)?;
        Ok(buf)
    })
}

fn run_z3_sentinel_script(
    z3_path: &str,
    combined: &str,
    count: usize,
    total_budget_ms: u64,
) -> Vec<ResetVerdict> {
    let results = vec![ResetVerdict::Other; count];
    if count == 0 {
        return results;
    }
    let mut child = match Command::new(z3_path)
        .args(["-in", "-smt2"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return results,
    };
    let input = child.stdin.take().map(|mut stdin| {
        let payload = combined.as_bytes().to_vec();
        thread::spawn(move || stdin.write_all(&payload))
    });
    let out_handle = child.stdout.take().map(read_solver_output);
    let err_handle = child.stderr.take().map(read_solver_output);
    let deadline = Instant::now() + Duration::from_millis(total_budget_ms.max(1));
    let mut polls = 0u32;
    let succeeded = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
                thread::sleep(Duration::from_millis(if polls < 25 { 1 } else { 5 }));
                polls = polls.saturating_add(1);
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    let sent = input.and_then(|h| h.join().ok());
    let received = out_handle.and_then(|h| h.join().ok());
    let diagnostics = err_handle.and_then(|h| h.join().ok());
    let (Some(Ok(())), Some(Ok(stdout)), Some(Ok(stderr))) = (sent, received, diagnostics) else {
        return results;
    };
    // Require a clean process and an exact stream of answer/marker pairs.
    // A diagnostic can belong to a shared scope, so discard the entire
    // stream on any framing or process failure. Retry jobs independently.
    if !succeeded || !stderr.is_empty() {
        return results;
    }
    let mut lines = stdout.lines().map(str::trim).filter(|s| !s.is_empty());
    let mut answers = Vec::with_capacity(count);
    for idx in 0..count {
        answers.push(match lines.next() {
            Some("unsat") => ResetVerdict::Unsat,
            Some("sat") => ResetVerdict::Sat,
            Some("unknown") => ResetVerdict::Other,
            _ => return results,
        });
        let Some(line) = lines.next() else {
            return results;
        };
        let marker = line.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(line);
        if marker != format!("__SLIME_QEND_{idx}__") {
            return results;
        }
    }
    if lines.next().is_some() {
        return results;
    }
    answers
}

fn run_z3(z3_path: &str, script: &str, timeout_ms: u64) -> Z3Run {
    run_z3_with_deadline(z3_path, script, timeout_ms, None)
}

fn run_z3_with_deadline(z3_path: &str, script: &str, timeout_ms: u64, deadline: Option<Instant>) -> Z3Run {
    let z3_secs = timeout_ms.div_ceil(1000).max(1);
    let mut child = match Command::new(z3_path)
        .args(["-in", "-smt2", &format!("-T:{z3_secs}")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return Z3Run::Unknown(format!("failed to spawn z3: {e}")),
    };

    // Drain both pipes before sending the query. A malformed script can
    // emit diagnostics before the solver finishes reading stdin.
    let out_handle = child.stdout.take().map(read_solver_output);
    let err_handle = child.stderr.take().map(read_solver_output);
    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Z3Run::Unknown("missing z3 stdin".to_owned());
    };
    let timeout_hdr = format!("(set-option :timeout {timeout_ms})\n");
    if stdin.write_all(timeout_hdr.as_bytes()).is_err() || stdin.write_all(script.as_bytes()).is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return Z3Run::Unknown("failed writing query to z3 stdin".to_owned());
    }
    drop(stdin);

    let deadline = deadline.unwrap_or_else(|| {
        Instant::now() + Duration::from_millis(timeout_ms.saturating_add(250))
    });
    let mut polls = 0u32;
    let succeeded = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = out_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = err_handle {
                        let _ = h.join();
                    }
                    return Z3Run::Timeout;
                }
                thread::sleep(Duration::from_millis(if polls < 25 { 1 } else { 5 }));
                polls = polls.saturating_add(1);
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Z3Run::Unknown(format!("error waiting for z3: {e}"));
            }
        }
    };

    let out = out_handle.and_then(|h| h.join().ok());
    let err = err_handle.and_then(|h| h.join().ok());
    let (Some(Ok(stdout)), Some(Ok(stderr))) = (out, err) else {
        return Z3Run::Unknown("failed reading z3 output".to_owned());
    };
    // A model-free standalone retry must meet the same standard as a batch.
    // Model requests have a distinct protocol below: Z3 can report an
    // unavailable model after UNSAT when a script ends in (get-model).
    if !script.trim_end().ends_with("(get-model)") {
        return match stdout.trim() {
            "unsat" if succeeded && stderr.is_empty() => Z3Run::Unsat,
            "sat" if succeeded && stderr.is_empty() => Z3Run::Sat(stdout),
            "timeout" => Z3Run::Timeout,
            "unknown" => Z3Run::Unknown("z3 returned unknown".to_owned()),
            _ => Z3Run::Unknown(format!("invalid z3 reply: {} {}", stdout.trim(), stderr.trim())),
        };
    }
    let first = stdout.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    match first {
        "unsat" => Z3Run::Unsat,
        "sat" => {
            if stdout.contains("(error ") {
                Z3Run::Unknown(format!("z3 returned error after sat: {}", stdout.trim()))
            } else {
                Z3Run::Sat(stdout)
            }
        }
        "timeout" => Z3Run::Timeout,
        "unknown" => Z3Run::Unknown(if stderr.is_empty() {
            "z3 returned unknown".to_owned()
        } else {
            stderr.trim().to_owned()
        }),
        other => {
            if other.contains("timeout") || stderr.contains("timeout") {
                Z3Run::Timeout
            } else {
                Z3Run::Unknown(format!("unexpected z3 output: {other} {stderr}").trim().to_owned())
            }
        }
    }
}

type IsolatedFailure = (FailureKind, String, Vec<(String, Value)>);

fn isolate_first_failure(
    z3_path: &str,
    encoded: &EncodedQuery,
    vcs: &[Vc],
    is_pre: bool,
    timeout_ms: u64,
    fallback_model: &str,
) -> Option<IsolatedFailure> {
    let mut picked = None;
    let mut symbolic_fallback: Option<IsolatedFailure> = None;
    for vc in vcs {
        let single = encoded.render_check(std::slice::from_ref(vc), is_pre, false);
        if let Z3Run::Sat(model) = run_z3(z3_path, &single, timeout_ms.min(2_500)) {
            let parsed = parse_model_params(encoded.prog, &model, &encoded.params, encoded.ptr_bits, false);
            if parsed.is_some() {
                picked = Some((vc.kind, vc.detail.clone(), parsed));
                break;
            }
            if encoded.params.iter().any(|p| matches!(p.sym, SymVal::Slice { .. })) {
                let small = encoded.render_check_small(std::slice::from_ref(vc), is_pre, 16);
                if let Z3Run::Sat(small_model) = run_z3(z3_path, &small, timeout_ms.min(2_000)) {
                    if let Some(w) = parse_model_params(encoded.prog, &small_model, &encoded.params, encoded.ptr_bits, false) {
                        picked = Some((vc.kind, vc.detail.clone(), Some(w)));
                        break;
                    }
                }
            }
            if symbolic_fallback.is_none() {
                if let Some(w) = parse_model_params(encoded.prog, &model, &encoded.params, encoded.ptr_bits, true) {
                    symbolic_fallback = Some((
                        vc.kind,
                        format!("{} (huge symbolic slice length in witness; not concretely allocated)", vc.detail),
                        w,
                    ));
                }
            }
        }
    }
    if let Some((kind, detail, Some(w))) = picked {
        return Some((kind, detail, w));
    }
    if let Some(sf) = symbolic_fallback {
        return Some(sf);
    }
    // Fall back to combined model if individual isolation timed out or returned unknown.
    let parsed = parse_model_params(encoded.prog, fallback_model, &encoded.params, encoded.ptr_bits, true)?;
    let first_vc = vcs.first()?;
    Some((first_vc.kind, first_vc.detail.clone(), parsed))
}

#[derive(Clone)]
struct Vc {
    kind: FailureKind,
    detail: String,
    formula: String,
    decl_len: usize,
    axiom_len: usize,
}

impl Vc {
    // An unconditional invariant has no outer path predicate. Its universal
    // conclusion can use the same instantiation as (=> true (forall ...)).
    fn guarded_goal(&self) -> Option<(Sexp, Sexp)> {
        let [form]: [Sexp; 1] = parse_sexps(&self.formula).try_into().ok()?;
        let Sexp::List(parts) = form else { return None };
        if matches!(parts.first(), Some(Sexp::Atom(op)) if op == "forall") {
            return Some((Sexp::Atom("true".to_owned()), Sexp::List(parts)));
        }
        let [head, guard, goal]: [Sexp; 3] = parts.try_into().ok()?;
        matches!(head, Sexp::Atom(op) if op == "=>").then_some((guard, goal))
    }
}

#[derive(Clone)]
struct ParamSym {
    name: String,
    ty: Ty,
    is_size: bool,
    /// SMT symbol(s): for slices, `(array_sym, len_sym)`; otherwise single symbol.
    sym: SymVal,
}

#[derive(Clone)]
enum SymVal {
    Scalar(String),
    Slice {
        arrays: Vec<String>,
        len: String,
    },
    Struct { name: String, fields: Vec<(String, SymVal)> },
    Tuple(Vec<SymVal>),
    Option { is_some: String, payload: Box<SymVal> },
    Result { is_ok: String, ok: Box<SymVal>, err: Box<SymVal> },
    Enum { name: String, tag: String, payloads: Vec<Vec<SymVal>> },
}

struct EncodedQuery<'a> {
    prog: &'a VProgram,
    ptr_bits: PointerBits,
    decls: Vec<String>,
    axioms: Vec<String>,
    pre_axiom_len: usize,
    preconds: Vec<String>,
    pre_traps: Vec<Vc>,
    vcs: Vec<Vc>,
    params: Vec<ParamSym>,
    all_loops_terminate: bool,
}

impl<'a> EncodedQuery<'a> {
    fn render_check_small(&self, vcs: &[Vc], is_pre: bool, max_len: u64) -> String {
        let s = self.render_check(vcs, is_pre, true);
        let mut bounds = String::new();
        for p in &self.params {
            if let SymVal::Slice { len, .. } = &p.sym {
                bounds.push_str(&format!(
                    "(assert (bvule {len} (_ bv{max_len} {})))\n",
                    self.ptr_bits.bits()
                ));
            }
        }
        s.replace("(check-sat)\n", &format!("{bounds}(check-sat)\n"))
    }
    fn render_check_qf_group(
        &self,
        vcs: &[Vc],
        decl_len: usize,
        axiom_len: usize,
        cache: &ParsedLeafCache,
    ) -> String {
        let mut out = self.render_qf_scope_prefix(decl_len, axiom_len, vcs, cache);
        if vcs.len() == 1 {
            out.push_str(&format!("(assert (not {}))\n", vcs[0].formula));
        } else {
            let negs: Vec<String> = vcs.iter().map(|v| format!("(not {})", v.formula)).collect();
            out.push_str(&format!("(assert (or {}))\n", negs.join(" ")));
        }
        out.push_str("(check-sat)\n");
        coi_prune_qf_script(&out, &[])
    }

    fn can_qf_inst(&self, vc: &Vc, decl_len: usize) -> bool {
        if self.decls.iter().take(decl_len).any(|d| d.contains("__slime_sk_") || d.contains("__slime_esk_")) {
            return false;
        }
        let Some((_, goal)) = vc.guarded_goal() else {
            return false;
        };
        let (binders, _, _) = peel_forall_guards(&goal, 2);
        !binders.is_empty()
    }

    fn render_qf_scope_prefix(
        &self,
        decl_len: usize,
        axiom_len: usize,
        vcs: &[Vc],
        cache: &ParsedLeafCache,
    ) -> String {
        let concls: Vec<&str> = vcs.iter().map(|v| vc_conclusion(&v.formula)).collect();
        let mut out = String::from("(set-logic QF_AUFBV)\n");
        for d in self.decls.iter().take(decl_len) {
            if d.contains("probe_dist0") || d.contains("dec_val") {
                continue;
            }
            out.push_str(d);
            out.push('\n');
        }
        for (i, a) in self.axioms.iter().take(axiom_len).enumerate() {
            if let Some((sym, qf)) = &cache.chained[i] {
                if !concls.iter().any(|c| c.contains(sym.as_str())) {
                    out.push_str(&format!("(assert (=> {sym} {qf}))\n"));
                    continue;
                }
            }
            if cache.ax_needs_all[i] {
                continue;
            }
            out.push_str("(assert ");
            out.push_str(a);
            out.push_str(")\n");
        }
        for (i, p) in self.preconds.iter().enumerate() {
            if cache.pre_needs_all[i] {
                continue;
            }
            out.push_str("(assert ");
            out.push_str(p);
            out.push_str(")\n");
        }
        out
    }

    fn render_check_qf_group_inst(
        &self,
        vcs: &[Vc],
        decl_len: usize,
        axiom_len: usize,
        cache: &ParsedLeafCache,
    ) -> Option<String> {
        // Sound `QF_AUFBV` retry for quantifier-free VC groups that returned `sat` without any
        // `forall` axioms: instantiate matching 1-binder `forall` axioms at ground array-index
        // terms collected from the VC formulas and QF array-alias equalities.
        let concls: Vec<&str> = vcs.iter().map(|v| vc_conclusion(&v.formula)).collect();
        let ptr_sort = format!("(_ BitVec {})", self.ptr_bits.bits());
        let mut combined_tail = Vec::with_capacity(vcs.len() + 1);
        combined_tail.push(Sexp::Atom("and".to_owned()));
        for vc in vcs {
            if let Some(s) = parse_sexps(&vc.formula).into_iter().next() {
                combined_tail.push(s);
            }
        }
        let (arr_alias, arr_indices) =
            collect_array_index_terms(&self.axioms[..axiom_len], &Sexp::List(combined_tail), &[]);
        let inst_one = |sexp: &Sexp| -> Option<String> {
            let (vars, guards, body) = peel_forall_guards_raw(sexp, 1);
            if vars.len() != 1 || vars[0].1 != ptr_sort {
                return None;
            }
            let full = guards.iter().rev().fold(body.clone(), |acc, g| {
                Sexp::List(vec![Sexp::Atom("=>".to_owned()), g.clone(), acc])
            });
            let mut terms = Vec::new();
            collect_selected_base_arrays(&full, &vars[0].0, &arr_alias, &arr_indices, &mut terms);
            let mut conj = Vec::new();
            for term in terms {
                let s = full.substituted_smt(&vars[0].0, &term);
                if !needs_logic_all(&s) && !conj.contains(&s) {
                    conj.push(s);
                }
            }
            match conj.len() {
                0 => None,
                1 => Some(conj.remove(0)),
                _ => Some(format!("(and {})", conj.join(" "))),
            }
        };
        let mut out = self.render_qf_scope_prefix(decl_len, axiom_len, vcs, cache);
        let mut added = 0usize;
        for (i, ax_opt) in cache.axioms.iter().take(axiom_len).enumerate() {
            if !cache.ax_needs_all[i] {
                continue;
            }
            let Some(ax_sexp) = ax_opt.as_ref() else {
                continue;
            };
            if let Sexp::List(eqp) = &ax_sexp {
                if eqp.len() == 3 && matches!(&eqp[0], Sexp::Atom(op) if op == "=") {
                    if let Sexp::Atom(sym) = &eqp[1] {
                        if (sym.starts_with("inv_")
                            || sym.starts_with("einv_")
                            || sym.starts_with("post_"))
                            && !concls.iter().any(|c| c.contains(sym.as_str()))
                        {
                            if let Sexp::List(andp) = &eqp[2] {
                                if andp.len() == 3
                                    && matches!(&andp[0], Sexp::Atom(op) if op == "and")
                                {
                                    if let Some(inst_s) = inst_one(&andp[2]) {
                                        out.push_str(&format!("(assert (=> {sym} {inst_s}))\n"));
                                        added += 1;
                                    }
                                    continue;
                                }
                            }
                        }
                    }
                }
            }
            if let Some(inst_s) = inst_one(ax_sexp) {
                out.push_str(&format!("(assert {inst_s})\n"));
                added += 1;
            }
        }
        for p in &self.preconds {
            if !needs_logic_all(p) {
                continue;
            }
            if let Some(p_sexp) = parse_sexps(p).into_iter().next() {
                if let Some(inst_s) = inst_one(&p_sexp) {
                    out.push_str(&format!("(assert {inst_s})\n"));
                    added += 1;
                }
            }
        }
        if added == 0 {
            return None;
        }
        if vcs.len() == 1 {
            out.push_str(&format!("(assert (not {}))\n", vcs[0].formula));
        } else {
            let negs: Vec<String> = vcs.iter().map(|v| format!("(not {})", v.formula)).collect();
            out.push_str(&format!("(assert (or {}))\n", negs.join(" ")));
        }
        out.push_str("(check-sat)\n");
        Some(coi_prune_qf_script(&out, &[]))
    }

    fn render_qf_inst_delta(
        &self,
        vc: &Vc,
        axiom_len: usize,
        cache: &ParsedLeafCache,
    ) -> Option<String> {
        let (hyp, goal) = vc.guarded_goal()?;
        let (sk_binders, sk_guards, cur) = peel_forall_guards(&goal, 2);
        if sk_binders.is_empty() {
            return None;
        }
        let concl_exists = parse_single_exists(cur);
        let concl_str = vc_conclusion(&vc.formula);
        let concl_uses_f0 = concl_str.contains("_f0_") || concl_str.contains("_d0_");
        let concl_uses_f12 = concl_str.contains("_f1_")
            || concl_str.contains("_f2_")
            || concl_str.contains("_d1_")
            || concl_str.contains("_d2_");
        let drop_disjoint = concl_uses_f0 != concl_uses_f12;
        let is_disjoint = |s: &str| -> bool {
            if !drop_disjoint {
                return false;
            }
            let has_f0 = s.contains("_f0_") || s.contains("_d0_");
            let has_f12 = s.contains("_f1_")
                || s.contains("_f2_")
                || s.contains("_d1_")
                || s.contains("_d2_");
            (concl_uses_f0 && has_f12 && !has_f0) || (concl_uses_f12 && has_f0)
        };
        let mut extra_decls: Vec<String> = Vec::new();
        let mut extra_asserts: Vec<String> = Vec::new();
        let mut exists_witnesses: Vec<String> = Vec::new();
        let mut next_esk = 0usize;

        let inst_forall = |sexp: &Sexp| -> Option<String> {
            let (vars, guards, body) = peel_forall_guards_raw(sexp, sk_binders.len());
            if vars.is_empty() {
                return None;
            }
            let full = guards.iter().rev().fold(body.clone(), |acc, g| {
                Sexp::List(vec![Sexp::Atom("=>".to_owned()), g.clone(), acc])
            });
            if vars.len() == sk_binders.len()
                && vars.iter().zip(&sk_binders).all(|((_, vt), (_, st, _))| vt == st)
            {
                let mut conj = Vec::new();
                let mut inst1 = full.clone();
                for ((v, _), (_, _, sk)) in vars.iter().zip(&sk_binders) {
                    inst1 = sexp_subst(&inst1, v, sk);
                }
                let s1 = inst1.to_smt();
                if !needs_logic_all(&s1) {
                    conj.push(s1);
                }
                if vars.len() == 2 && vars[0].1 == vars[1].1 {
                    let s2 = sexp_subst(
                        &sexp_subst(&full, &vars[0].0, &sk_binders[1].2),
                        &vars[1].0,
                        &sk_binders[0].2,
                    )
                    .to_smt();
                    if !needs_logic_all(&s2) {
                        conj.push(s2);
                    }
                }
                return match conj.len() {
                    0 => None,
                    1 => Some(conj.remove(0)),
                    _ => Some(format!("(and {})", conj.join(" "))),
                };
            }
            if vars.len() == 1 {
                let mut conj = Vec::new();
                for (_, st, sk) in &sk_binders {
                    if &vars[0].1 == st {
                        let s = full.substituted_smt(&vars[0].0, sk);
                        if !needs_logic_all(&s) && !conj.contains(&s) {
                            conj.push(s);
                        }
                    }
                }
                return match conj.len() {
                    0 => None,
                    1 => Some(conj.remove(0)),
                    _ => Some(format!("(and {})", conj.join(" "))),
                };
            }
            None
        };

        let mut try_skolem_exists = |sexp: &Sexp, sym_guard: Option<&str>| {
            let Some((_, ref want_sort, _)) = concl_exists else {
                return;
            };
            if sk_binders.len() != 1 {
                return;
            }
            let (vars, mut guards, mut body) = peel_forall_guards_raw(sexp, 1);
            if vars.len() != 1 || vars[0].1 != sk_binders[0].1 {
                return;
            }
            while let Sexp::List(imp) = body {
                if imp.len() == 3 && matches!(&imp[0], Sexp::Atom(op) if op == "=>") {
                    guards.push(imp[1].clone());
                    body = &imp[2];
                } else {
                    break;
                }
            }
            let Some((ev, esort, ebody)) = parse_single_exists(body) else {
                return;
            };
            if &esort != want_sort {
                return;
            }
            let sk0 = &sk_binders[0].2;
            let esk = format!("__slime_esk_{next_esk}");
            next_esk += 1;
            let mut hyps = Vec::new();
            if let Some(sg) = sym_guard {
                hyps.push(sg.to_owned());
            }
            for g in guards {
                let gs = g.substituted_smt(&vars[0].0, sk0);
                if needs_logic_all(&gs) {
                    return;
                }
                hyps.push(gs);
            }
            let bs = sexp_subst(ebody, &vars[0].0, sk0).substituted_smt(&ev, &esk);
            if needs_logic_all(&bs) {
                return;
            }
            extra_decls.push(format!("(declare-const {esk} {esort})"));
            if hyps.is_empty() {
                extra_asserts.push(format!("(assert {bs})"));
            } else if hyps.len() == 1 {
                extra_asserts.push(format!("(assert (=> {} {bs}))", hyps[0]));
            } else {
                extra_asserts.push(format!("(assert (=> (and {}) {bs}))", hyps.join(" ")));
            }
            exists_witnesses.push(esk);
        };

        let mut body_out = String::new();
        let skip_insts =
            concl_exists.is_none() && !concl_str.contains("select ") && !concl_str.contains("store ");
        for (i, a) in self.axioms.iter().take(axiom_len).enumerate() {
            if skip_insts {
                break;
            }
            if !cache.ax_needs_all[i] {
                continue;
            }
            let Some(ax_sexp) = cache.axioms[i].as_ref() else {
                continue;
            };
            if let Sexp::List(eqp) = &ax_sexp {
                if eqp.len() == 3 && matches!(&eqp[0], Sexp::Atom(op) if op == "=") {
                    if let Sexp::Atom(sym) = &eqp[1] {
                        if (sym.starts_with("inv_")
                            || sym.starts_with("einv_")
                            || sym.starts_with("post_"))
                            && !concl_str.contains(sym.as_str())
                        {
                            if let Sexp::List(andp) = &eqp[2] {
                                if andp.len() == 3
                                    && matches!(&andp[0], Sexp::Atom(op) if op == "and")
                                {
                                    let body_s = andp[2].to_smt();
                                    if needs_logic_all(&body_s) && !is_disjoint(&body_s) {
                                        if let Some(inst_s) = inst_forall(&andp[2]) {
                                            body_out.push_str(&format!(
                                                "(assert (=> {sym} {inst_s}))\n"
                                            ));
                                        } else {
                                            try_skolem_exists(&andp[2], Some(sym));
                                        }
                                    }
                                    continue;
                                }
                            }
                        }
                    }
                }
            }
            if !is_disjoint(a) {
                if let Some(inst_s) = inst_forall(ax_sexp) {
                    body_out.push_str(&format!("(assert {inst_s})\n"));
                } else {
                    try_skolem_exists(ax_sexp, None);
                }
            }
        }
        for (i, p) in self.preconds.iter().enumerate() {
            if skip_insts {
                break;
            }
            if !cache.pre_needs_all[i] || is_disjoint(p) {
                continue;
            }
            if let Some(p_sexp) = cache.preconds[i].as_ref() {
                if let Some(inst_s) = inst_forall(p_sexp) {
                    body_out.push_str(&format!("(assert {inst_s})\n"));
                } else {
                    try_skolem_exists(p_sexp, None);
                }
            }
        }
        let hyp_s = hyp.to_smt();
        if needs_logic_all(&hyp_s) {
            return None;
        }
        for g in &sk_guards {
            let gs = g.to_smt();
            if needs_logic_all(&gs) {
                return None;
            }
            body_out.push_str(&format!("(assert {gs})\n"));
        }
        let body_s = if let Some((ev, esort, ebody)) = concl_exists {
            let mut cands = exists_witnesses;
            collect_store_index_witnesses(&vc.formula, &self.axioms[..axiom_len], &esort, self.ptr_bits.bits(), &mut cands);
            if cands.is_empty() {
                return None;
            }
            let mut disj = Vec::with_capacity(cands.len());
            for w in &cands {
                let mut instantiated = ebody.clone();
                for (qv, _, sk) in &sk_binders {
                    instantiated = sexp_subst(&instantiated, qv, sk);
                }
                instantiated = sexp_subst(&instantiated, &ev, w);
                let ws = instantiated.to_smt();
                if !needs_logic_all(&ws) {
                    disj.push(ws);
                }
            }
            match disj.len() {
                0 => return None,
                1 => disj.remove(0),
                _ => format!("(or {})", disj.join(" ")),
            }
        } else {
            let mut body_node = cur.clone();
            for (qv, _, sk) in &sk_binders {
                body_node = sexp_subst(&body_node, qv, sk);
            }
            let s = body_node.to_smt();
            if needs_logic_all(&s) {
                return None;
            }
            s
        };
        let mut out = String::new();
        for (_, qsort, sk) in &sk_binders {
            out.push_str(&format!("(declare-const {sk} {qsort})\n"));
        }
        for ed in extra_decls {
            out.push_str(&ed);
            out.push('\n');
        }
        out.push_str(&body_out);
        for ea in extra_asserts {
            out.push_str(&ea);
            out.push('\n');
        }
        out.push_str(&format!("(assert {hyp_s})\n(assert (not {body_s}))\n"));
        Some(out)
    }

    fn render_check_qf_inst(
        &self,
        vc: &Vc,
        decl_len: usize,
        axiom_len: usize,
        tier: u8,
    ) -> Option<String> {
        // Sound first-order logic reduction for 1- or 2-binder nested `forall` (including
        // `forall x. G1(x) => forall y. G2(x, y) => R` and `forall x. G(x) => exists y. B(x, y)`):
        // Skolemize outer `forall` binder(s) to `__slime_sk_0`, `__slime_sk_1`, assert their guards,
        // and apply universal instantiation (`∀x. P(x) ⊢ P(c)`) to matching antecedent `forall`s.
        let (hyp, goal) = vc.guarded_goal()?;
        let (sk_binders, sk_guards, cur) = peel_forall_guards(&goal, 2);
        if sk_binders.is_empty() {
            return None;
        }
        let concl_exists = parse_single_exists(cur);
        let concl_str = vc_conclusion(&vc.formula);
        let concl_uses_f0 = concl_str.contains("_f0_") || concl_str.contains("_d0_");
        let concl_uses_f12 = concl_str.contains("_f1_")
            || concl_str.contains("_f2_")
            || concl_str.contains("_d1_")
            || concl_str.contains("_d2_");
        let drop_disjoint = concl_uses_f0 != concl_uses_f12;
        let is_disjoint = |s: &str| -> bool {
            if !drop_disjoint {
                return false;
            }
            let has_f0 = s.contains("_f0_") || s.contains("_d0_");
            let has_f12 = s.contains("_f1_")
                || s.contains("_f2_")
                || s.contains("_d1_")
                || s.contains("_d2_");
            (concl_uses_f0 && has_f12 && !has_f0) || (concl_uses_f12 && has_f0)
        };
        let ptr_bits = self.ptr_bits.bits();
        let ptr_sort = format!("(_ BitVec {ptr_bits})");
        let (arr_alias, arr_indices) = if tier >= 1 {
            collect_array_index_terms(&self.axioms[..axiom_len], cur, &sk_binders)
        } else {
            (BTreeMap::new(), BTreeMap::new())
        };

        let mut extra_decls: Vec<String> = Vec::new();
        let mut extra_asserts: Vec<String> = Vec::new();
        let mut exists_witnesses: Vec<String> = Vec::new();
        let mut next_esk = 0usize;

        let inst_forall = |sexp: &Sexp| -> Option<String> {
            let (vars, guards, body) = peel_forall_guards_raw(sexp, 2);
            if vars.is_empty() {
                return None;
            }
            let wrap_guards = |inner: Sexp| -> Sexp {
                guards.iter().rev().fold(inner, |acc, g| {
                    Sexp::List(vec![Sexp::Atom("=>".to_owned()), g.clone(), acc])
                })
            };
            let full = wrap_guards(body.clone());
            // Match either exact arity (1->1, 2->2 at `(sk0, sk1)` — plus symmetric `(sk1, sk0)`)
            // or 1-binder antecedent at each matching `sk_i` plus ground array-index E-matching terms.
            if vars.len() == sk_binders.len()
                && vars.iter().zip(&sk_binders).all(|((_, vt), (_, st, _))| vt == st)
            {
                let mut conj = Vec::new();
                let mut inst1 = full.clone();
                for ((v, _), (_, _, sk)) in vars.iter().zip(&sk_binders) {
                    inst1 = sexp_subst(&inst1, v, sk);
                }
                let s1 = inst1.to_smt();
                if !needs_logic_all(&s1) {
                    conj.push(s1);
                }
                if vars.len() == 2 && vars[0].1 == vars[1].1 {
                    let inst2 = sexp_subst(
                        &sexp_subst(&full, &vars[0].0, &sk_binders[1].2),
                        &vars[1].0,
                        &sk_binders[0].2,
                    );
                    let s2 = inst2.to_smt();
                    if !needs_logic_all(&s2) {
                        conj.push(s2);
                    }
                    if tier >= 2 && vars[0].1 == ptr_sort {
                        let mut extra_terms = Vec::new();
                        collect_selected_base_arrays(&full, &vars[0].0, &arr_alias, &arr_indices, &mut extra_terms);
                        collect_selected_base_arrays(&full, &vars[1].0, &arr_alias, &arr_indices, &mut extra_terms);
                        for term in extra_terms
                            .into_iter()
                            .filter(|t| !sk_binders.iter().any(|(_, _, s)| s == t))
                            .take(2)
                        {
                            for (_, _, sk) in &sk_binders {
                                for (a, b) in [(sk.as_str(), term.as_str()), (term.as_str(), sk.as_str())] {
                                    let s = sexp_subst(&full, &vars[0].0, a).substituted_smt(&vars[1].0, b);
                                    if !needs_logic_all(&s) && !conj.contains(&s) {
                                        conj.push(s);
                                    }
                                }
                            }
                        }
                    }
                }
                if tier >= 1 && vars.len() == 1 && vars[0].1 == ptr_sort {
                    let mut extra_terms = Vec::new();
                    collect_selected_base_arrays(&full, &vars[0].0, &arr_alias, &arr_indices, &mut extra_terms);
                    if tier >= 2 {
                        collect_bvult_hi_minus_one(&full, &vars[0].0, ptr_bits, &mut extra_terms);
                    }
                    for term in extra_terms {
                        let s = full.substituted_smt(&vars[0].0, &term);
                        if !needs_logic_all(&s) && !conj.contains(&s) {
                            conj.push(s);
                        }
                    }
                }
                return match conj.len() {
                    0 => None,
                    1 => Some(conj.remove(0)),
                    _ => Some(format!("(and {})", conj.join(" "))),
                };
            }
            if vars.len() == 1 {
                let mut conj = Vec::new();
                for (_, st, sk) in &sk_binders {
                    if &vars[0].1 == st {
                        let s = full.substituted_smt(&vars[0].0, sk);
                        if !needs_logic_all(&s) && !conj.contains(&s) {
                            conj.push(s);
                        }
                    }
                }
                if tier >= 1 && vars[0].1 == ptr_sort {
                    let mut extra_terms = Vec::new();
                    collect_selected_base_arrays(&full, &vars[0].0, &arr_alias, &arr_indices, &mut extra_terms);
                    if tier >= 2 {
                        collect_bvult_hi_minus_one(&full, &vars[0].0, ptr_bits, &mut extra_terms);
                    }
                    for term in extra_terms {
                        let s = full.substituted_smt(&vars[0].0, &term);
                        if !needs_logic_all(&s) && !conj.contains(&s) {
                            conj.push(s);
                        }
                    }
                }
                return match conj.len() {
                    0 => None,
                    1 => Some(conj.remove(0)),
                    _ => Some(format!("(and {})", conj.join(" "))),
                };
            }
            if tier >= 2
                && vars.len() == 2
                && sk_binders.len() == 1
                && vars[0].1 == ptr_sort
                && vars[1].1 == ptr_sort
                && sk_binders[0].1 == ptr_sort
            {
                let sk0 = &sk_binders[0].2;
                let mut extra_terms = Vec::new();
                collect_selected_base_arrays(&full, &vars[0].0, &arr_alias, &arr_indices, &mut extra_terms);
                collect_selected_base_arrays(&full, &vars[1].0, &arr_alias, &arr_indices, &mut extra_terms);
                let mut conj = Vec::new();
                for term in extra_terms.into_iter().take(3) {
                    if &term == sk0 {
                        continue;
                    }
                    for (a, b) in [(sk0.as_str(), term.as_str()), (term.as_str(), sk0.as_str())] {
                        let s = sexp_subst(&full, &vars[0].0, a).substituted_smt(&vars[1].0, b);
                        if !needs_logic_all(&s) && !conj.contains(&s) {
                            conj.push(s);
                        }
                    }
                }
                return match conj.len() {
                    0 => None,
                    1 => Some(conj.remove(0)),
                    _ => Some(format!("(and {})", conj.join(" "))),
                };
            }
            None
        };

        let mut try_skolem_exists = |sexp: &Sexp, sym_guard: Option<&str>| {
            let Some((_, ref want_sort, _)) = concl_exists else {
                return;
            };
            if sk_binders.len() != 1 {
                return;
            }
            let (vars, mut guards, mut body) = peel_forall_guards_raw(sexp, 1);
            if vars.len() != 1 || vars[0].1 != sk_binders[0].1 {
                return;
            }
            while let Sexp::List(imp) = body {
                if imp.len() == 3 && matches!(&imp[0], Sexp::Atom(op) if op == "=>") {
                    guards.push(imp[1].clone());
                    body = &imp[2];
                } else {
                    break;
                }
            }
            let Some((ev, esort, ebody)) = parse_single_exists(body) else {
                return;
            };
            if &esort != want_sort {
                return;
            }
            let sk0 = &sk_binders[0].2;
            let esk = format!("__slime_esk_{next_esk}");
            next_esk += 1;
            let mut hyps = Vec::new();
            if let Some(sg) = sym_guard {
                hyps.push(sg.to_owned());
            }
            for g in guards {
                let gs = g.substituted_smt(&vars[0].0, sk0);
                if needs_logic_all(&gs) {
                    return;
                }
                hyps.push(gs);
            }
            let bs = sexp_subst(ebody, &vars[0].0, sk0).substituted_smt(&ev, &esk);
            if needs_logic_all(&bs) {
                return;
            }
            extra_decls.push(format!("(declare-const {esk} {esort})"));
            if hyps.is_empty() {
                extra_asserts.push(format!("(assert {bs})"));
            } else if hyps.len() == 1 {
                extra_asserts.push(format!("(assert (=> {} {bs}))", hyps[0]));
            } else {
                extra_asserts.push(format!("(assert (=> (and {}) {bs}))", hyps.join(" ")));
            }
            exists_witnesses.push(esk);
        };

        let mut out = String::new();
        out.push_str("(set-logic QF_AUFBV)\n");
        for (_, qsort, sk) in &sk_binders {
            out.push_str(&format!("(declare-const {sk} {qsort})\n"));
        }
        for d in self.decls.iter().take(decl_len) {
            if d.contains("probe_dist0") || d.contains("dec_val") {
                continue;
            }
            if sk_binders.iter().any(|(_, _, sk)| d.contains(sk.as_str())) {
                return None;
            }
            out.push_str(d);
            out.push('\n');
        }
        let mut body_out = String::new();
        for a in self.axioms.iter().take(axiom_len) {
            if let Some(ax_sexp) = parse_sexps(a).into_iter().next() {
                if let Sexp::List(eqp) = &ax_sexp {
                    if eqp.len() == 3 && matches!(&eqp[0], Sexp::Atom(op) if op == "=") {
                        if let Sexp::Atom(sym) = &eqp[1] {
                            if (sym.starts_with("inv_")
                                || sym.starts_with("einv_")
                                || sym.starts_with("post_"))
                                && !concl_str.contains(sym.as_str())
                            {
                                if let Sexp::List(andp) = &eqp[2] {
                                    if andp.len() == 3
                                        && matches!(&andp[0], Sexp::Atom(op) if op == "and")
                                    {
                                        let body_s = andp[2].to_smt();
                                        let prev_s = andp[1].to_smt();
                                        if needs_logic_all(&body_s) {
                                            if !needs_logic_all(&prev_s) {
                                                body_out.push_str(&format!(
                                                    "(assert (=> {sym} {prev_s}))\n"
                                                ));
                                            }
                                            if !is_disjoint(&body_s) {
                                                if let Some(inst_s) = inst_forall(&andp[2]) {
                                                    body_out.push_str(&format!(
                                                        "(assert (=> {sym} {inst_s}))\n"
                                                    ));
                                                } else {
                                                    try_skolem_exists(&andp[2], Some(sym));
                                                }
                                            }
                                            continue;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if needs_logic_all(a) {
                    if !is_disjoint(a) {
                        if let Some(inst_s) = inst_forall(&ax_sexp) {
                            body_out.push_str(&format!("(assert {inst_s})\n"));
                        } else {
                            try_skolem_exists(&ax_sexp, None);
                        }
                    }
                    continue;
                }
            }
            if needs_logic_all(a) {
                continue;
            }
            body_out.push_str(&format!("(assert {a})\n"));
        }
        for p in &self.preconds {
            if needs_logic_all(p) {
                if !is_disjoint(p) {
                    if let Some(p_sexp) = parse_sexps(p).into_iter().next() {
                        if let Some(inst_s) = inst_forall(&p_sexp) {
                            body_out.push_str(&format!("(assert {inst_s})\n"));
                        } else {
                            try_skolem_exists(&p_sexp, None);
                        }
                    }
                }
                continue;
            }
            body_out.push_str(&format!("(assert {p})\n"));
        }
        let hyp_s = hyp.to_smt();
        if needs_logic_all(&hyp_s) {
            return None;
        }
        for g in &sk_guards {
            let gs = g.to_smt();
            if needs_logic_all(&gs) {
                return None;
            }
            body_out.push_str(&format!("(assert {gs})\n"));
        }
        let body_s = if let Some((ev, esort, ebody)) = concl_exists {
            // Also offer ground store indices & loop scalar consts of matching sort as sound witness candidates.
            let mut cands = exists_witnesses;
            collect_store_index_witnesses(&vc.formula, &self.axioms[..axiom_len], &esort, self.ptr_bits.bits(), &mut cands);
            if cands.is_empty() {
                return None;
            }
            let mut disj = Vec::with_capacity(cands.len());
            for w in &cands {
                let mut instantiated = ebody.clone();
                for (qv, _, sk) in &sk_binders {
                    instantiated = sexp_subst(&instantiated, qv, sk);
                }
                instantiated = sexp_subst(&instantiated, &ev, w);
                let ws = instantiated.to_smt();
                if !needs_logic_all(&ws) {
                    disj.push(ws);
                }
            }
            match disj.len() {
                0 => return None,
                1 => disj.remove(0),
                _ => format!("(or {})", disj.join(" ")),
            }
        } else {
            let mut body_node = cur.clone();
            for (qv, _, sk) in &sk_binders {
                body_node = sexp_subst(&body_node, qv, sk);
            }
            let s = body_node.to_smt();
            if needs_logic_all(&s) {
                return None;
            }
            s
        };
        for ed in extra_decls {
            out.push_str(&ed);
            out.push('\n');
        }
        out.push_str(&body_out);
        for ea in extra_asserts {
            out.push_str(&ea);
            out.push('\n');
        }
        out.push_str(&format!("(assert {hyp_s})\n(assert (not {body_s}))\n(check-sat)\n"));
        Some(coi_prune_qf_script(&out, &[]))
    }

    fn render_check_pruned(&self, vc: &Vc, decl_len: usize, axiom_len: usize, mode: u8) -> String {
        // Sound premise weakening for a timed-out single VC:
        // - mode 0: keep `probe_dist0` only if VC uses it; drop unrelated slice-field quantifiers
        //   (determined strictly from the VC conclusion) and quadratic nested `forall`s.
        // - mode 1: also drop non-`exists` `forall` preconditions and `inv_*` `forall` conjuncts
        //   when proving a `probe_dist0` VC (or drop all `probe_dist0` axioms otherwise).
        // - mode 3: force-keep `probe_dist0` axioms while applying mode-1 `forall` weakening
        //   (proves quantifier-free corollaries of `probe_dist0` invariants like `hole != scan`).
        let uses_pd0 = vc.formula.contains("probe_dist0") || mode == 3;
        let eff_mode = if mode == 3 { 1 } else { mode };
        let vc_has_nested_fa = vc.formula.matches("(forall ").count() >= 2;
        let concl = vc_conclusion(&vc.formula);
        let concl_uses_f0 = concl.contains("_f0_") || concl.contains("_d0_");
        let concl_uses_f12 = concl.contains("_f1_")
            || concl.contains("_f2_")
            || concl.contains("_d1_")
            || concl.contains("_d2_");
        let drop_disjoint = concl_uses_f0 != concl_uses_f12;
        let is_disjoint_quant = |s: &str| -> bool {
            if !drop_disjoint {
                return false;
            }
            let has_f0 = s.contains("_f0_") || s.contains("_d0_");
            let has_f12 = s.contains("_f1_")
                || s.contains("_f2_")
                || s.contains("_d1_")
                || s.contains("_d2_");
            (concl_uses_f0 && has_f12 && !has_f0) || (concl_uses_f12 && has_f0)
        };
        let mut out = String::new();
        out.push_str("(set-logic ALL)\n");
        for d in self.decls.iter().take(decl_len) {
            if !uses_pd0 && d.contains("probe_dist0") {
                continue;
            }
            out.push_str(d);
            out.push('\n');
        }
        for a in self.axioms.iter().take(axiom_len) {
            if !uses_pd0 && a.contains("probe_dist0") && a.starts_with("(forall ((a (Array") {
                continue;
            }
            if let Some(weaker) = weaken_chained_hyp_mode(a, uses_pd0, eff_mode, eff_mode == 0 && !vc_has_nested_fa, &is_disjoint_quant) {
                out.push_str("(assert ");
                out.push_str(&weaker);
                out.push_str(")\n");
                continue;
            }
            out.push_str("(assert ");
            out.push_str(a);
            out.push_str(")\n");
        }
        for p in &self.preconds {
            if !uses_pd0 && p.contains("probe_dist0") {
                continue;
            }
            if is_disjoint_quant(p) && (p.contains("(forall ") || p.contains("(exists ")) {
                continue;
            }
            if eff_mode == 0 && !vc_has_nested_fa && p.matches("(forall ").count() >= 2 {
                continue;
            }
            if eff_mode == 1 && uses_pd0 && p.contains("(forall ") {
                continue;
            }
            if eff_mode == 2
                && ((p.contains("(exists ")
                    && !p.contains("(forall ")
                    && vc.formula.contains("(forall "))
                    || (p.contains("(forall ") && !p.contains("(exists ")))
            {
                continue;
            }
            out.push_str("(assert ");
            out.push_str(p);
            out.push_str(")\n");
        }
        out.push_str(&format!("(assert (not {}))\n(check-sat)\n", vc.formula));
        out
    }

    fn render_check_prefix(&self, vcs: &[Vc], is_pre: bool, decl_len: usize, axiom_len: usize) -> String {
        let mut uses_pd0 = vcs.iter().any(|v| v.formula.contains("probe_dist0"))
            || (!is_pre && self.preconds.iter().any(|p| p.contains("probe_dist0")));
        let mut rendered_axioms: Vec<String> = Vec::with_capacity(axiom_len);
        for a in self.axioms.iter().take(axiom_len) {
            if !uses_pd0 && a.contains("probe_dist0") {
                if a.starts_with("(forall ((a (Array") {
                    continue;
                }
                if let Some(weaker) = weaken_chained_hyp_mode(a, false, 2, false, &|_| false) {
                    rendered_axioms.push(weaker);
                    continue;
                }
                uses_pd0 = true;
            }
            rendered_axioms.push(a.clone());
        }
        if uses_pd0 {
            // Restore any skipped `probe_dist0` decl/axioms if an un-weakenable non-`inv` axiom used it.
            rendered_axioms.clear();
            rendered_axioms.extend(self.axioms.iter().take(axiom_len).cloned());
        }
        let uses_quant = vcs.iter().any(|v| needs_logic_all(&v.formula))
            || rendered_axioms.iter().any(|a| needs_logic_all(a))
            || (!is_pre && self.preconds.iter().any(|p| needs_logic_all(p)));
        let mut out = String::new();
        out.push_str(if uses_quant {
            "(set-logic ALL)\n"
        } else {
            "(set-logic QF_AUFBV)\n"
        });
        for d in self.decls.iter().take(decl_len) {
            if !uses_pd0 && d.contains("probe_dist0") {
                continue;
            }
            out.push_str(d);
            out.push('\n');
        }
        for a in &rendered_axioms {
            out.push_str("(assert ");
            out.push_str(a);
            out.push_str(")\n");
        }
        if !is_pre {
            for p in &self.preconds {
                out.push_str("(assert ");
                out.push_str(p);
                out.push_str(")\n");
            }
        }
        if vcs.is_empty() {
            out.push_str("(assert false)\n");
        } else if vcs.len() == 1 {
            out.push_str(&format!("(assert (not {}))\n", vcs[0].formula));
        } else {
            let negs: Vec<String> = vcs.iter().map(|v| format!("(not {})", v.formula)).collect();
            out.push_str(&format!("(assert (or {}))\n", negs.join(" ")));
        }
        out.push_str("(check-sat)\n");
        coi_prune_qf_script(&out, &[])
    }

    fn render_check(&self, vcs: &[Vc], is_pre: bool, include_axioms: bool) -> String {
        let mut out = String::new();
        out.push_str("(set-option :produce-models true)\n");
        let (max_dl, max_al) = if is_pre && !vcs.is_empty() {
            (
                vcs.iter()
                    .map(|v| v.decl_len.min(self.decls.len()))
                    .max()
                    .unwrap_or(self.decls.len()),
                vcs.iter()
                    .map(|v| v.axiom_len.min(self.axioms.len()))
                    .max()
                    .unwrap_or(self.axioms.len()),
            )
        } else {
            (self.decls.len(), self.axioms.len())
        };
        let uses_quant = vcs.iter().any(|v| needs_logic_all(&v.formula))
            || self.axioms.iter().take(max_al).any(|a| needs_logic_all(a))
            || (!is_pre && self.preconds.iter().any(|p| needs_logic_all(p)));
        out.push_str(if uses_quant {
            "(set-logic ALL)\n"
        } else {
            "(set-logic QF_AUFBV)\n"
        });
        for d in self.decls.iter().take(max_dl) {
            out.push_str(d);
            out.push('\n');
        }
        for a in self.axioms.iter().take(max_al) {
            out.push_str("(assert ");
            out.push_str(a);
            out.push_str(")\n");
        }
        let _ = include_axioms;
        if !is_pre {
            for p in &self.preconds {
                out.push_str("(assert ");
                out.push_str(p);
                out.push_str(")\n");
            }
        }
        if vcs.is_empty() {
            out.push_str("(assert false)\n");
        } else {
            let negs: Vec<String> = vcs.iter().map(|v| format!("(not {})", v.formula)).collect();
            if negs.len() == 1 {
                out.push_str(&format!("(assert {})\n", negs[0]));
            } else {
                out.push_str(&format!("(assert (or {}))\n", negs.join(" ")));
            }
        }
        out.push_str("(check-sat)\n(get-model)\n");
        out
    }

    fn render_vacuity_check(&self) -> String {
        let mut out = String::new();
        let uses_quant = self.axioms.iter().any(|a| needs_logic_all(a))
            || self.preconds.iter().any(|p| needs_logic_all(p));
        out.push_str(if uses_quant {
            "(set-logic ALL)\n"
        } else {
            "(set-logic QF_AUFBV)\n"
        });
        for d in &self.decls {
            out.push_str(d);
            out.push('\n');
        }
        for a in &self.axioms {
            out.push_str("(assert ");
            out.push_str(a);
            out.push_str(")\n");
        }
        for p in &self.preconds {
            out.push_str("(assert ");
            out.push_str(p);
            out.push_str(")\n");
        }
        out.push_str("(check-sat)\n");
        out
    }

    /// Entry conditions for both vacuity checks and witness generation.
    /// Includes all axioms emitted while encoding
    /// `requires` (`..self.pre_axiom_len`), any transitive `(= sym rhs)` / `(=> sym rhs)` axiom
    /// definitions referenced by `self.preconds`, and any referenced `probe_dist0` / `dec_val`
    /// axioms. A witness must also bind inputs unused by the preconditions.
    fn precondition_query(&self, bind_inputs: bool) -> (String, Vec<String>) {
        let pre_len = self.pre_axiom_len.min(self.axioms.len());
        let mut need: BTreeSet<&str> = BTreeSet::new();
        let mut stack: Vec<&str> = Vec::new();
        let mut keep_ax: Vec<bool> = vec![false; self.axioms.len()];
        fn add_idents<'s>(s: &'s str, need: &mut BTreeSet<&'s str>, stack: &mut Vec<&'s str>) {
            for_each_smt_ident(s, |id| {
                if need.insert(id) {
                    stack.push(id);
                }
            });
        }
        for p in &self.preconds {
            add_idents(p, &mut need, &mut stack);
        }
        for (i, a) in self.axioms.iter().enumerate().take(pre_len) {
            keep_ax[i] = true;
            add_idents(a, &mut need, &mut stack);
        }
        let mut defs: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (i, a) in self.axioms.iter().enumerate().skip(pre_len) {
            if let Some(sym) = a
                .strip_prefix("(= ")
                .or_else(|| a.strip_prefix("(=> "))
                .and_then(|r| r.split_once(' '))
                .map(|(s, _)| s)
            {
                defs.entry(sym).or_default().push(i);
            }
        }
        let mut kept_pd0 = false;
        let mut kept_dec = false;
        while let Some(sym) = stack.pop() {
            if !kept_pd0 && sym.contains("probe_dist0") {
                kept_pd0 = true;
                for (i, a) in self.axioms.iter().enumerate().skip(pre_len) {
                    if !keep_ax[i] && a.contains("probe_dist0") {
                        keep_ax[i] = true;
                        add_idents(a, &mut need, &mut stack);
                    }
                }
            }
            if !kept_dec && sym.contains("dec_val") {
                kept_dec = true;
                for (i, a) in self.axioms.iter().enumerate().skip(pre_len) {
                    if !keep_ax[i] && a.contains("dec_val") {
                        keep_ax[i] = true;
                        add_idents(a, &mut need, &mut stack);
                    }
                }
            }
            if let Some(idxs) = defs.get(sym) {
                for &i in idxs {
                    if !keep_ax[i] {
                        keep_ax[i] = true;
                        add_idents(&self.axioms[i], &mut need, &mut stack);
                    }
                }
            }
        }
        if bind_inputs {
            for param in &self.params {
                match &param.sym {
                    SymVal::Scalar(name) => { need.insert(name); }
                    SymVal::Slice { arrays, len } => {
                        need.insert(len);
                        need.extend(arrays.iter().map(String::as_str));
                    }
                    _ => {}
                }
            }
        }
        let mut base = String::from("(set-option :smt.mbqi true)\n(set-logic ALL)\n");
        let mut len_consts: Vec<String> = Vec::new();
        for d in &self.decls {
            let keep = (kept_pd0 && d.contains("probe_dist0"))
                || (kept_dec && d.contains("dec_val"))
                || d.strip_prefix("(declare-const ")
                    .and_then(|r| r.split_once(' '))
                    .is_some_and(|(name, rest)| {
                        if !need.contains(name) {
                            return false;
                        }
                        if name.contains("_len_") && rest.starts_with("(_ BitVec 64)") {
                            len_consts.push(name.to_owned());
                        }
                        true
                    });
            if keep {
                base.push_str(d);
                base.push('\n');
            }
        }
        for (i, a) in self.axioms.iter().enumerate() {
            if keep_ax[i] {
                base.push_str("(assert ");
                base.push_str(a);
                base.push_str(")\n");
            }
        }
        for p in &self.preconds {
            base.push_str("(assert ");
            base.push_str(p);
            base.push_str(")\n");
        }
        (base, len_consts)
    }

    /// Pinning lengths can witness non-vacuity only on explicit SAT.
    /// UNSAT or unknown on these stronger queries says nothing about vacuity.
    fn try_prove_preconds_sat(&self, z3_path: &str, rem_ms: &dyn Fn() -> u64) -> bool {
        let (base, len_consts) = self.precondition_query(false);
        let pin_sizes: &[u64] = if len_consts.is_empty() { &[0] } else { &[2, 4] };
        let b = rem_ms().min(600);
        if b == 0 {
            return false;
        }
        let found = std::sync::atomic::AtomicBool::new(false);
        thread::scope(|s| {
            let handles: Vec<_> = pin_sizes
                .iter()
                .map(|&sz| {
                    let base_ref = &base;
                    let len_ref = &len_consts;
                    let found_ref = &found;
                    s.spawn(move || {
                        if found_ref.load(std::sync::atomic::Ordering::Relaxed) {
                            return;
                        }
                        let mut script = base_ref.clone();
                        if sz > 0 {
                            for name in len_ref {
                                script.push_str(&format!("(assert (= {name} (_ bv{sz} 64)))\n"));
                            }
                        }
                        script.push_str("(check-sat)\n");
                        if matches!(run_z3(z3_path, &script, b), Z3Run::Sat(_)) {
                            found_ref.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                    })
                })
                .collect();
            for h in handles {
                let _ = h.join();
            }
        });
        found.load(std::sync::atomic::Ordering::Relaxed)
    }
}

struct Encoder<'a> {
    prog: &'a VProgram,
    next_id: usize,
    decls: Vec<String>,
    axioms: Vec<String>,
    dec_val_emitted: bool,
    probe_dist0_emitted: BTreeSet<u16>,
    preconds: Vec<String>,
    pre_traps: Vec<Vc>,
    vcs: Vec<Vc>,
    all_loops_terminate: bool,
    inline_stack: Vec<String>,
    split_choices: Option<Vec<bool>>,
    share_guarded_stores: bool,
    split_in_loop: bool,
    branch_idx: usize,
    first_unsplit_branch: Option<usize>,
}

impl<'a> Encoder<'a> {
    fn new(prog: &'a VProgram) -> Self {
        Self {
            prog,
            next_id: 0,
            decls: Vec::new(),
            axioms: Vec::new(),
            dec_val_emitted: false,
            probe_dist0_emitted: BTreeSet::new(),
            preconds: Vec::new(),
            pre_traps: Vec::new(),
            vcs: Vec::new(),
            all_loops_terminate: true,
            inline_stack: Vec::new(),
            split_choices: None,
            share_guarded_stores: false,
            split_in_loop: false,
            branch_idx: 0,
            first_unsplit_branch: None,
        }
    }

    fn new_split(prog: &'a VProgram, choices: Vec<bool>) -> Self {
        let mut s = Self::new(prog);
        s.split_choices = Some(choices);
        // Only share if a loop-bearing conditional independently requires
        // a split. Keep the original branch fallback on all other programs.
        s.share_guarded_stores = prog.target.body.iter().any(|stmt| {
            matches!(stmt, VStmt::If { then_body, else_body, .. }
                if stmts_have_loop(then_body) || stmts_have_loop(else_body))
        });
        s
    }

    fn push_vc(&mut self, kind: FailureKind, detail: String, formula: String) {
        self.vcs.push(Vc {
            kind,
            detail,
            formula,
            decl_len: self.decls.len(),
            axiom_len: self.axioms.len(),
        });
    }

    fn push_pre_trap(&mut self, kind: FailureKind, detail: String, formula: String) {
        self.pre_traps.push(Vc {
            kind,
            detail,
            formula,
            decl_len: self.decls.len(),
            axiom_len: self.axioms.len(),
        });
    }

    fn fresh(&mut self, prefix: &str) -> String {
        let id = self.next_id;
        self.next_id += 1;
        format!("{prefix}_{id}")
    }

    fn ptr_w(&self) -> u16 {
        self.prog.ptr_bits.bits()
    }

    fn bv_sort(&self, bits: u16) -> String {
        format!("(_ BitVec {bits})")
    }

    fn bv_lit(&self, val: u128, bits: u16) -> String {
        let mask = if bits == 128 { u128::MAX } else { (1u128 << bits) - 1 };
        format!("(_ bv{} {bits})", val & mask)
    }

    fn declare_sym(&mut self, ty: &Ty, hint: &str) -> Result<SymVal, String> {
        match ty {
            Ty::Unit => Ok(SymVal::Scalar("true".to_owned())),
            Ty::Bool => {
                let s = self.fresh(hint);
                self.decls.push(format!("(declare-const {s} Bool)"));
                Ok(SymVal::Scalar(s))
            }
            Ty::Int { bits, .. } => {
                let s = self.fresh(hint);
                self.decls.push(format!("(declare-const {s} {})", self.bv_sort(*bits)));
                Ok(SymVal::Scalar(s))
            }
            Ty::Slice(elem) => {
                let sorts = slice_elem_sorts(elem)?;
                let pw = self.ptr_w();
                let mut arrays = Vec::with_capacity(sorts.len());
                for (fi, esort) in sorts.iter().enumerate() {
                    let name = if sorts.len() == 1 {
                        self.fresh(&format!("{hint}_data"))
                    } else {
                        self.fresh(&format!("{hint}_f{fi}"))
                    };
                    self.decls.push(format!(
                        "(declare-const {name} (Array {} {esort}))",
                        self.bv_sort(pw)
                    ));
                    arrays.push(name);
                }
                let len = self.fresh(&format!("{hint}_len"));
                self.decls
                    .push(format!("(declare-const {len} {})", self.bv_sort(pw)));
                Ok(SymVal::Slice { arrays, len })
            }
            Ty::Tuple(ts) => {
                let mut parts = Vec::new();
                for (i, t) in ts.iter().enumerate() {
                    parts.push(self.declare_sym(t, &format!("{hint}_t{i}"))?);
                }
                Ok(SymVal::Tuple(parts))
            }
            Ty::Struct(name) => {
                let def = self
                    .prog
                    .structs
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("unknown struct `{name}`"))?;
                let mut fields = Vec::new();
                for (k, ft) in &def.fields {
                    fields.push((k.clone(), self.declare_sym(ft, &format!("{hint}_{k}"))?));
                }
                Ok(SymVal::Struct {
                    name: name.clone(),
                    fields,
                })
            }
            Ty::Option(inner) => {
                let is_some = self.fresh(&format!("{hint}_is_some"));
                self.decls.push(format!("(declare-const {is_some} Bool)"));
                let payload = self.declare_sym(inner, &format!("{hint}_val"))?;
                Ok(SymVal::Option {
                    is_some,
                    payload: Box::new(payload),
                })
            }
            Ty::Result(ok, err) => {
                let is_ok = self.fresh(&format!("{hint}_is_ok"));
                self.decls.push(format!("(declare-const {is_ok} Bool)"));
                let ok_s = self.declare_sym(ok, &format!("{hint}_ok"))?;
                let err_s = self.declare_sym(err, &format!("{hint}_err"))?;
                Ok(SymVal::Result {
                    is_ok,
                    ok: Box::new(ok_s),
                    err: Box::new(err_s),
                })
            }
            Ty::Enum(name) => {
                let def = self
                    .prog
                    .enums
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("unknown enum `{name}`"))?;
                let tag = self.fresh(&format!("{hint}_tag"));
                self.decls.push(format!("(declare-const {tag} (_ BitVec 32))"));
                self.axioms
                    .push(format!("(bvult {tag} (_ bv{} 32))", def.variants.len()));
                let mut payloads = Vec::new();
                for v in &def.variants {
                    let mut ps = Vec::new();
                    for (pi, pt) in v.payload.iter().enumerate() {
                        ps.push(self.declare_sym(pt, &format!("{hint}_{}_{pi}", v.name))?);
                    }
                    payloads.push(ps);
                }
                Ok(SymVal::Enum {
                    name: name.clone(),
                    tag,
                    payloads,
                })
            }
        }
    }

    fn ensure_dec_val_axioms(&mut self) {
        if self.dec_val_emitted {
            return;
        }
        self.dec_val_emitted = true;
        let pw = self.ptr_w();
        self.decls.push(format!(
            "(declare-fun dec_val ((Array (_ BitVec {pw}) (_ BitVec 8)) Int Int) Int)"
        ));
        self.axioms.push(format!(
            "(forall ((a (Array (_ BitVec {pw}) (_ BitVec 8))) (s Int)) (= (dec_val a s s) 0))"
        ));
        self.axioms.push(format!(
            "(forall ((a (Array (_ BitVec {pw}) (_ BitVec 8))) (s Int) (e Int)) (=> (<= s e) (= (dec_val a s (+ e 1)) (+ (* 10 (dec_val a s e)) (- (bv2int (select a ((_ int2bv {pw}) e))) 48)))))"
        ));
    }

    fn ensure_probe_dist0_axioms(&mut self) -> String {
        let fname = "probe_dist0_32".to_owned();
        if !self.probe_dist0_emitted.insert(32) {
            return fname;
        }
        let pw = self.ptr_w();
        let arr_sort = format!("(Array (_ BitVec {pw}) (_ BitVec 32))");
        let one = self.bv_lit(1, pw);
        let zero = self.bv_lit(0, pw);
        let cap_max = self.bv_lit(1u128 << 31, pw);
        let pow2_ok = format!(
            "(and (bvugt len {zero}) (bvule len {cap_max}) (= (bvand len (bvsub len {one})) {zero}) (bvult pos len))"
        );
        let has_target = format!(
            "(exists ((e (_ BitVec {pw}))) (and (bvult e len) (= (select a e) t)))"
        );
        self.decls.push(format!(
            "(declare-fun {fname} ({arr_sort} (_ BitVec {pw}) (_ BitVec {pw}) (_ BitVec 32)) (_ BitVec {pw}))"
        ));
        let d = format!("({fname} a len pos t)");
        // Conservative definitional spec: unique minimum cyclic offset k < len matching target.
        self.axioms.push(format!(
            "(forall ((a {arr_sort}) (len (_ BitVec {pw})) (pos (_ BitVec {pw})) (t (_ BitVec 32))) (! (=> (and {pow2_ok} {has_target}) (and (bvult {d} len) (= (select a (bvand (bvadd pos {d}) (bvsub len {one}))) t) (forall ((j (_ BitVec {pw}))) (=> (bvult j {d}) (distinct (select a (bvand (bvadd pos j) (bvsub len {one}))) t))))) :pattern ({d})))",
        ));
        // Derived step lemma (pure consequence of minimality): advancing past a non-match decrements d by 1.
        let next_pos = format!("(bvand (bvadd pos {one}) (bvsub len {one}))");
        self.axioms.push(format!(
            "(forall ((a {arr_sort}) (len (_ BitVec {pw})) (pos (_ BitVec {pw})) (t (_ BitVec 32))) (! (=> (and {pow2_ok} {has_target} (distinct (select a pos) t)) (and (bvugt {d} {zero}) (= ({fname} a len {next_pos} t) (bvsub {d} {one})))) :pattern ({d})))",
        ));
        // Derived frame lemma: overwriting a non-target slot with a non-target value preserves probe_dist0.
        self.axioms.push(format!(
            "(forall ((a {arr_sort}) (len (_ BitVec {pw})) (pos (_ BitVec {pw})) (t (_ BitVec 32)) (idx (_ BitVec {pw})) (v (_ BitVec 32))) (! (=> (and (distinct (select a idx) t) (distinct v t)) (= ({fname} (store a idx v) len pos t) {d})) :pattern (({fname} (store a idx v) len pos t))))",
        ));
        fname
    }

    fn encode_function(&mut self, f: &VFunction) -> Result<EncodedQuery<'a>, String> {
        let mut params = Vec::new();
        let mut env = BTreeMap::new();
        let mut var_tys = BTreeMap::new();
        for p in &f.params {
            let sym = self.declare_sym(&p.ty, &format!("p_{}", sanitize_ident(&p.name)))?;
            env.insert(p.name.clone(), sym.clone());
            var_tys.insert(p.name.clone(), p.ty.clone());
            params.push(ParamSym {
                name: p.name.clone(),
                ty: p.ty.clone(),
                is_size: p.is_size,
                sym,
            });
        }
        let old_env = env.clone();

        // Preconditions (check traps under earlier conjuncts).
        let mut acc_pre = "true".to_owned();
        for req in &f.contract.requires {
            let mut traps = Vec::new();
            let val = self.enc_expr(req, &env, &old_env, &acc_pre, &mut traps)?;
            for (k, d, cond) in traps {
                self.push_pre_trap(k, d, format!("(=> {acc_pre} {cond})"));
            }
            let b = val.as_scalar()?;
            self.preconds.push(b.clone());
            acc_pre = if acc_pre == "true" { b } else { format!("(and {acc_pre} {b})") };
        }
        let pre_axiom_len = self.axioms.len();

        // Execute body symbolically with explicit path condition and early returns.
        let mut state = ExecState {
            env,
            var_tys,
            old_env,
            active: "true".to_owned(),
            returns: Vec::new(),
        };
        self.exec_stmts(&f.body, &mut state, false)?;
        if let Some(tail) = &f.tail {
            let v = self.enc_expr_in(tail, &mut state)?;
            if state.active != "false" {
                state.returns.push((state.active.clone(), v, state.env.clone()));
                state.active = "false".to_owned();
            }
        } else if state.active != "false" {
            state.returns.push((
                state.active.clone(),
                SymVal::Scalar("true".to_owned()),
                state.env.clone(),
            ));
            state.active = "false".to_owned();
        }

        // Postconditions on EVERY return path, each clause bound to its own binder and chained sequentially.
        for (ret_cond, ret_val, post_env) in state.returns {
            let mut post_hyp = ret_cond.clone();
            for (idx, ens) in f.contract.ensures.iter().enumerate() {
                let binder = f
                    .contract
                    .ensures_binders
                    .get(idx)
                    .unwrap_or(&f.contract.ensures_binder);
                let mut penv = post_env.clone();
                penv.insert(binder.clone(), ret_val.clone());
                let mut traps = Vec::new();
                let ev = self.enc_expr(ens, &penv, &state.old_env, &post_hyp, &mut traps)?;
                for (k, d, cond) in traps {
                    self.push_vc(
                        FailureKind::ContractTrap,
                        format!("ensures trap ({}): {d}", k.as_str()),
                        format!("(=> {post_hyp} {cond})"),
                    );
                }
                let eb = ev.as_scalar()?;
                self.push_vc(
                    FailureKind::PostconditionViolated,
                    "ensures postcondition violated".to_owned(),
                    format!("(=> {ret_cond} {eb})"),
                );
                post_hyp = self.bind_bool(and_bool(&post_hyp, &eb), "post");
            }
        }

        Ok(EncodedQuery {
            prog: self.prog,
            ptr_bits: self.prog.ptr_bits,
            decls: std::mem::take(&mut self.decls),
            axioms: std::mem::take(&mut self.axioms),
            pre_axiom_len,
            preconds: std::mem::take(&mut self.preconds),
            pre_traps: std::mem::take(&mut self.pre_traps),
            vcs: std::mem::take(&mut self.vcs),
            params,
            all_loops_terminate: self.all_loops_terminate,
        })
    }

    fn bind_bool(&mut self, expr: String, hint: &str) -> String {
        if expr.len() <= 48 || expr == "true" || expr == "false" {
            return expr;
        }
        let name = self.fresh(hint);
        self.decls.push(format!("(declare-const {name} Bool)"));
        self.axioms.push(format!("(= {name} {expr})"));
        name
    }

    fn bind_sym(&mut self, sym: SymVal, ty: &Ty, hint: &str) -> Result<SymVal, String> {
        match (sym, ty) {
            (SymVal::Scalar(s), Ty::Bool) if s.len() > 48 => {
                let name = self.fresh(hint);
                self.decls.push(format!("(declare-const {name} Bool)"));
                self.axioms.push(format!("(= {name} {s})"));
                Ok(SymVal::Scalar(name))
            }
            (SymVal::Scalar(s), Ty::Int { bits, .. }) if s.len() > 48 => {
                let name = self.fresh(hint);
                self.decls
                    .push(format!("(declare-const {name} {})", self.bv_sort(*bits)));
                self.axioms.push(format!("(= {name} {s})"));
                Ok(SymVal::Scalar(name))
            }
            (SymVal::Slice { arrays, len }, Ty::Slice(elem)) => {
                let pw = self.ptr_w();
                let sorts = slice_elem_sorts(elem)?;
                let mut bound_arrays = Vec::with_capacity(arrays.len());
                for (fi, (arr, esort)) in arrays.into_iter().zip(sorts).enumerate() {
                    if arr.len() > 48 {
                        let name = self.fresh(&format!("{hint}_d{fi}"));
                        self.decls.push(format!(
                            "(declare-const {name} (Array {} {esort}))",
                            self.bv_sort(pw)
                        ));
                        self.axioms.push(format!("(= {name} {arr})"));
                        bound_arrays.push(name);
                    } else {
                        bound_arrays.push(arr);
                    }
                }
                let len = if len.len() > 48 {
                    let name = self.fresh(&format!("{hint}_l"));
                    self.decls
                        .push(format!("(declare-const {name} {})", self.bv_sort(pw)));
                    self.axioms.push(format!("(= {name} {len})"));
                    name
                } else {
                    len
                };
                Ok(SymVal::Slice {
                    arrays: bound_arrays,
                    len,
                })
            }
            (SymVal::Tuple(xs), Ty::Tuple(ts)) => {
                let mut out = Vec::with_capacity(xs.len());
                for (i, (x, t)) in xs.into_iter().zip(ts).enumerate() {
                    out.push(self.bind_sym(x, t, &format!("{hint}_t{i}"))?);
                }
                Ok(SymVal::Tuple(out))
            }
            (SymVal::Struct { name, fields }, Ty::Struct(sname)) => {
                let sdef = self
                    .prog
                    .structs
                    .get(sname)
                    .cloned()
                    .ok_or_else(|| format!("unknown struct `{sname}`"))?;
                let mut out = Vec::with_capacity(fields.len());
                for (k, fv) in fields {
                    let fty = sdef
                        .fields
                        .iter()
                        .find(|(n, _)| n == &k)
                        .map(|(_, t)| t.clone())
                        .ok_or_else(|| format!("unknown field `{k}` on `{sname}`"))?;
                    out.push((k.clone(), self.bind_sym(fv, &fty, &format!("{hint}_{k}"))?));
                }
                Ok(SymVal::Struct { name, fields: out })
            }
            (other, _) => Ok(other),
        }
    }

    fn exec_stmts(
        &mut self,
        stmts: &[VStmt],
        state: &mut ExecState,
        in_loop: bool,
    ) -> Result<(), String> {
        for s in stmts {
            if state.active == "false" {
                break;
            }
            self.exec_stmt(s, state, in_loop)?;
        }
        Ok(())
    }

    fn exec_scoped_stmts(
        &mut self,
        stmts: &[VStmt],
        state: &mut ExecState,
        in_loop: bool,
    ) -> Result<(), String> {
        let mut shadowed: BTreeMap<String, (Option<SymVal>, Option<Ty>)> = BTreeMap::new();
        let res = (|| -> Result<(), String> {
            for s in stmts {
                if state.active == "false" {
                    break;
                }
                if let VStmt::Let { name, .. } = s {
                    shadowed
                        .entry(name.clone())
                        .or_insert_with(|| (state.env.get(name).cloned(), state.var_tys.get(name).cloned()));
                }
                self.exec_stmt(s, state, in_loop)?;
            }
            Ok(())
        })();
        for (k, (prev_v, prev_t)) in shadowed {
            match prev_v {
                Some(v) => {
                    state.env.insert(k.clone(), v);
                }
                None => {
                    state.env.remove(&k);
                }
            }
            match prev_t {
                Some(t) => {
                    state.var_tys.insert(k, t);
                }
                None => {
                    state.var_tys.remove(&k);
                }
            }
        }
        res
    }

    fn exec_stmt(
        &mut self,
        stmt: &VStmt,
        state: &mut ExecState,
        in_loop: bool,
    ) -> Result<(), String> {
        match stmt {
            VStmt::Let { name, ty, init } => {
                let raw = self.enc_expr_in(init, state)?;
                let v = self.bind_sym(raw, ty, &format!("let_{}", sanitize_ident(name)))?;
                state.env.insert(name.clone(), v);
                state.var_tys.insert(name.clone(), ty.clone());
                Ok(())
            }
            VStmt::Assign { target, value } => {
                let v = self.enc_expr_in(value, state)?;
                let updated = self.write_target_sym(target, v, state)?;
                let root = target.root_var().to_owned();
                let bound = if let Some(rty) = state.var_tys.get(&root).cloned() {
                    self.bind_sym(updated, &rty, &format!("st_{}", sanitize_ident(&root)))?
                } else {
                    updated
                };
                state.env.insert(root, bound);
                Ok(())
            }
            VStmt::If {
                cond,
                then_body,
                else_body,
            } => {
                let c_raw = self.enc_expr_in(cond, state)?.as_scalar()?;
                let c = self.bind_bool(c_raw, "cond");
                let pre_active = self.bind_bool(state.active.clone(), "act");

                // A straight-line store before a loop should not double
                // every subsequent loop obligation. Encode both guards
                // and join the written values using the exact ITE below.
                let share = self.share_guarded_stores && !in_loop
                    && then_body.iter().chain(else_body).all(|stmt| {
                        matches!(stmt, VStmt::Let { .. } | VStmt::Assign { .. })
                    });
                let should_split = self.split_choices.is_some()
                    && !share
                    && (!in_loop || self.split_in_loop)
                    && (stmts_mutate_slice(then_body, &state.var_tys)
                        || stmts_mutate_slice(else_body, &state.var_tys)
                        || stmts_have_loop(then_body)
                        || stmts_have_loop(else_body));
                if should_split {
                    let bidx = self.branch_idx;
                    self.branch_idx += 1;
                    let take_then = match self.split_choices.as_ref().and_then(|cs| cs.get(bidx)) {
                        Some(&v) => v,
                        None => {
                            if self.first_unsplit_branch.is_none() {
                                self.first_unsplit_branch = Some(bidx);
                            }
                            false
                        }
                    };
                    if take_then {
                        state.active = self.bind_bool(and_bool(&pre_active, &c), "tact");
                        return self.exec_scoped_stmts(then_body, state, in_loop);
                    }
                    state.active = self.bind_bool(and_bool(&pre_active, &format!("(not {c})")), "eact");
                    return self.exec_scoped_stmts(else_body, state, in_loop);
                }

                let pre_env = state.env.clone();

                let mut then_st = ExecState {
                    env: pre_env.clone(),
                    var_tys: state.var_tys.clone(),
                    old_env: state.old_env.clone(),
                    active: self.bind_bool(and_bool(&pre_active, &c), "tact"),
                    returns: Vec::new(),
                };
                self.exec_scoped_stmts(then_body, &mut then_st, in_loop)?;

                let mut else_st = ExecState {
                    env: pre_env,
                    var_tys: state.var_tys.clone(),
                    old_env: state.old_env.clone(),
                    active: self.bind_bool(and_bool(&pre_active, &format!("(not {c})")), "eact"),
                    returns: Vec::new(),
                };
                self.exec_scoped_stmts(else_body, &mut else_st, in_loop)?;

                state.returns.extend(then_st.returns);
                state.returns.extend(else_st.returns);
                let merged_active = self.bind_bool(or_bool(&then_st.active, &else_st.active), "mact");
                // Merge variables present in both branches using exact ITEs.
                let mut merged = state.env.clone();
                let keys: Vec<String> = merged.keys().cloned().collect();
                for k in keys {
                    if let (Some(tv), Some(ev)) = (then_st.env.get(&k), else_st.env.get(&k)) {
                        let m = if then_st.active == "false" {
                            ev.clone()
                        } else if else_st.active == "false" {
                            tv.clone()
                        } else {
                            ite_sym(&c, tv, ev)?
                        };
                        let bound = if let Some(kty) = state.var_tys.get(&k).cloned() {
                            self.bind_sym(m, &kty, &format!("phi_{}", sanitize_ident(&k)))?
                        } else {
                            m
                        };
                        merged.insert(k, bound);
                    }
                }
                state.env = merged;
                state.active = merged_active;
                Ok(())
            }
            VStmt::While {
                cond,
                invariants,
                decreases,
                body,
            } => {
                if invariants.is_empty() {
                    return Err("unbounded `while` loop requires `invariant` clause for solver proof".to_owned());
                }
                if contains_break_or_continue(body) {
                    return Err("`break`/`continue` inside `while` loop requires explicit exit-invariant desugaring".to_owned());
                }
                let modified = collect_modified_vars(body);
                self.encode_hoare_loop(cond, invariants, decreases.as_ref(), body, &modified, state)
            }
            VStmt::ForRange {
                var,
                ty,
                start,
                end,
                inclusive,
                invariants,
                decreases,
                body,
            } => {
                if invariants.is_empty() {
                    return Err("unbounded `for` loop requires `invariant` clause for solver proof".to_owned());
                }
                if contains_break_or_continue(body) {
                    return Err("`break`/`continue` inside `for` loop requires explicit exit-invariant desugaring".to_owned());
                }
                let start_v = self.enc_expr_in(start, state)?;
                let end_v = self.enc_expr_in(end, state)?;
                let saved_var = state.env.get(var).cloned();
                let saved_var_ty = state.var_tys.get(var).cloned();
                let end_var = self.fresh("__for_end");
                state.env.insert(var.clone(), start_v);
                state.var_tys.insert(var.clone(), ty.clone());
                state.env.insert(end_var.clone(), end_v);
                state.var_tys.insert(end_var.clone(), ty.clone());
                let mut modified = collect_modified_vars(body);
                modified.insert(var.clone());

                let bits = match ty {
                    Ty::Int { bits, .. } => *bits,
                    _ => self.ptr_w(),
                };
                let cond_op = if *inclusive { VBinOp::Le } else { VBinOp::Lt };
                let cond_e = VExpr::new(
                    VExprKind::Binary {
                        op: cond_op,
                        lhs: Box::new(VExpr::new(VExprKind::Var(var.clone()), ty.clone())),
                        rhs: Box::new(VExpr::new(VExprKind::Var(end_var.clone()), ty.clone())),
                    },
                    Ty::Bool,
                );
                let inc_stmt = VStmt::Assign {
                    target: AssignTarget::Var(var.clone()),
                    value: VExpr::new(
                        VExprKind::Binary {
                            op: VBinOp::Add,
                            lhs: Box::new(VExpr::new(VExprKind::Var(var.clone()), ty.clone())),
                            rhs: Box::new(VExpr::new(
                                VExprKind::Lit(Value::Int {
                                    signed: matches!(ty, Ty::Int { signed: true, .. }),
                                    bits,
                                    val: 1,
                                    is_size: bits == self.ptr_w(),
                                }),
                                ty.clone(),
                            )),
                        },
                        ty.clone(),
                    ),
                };
                let mut step_body = body.clone();
                if !*inclusive {
                    step_body.push(inc_stmt);
                } else {
                    // For inclusive `lo..=hi`, only increment when `var < end_var` so `MAX..=MAX` never overflows.
                    step_body.push(VStmt::If {
                        cond: VExpr::new(
                            VExprKind::Binary {
                                op: VBinOp::Lt,
                                lhs: Box::new(VExpr::new(VExprKind::Var(var.clone()), ty.clone())),
                                rhs: Box::new(VExpr::new(VExprKind::Var(end_var.clone()), ty.clone())),
                            },
                            Ty::Bool,
                        ),
                        then_body: vec![inc_stmt],
                        else_body: Vec::new(),
                    });
                }
                let default_dec = decreases.clone().unwrap_or_else(|| {
                    VExpr::new(
                        VExprKind::Binary {
                            op: VBinOp::Sub,
                            lhs: Box::new(VExpr::new(VExprKind::Var(end_var.clone()), ty.clone())),
                            rhs: Box::new(VExpr::new(VExprKind::Var(var.clone()), ty.clone())),
                        },
                        ty.clone(),
                    )
                });
                let cont_filter = if *inclusive {
                    Some((var.clone(), end_var.clone()))
                } else {
                    None
                };
                let loop_res = self.encode_hoare_loop_ex(
                    &cond_e,
                    invariants,
                    Some(&default_dec),
                    &step_body,
                    &modified,
                    cont_filter.as_ref().map(|(a, b)| (a.as_str(), b.as_str())),
                    state,
                );
                state.env.remove(&end_var);
                state.var_tys.remove(&end_var);
                match saved_var {
                    Some(v) => {
                        state.env.insert(var.clone(), v);
                    }
                    None => {
                        state.env.remove(var);
                    }
                }
                match saved_var_ty {
                    Some(t) => {
                        state.var_tys.insert(var.clone(), t);
                    }
                    None => {
                        state.var_tys.remove(var);
                    }
                }
                loop_res
            }
            VStmt::Return(opt) => {
                let v = match opt {
                    Some(e) => self.enc_expr_in(e, state)?,
                    None => SymVal::Scalar("true".to_owned()),
                };
                if state.active != "false" {
                    state.returns.push((state.active.clone(), v, state.env.clone()));
                    state.active = "false".to_owned();
                }
                Ok(())
            }
            VStmt::Assert(cond) => {
                let c = self.enc_expr_in(cond, state)?.as_scalar()?;
                self.push_vc(
                    FailureKind::AssertionFailed,
                    "assert may evaluate to false".to_owned(),
                    implies(&state.active, &c),
                );
                Ok(())
            }
            VStmt::Expr(e) => {
                let _ = self.enc_expr_in(e, state)?;
                Ok(())
            }
            VStmt::Break | VStmt::Continue => {
                Err("unstructured break/continue not supported in SMT loop encoder".to_owned())
            }
        }
    }

    fn encode_hoare_loop(
        &mut self,
        cond: &VExpr,
        invariants: &[VExpr],
        decreases: Option<&VExpr>,
        body: &[VStmt],
        modified: &BTreeSet<String>,
        state: &mut ExecState,
    ) -> Result<(), String> {
        self.encode_hoare_loop_ex(cond, invariants, decreases, body, modified, None, state)
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_hoare_loop_ex(
        &mut self,
        cond: &VExpr,
        invariants: &[VExpr],
        decreases: Option<&VExpr>,
        body: &[VStmt],
        modified: &BTreeSet<String>,
        inclusive_stop: Option<(&str, &str)>,
        state: &mut ExecState,
    ) -> Result<(), String> {
        let entry_active = self.bind_bool(state.active.clone(), "lentry");

        // 1. Initiation: pre & entry_active => each invariant (plus no traps).
        for (i, inv) in invariants.iter().enumerate() {
            let iv = self.enc_expr_in(inv, state)?.as_scalar()?;
            self.push_vc(
                FailureKind::LoopInvariantViolated,
                format!("loop invariant #{i} failed on entry"),
                implies(&entry_active, &iv),
            );
        }

        let full_modified = collect_whole_modified_vars(body);
        let slice_field_mods = collect_modified_slice_fields(body);

        // 2. Havoc modified variables for arbitrary iteration state using exact tracked `Ty`.
        // Element-only slice writes never change `.len()`; tuple-field writes (`s[i].k = v`)
        // preserve every unmodified field array verbatim (zero frame quantifiers needed).
        let havoc_env = self.havoc_loop_env(
            &state.env,
            &state.var_tys,
            modified,
            &full_modified,
            &slice_field_mods,
            "loop",
        )?;

        // Build assumption of invariants at arbitrary iteration.
        let mut inv_hyp = "true".to_owned();
        for inv in invariants {
            let mut traps = Vec::new();
            let iv = self.enc_expr(inv, &havoc_env, &state.old_env, &entry_active, &mut traps)?.as_scalar()?;
            for (k, d, c) in traps {
                self.push_vc(
                    k,
                    format!("loop invariant trap: {d}"),
                    implies(&and_bool(&entry_active, &inv_hyp), &c),
                );
            }
            inv_hyp = self.bind_bool(and_bool(&inv_hyp, &iv), "inv");
        }

        let mut cond_traps = Vec::new();
        let entry_inv = self.bind_bool(and_bool(&entry_active, &inv_hyp), "einv");
        let guard_b = self
            .enc_expr(cond, &havoc_env, &state.old_env, &entry_inv, &mut cond_traps)?
            .as_scalar()?;
        for (k, d, c) in cond_traps {
            self.push_vc(
                k,
                format!("loop condition trap: {d}"),
                implies(&entry_inv, &c),
            );
        }

        let iter_active = self.bind_bool(and_bool(&entry_inv, &guard_b), "iter");

        // Termination measure before body.
        let dec_before = if let Some(dec) = decreases {
            let mut dec_traps = Vec::new();
            let dv = self
                .enc_expr(dec, &havoc_env, &state.old_env, &iter_active, &mut dec_traps)?
                .as_scalar()?;
            for (k, d, c) in dec_traps {
                self.push_vc(
                    k,
                    format!("decreases measure trap: {d}"),
                    implies(&iter_active, &c),
                );
            }
            Some((dv, dec.ty.clone()))
        } else {
            self.all_loops_terminate = false;
            None
        };

        // Execute loop body symbolically; when branch-splitting is active, split slice-mutating
        // `if`s locally per loop body so they stay `ite`-free without multiplying outer `leaves`.
        let body_paths = if self.split_choices.is_some() {
            let saved = (
                self.split_choices.take(),
                self.split_in_loop,
                self.branch_idx,
                self.first_unsplit_branch.take(),
            );
            let mut queue: Vec<Vec<bool>> = vec![Vec::new()];
            let mut done: Vec<ExecState> = Vec::new();
            let mut overflowed = false;
            while let Some(choices) = queue.pop() {
                if done.len() + queue.len() > 8 {
                    overflowed = true;
                    break;
                }
                self.split_choices = Some(choices.clone());
                self.split_in_loop = true;
                self.branch_idx = 0;
                self.first_unsplit_branch = None;
                let saved_enc = (
                    self.decls.len(),
                    self.axioms.len(),
                    self.vcs.len(),
                    self.all_loops_terminate,
                    self.probe_dist0_emitted.clone(),
                    self.dec_val_emitted,
                );
                let mut body_st = ExecState {
                    env: havoc_env.clone(),
                    var_tys: state.var_tys.clone(),
                    old_env: state.old_env.clone(),
                    active: iter_active.clone(),
                    returns: Vec::new(),
                };
                self.exec_scoped_stmts(body, &mut body_st, true)?;
                if let Some(d) = self.first_unsplit_branch.take() {
                    self.decls.truncate(saved_enc.0);
                    self.axioms.truncate(saved_enc.1);
                    self.vcs.truncate(saved_enc.2);
                    self.all_loops_terminate = saved_enc.3;
                    self.probe_dist0_emitted = saved_enc.4;
                    self.dec_val_emitted = saved_enc.5;
                    let mut f_b = choices[..d].to_vec();
                    f_b.push(false);
                    let mut t_b = choices[..d].to_vec();
                    t_b.push(true);
                    queue.push(t_b);
                    queue.push(f_b);
                } else {
                    done.push(body_st);
                }
            }
            self.split_choices = saved.0;
            self.split_in_loop = saved.1;
            self.branch_idx = saved.2;
            self.first_unsplit_branch = saved.3;
            if overflowed {
                let mut body_st = ExecState {
                    env: havoc_env.clone(),
                    var_tys: state.var_tys.clone(),
                    old_env: state.old_env.clone(),
                    active: iter_active,
                    returns: Vec::new(),
                };
                self.exec_scoped_stmts(body, &mut body_st, true)?;
                vec![body_st]
            } else {
                done
            }
        } else {
            let mut body_st = ExecState {
                env: havoc_env.clone(),
                var_tys: state.var_tys.clone(),
                old_env: state.old_env.clone(),
                active: iter_active,
                returns: Vec::new(),
            };
            self.exec_scoped_stmts(body, &mut body_st, true)?;
            vec![body_st]
        };

        for body_st in body_paths {
            // Forward any early returns out of the loop body!
            state.returns.extend(body_st.returns);

            // For inclusive `for var in lo..=hi`, when `var == end` at iteration start the body
            // executes once and exits cleanly without another step or decrement check.
            let cont_active = self.bind_bool(
                if let Some((iv, ev)) = inclusive_stop {
                    if let (Some(SymVal::Scalar(isym)), Some(SymVal::Scalar(esym))) =
                        (havoc_env.get(iv), havoc_env.get(ev))
                    {
                        and_bool(&body_st.active, &format!("(distinct {isym} {esym})"))
                    } else {
                        body_st.active.clone()
                    }
                } else {
                    body_st.active.clone()
                },
                "cont",
            );

            // 3. Preservation on continuing paths!
            if cont_active != "false" {
                for (i, inv) in invariants.iter().enumerate() {
                    let mut traps = Vec::new();
                    let iv = self
                        .enc_expr(inv, &body_st.env, &state.old_env, &cont_active, &mut traps)?
                        .as_scalar()?;
                    for (k, d, c) in traps {
                        self.push_vc(
                            k,
                            format!("loop invariant #{i} trap after body: {d}"),
                            implies(&cont_active, &c),
                        );
                    }
                    self.push_vc(
                        FailureKind::LoopInvariantViolated,
                        format!("loop invariant #{i} not preserved by loop body"),
                        implies(&cont_active, &iv),
                    );
                }
                if let (Some(dec), Some((dv_before, dec_ty))) = (decreases, dec_before.as_ref()) {
                    let mut dec_traps = Vec::new();
                    let dv_after = self
                        .enc_expr(dec, &body_st.env, &state.old_env, &cont_active, &mut dec_traps)?
                        .as_scalar()?;
                    for (k, d, c) in dec_traps {
                        self.push_vc(
                            k,
                            format!("decreases measure trap after body: {d}"),
                            implies(&cont_active, &c),
                        );
                    }
                    let Ty::Int { signed, bits } = *dec_ty else {
                        return Err("`decreases` measure must be an integer".to_owned());
                    };
                    let strictly_smaller = if signed {
                        format!(
                            "(and (bvsge {dv_before} {}) (bvslt {dv_after} {dv_before}))",
                            self.bv_lit(0, bits)
                        )
                    } else {
                        format!("(bvult {dv_after} {dv_before})")
                    };
                    self.push_vc(
                        FailureKind::TerminationViolated,
                        "loop termination measure did not strictly decrease".to_owned(),
                        implies(&cont_active, &strictly_smaller),
                    );
                }
            }
        }

        // 4. After loop: havoc modified vars again using exact tracked `Ty` and assume invariants && !cond!
        let exit_env = self.havoc_loop_env(
            &state.env,
            &state.var_tys,
            modified,
            &full_modified,
            &slice_field_mods,
            "after",
        )?;
        let mut exit_hyp = "true".to_owned();
        for inv in invariants {
            let mut traps = Vec::new();
            let iv = self
                .enc_expr(inv, &exit_env, &state.old_env, &entry_active, &mut traps)?
                .as_scalar()?;
            exit_hyp = self.bind_bool(and_bool(&exit_hyp, &iv), "einv");
        }
        let mut exit_traps = Vec::new();
        let exit_guard = self
            .enc_expr(cond, &exit_env, &state.old_env, &entry_active, &mut exit_traps)?
            .as_scalar()?;
        // Restrict ONLY the post-loop continuation path condition (never global axioms!).
        // For inclusive `for var in lo..=hi`, `var` stops at `end` without incrementing past MAX,
        // so exit uses `>=` (`bvuge`/`bvsge`) rather than `!(var <= end)`.
        let post_cond = if let Some((iv, ev)) = inclusive_stop {
            if let (Some(SymVal::Scalar(isym)), Some(SymVal::Scalar(esym))) =
                (exit_env.get(iv), exit_env.get(ev))
            {
                let cmp = if matches!(state.var_tys.get(iv), Some(Ty::Int { signed: true, .. })) {
                    "bvsge"
                } else {
                    "bvuge"
                };
                and_bool(&exit_hyp, &format!("({cmp} {isym} {esym})"))
            } else {
                and_bool(&exit_hyp, &format!("(not {exit_guard})"))
            }
        } else {
            and_bool(&exit_hyp, &format!("(not {exit_guard})"))
        };
        let post_active = self.bind_bool(and_bool(&entry_active, &post_cond), "pact");
        for (k, d, c) in exit_traps {
            self.push_vc(
                k,
                format!("loop exit condition trap: {d}"),
                implies(&and_bool(&entry_active, &exit_hyp), &c),
            );
        }
        state.active = post_active;
        state.env = exit_env;
        Ok(())
    }

    fn enc_expr_in(&mut self, expr: &VExpr, state: &mut ExecState) -> Result<SymVal, String> {
        let mut traps = Vec::new();
        let active = state.active.clone();
        let v = self.enc_expr(expr, &state.env, &state.old_env, &active, &mut traps)?;
        for (k, d, cond) in traps {
            self.push_vc(k, d, implies(&active, &cond));
        }
        Ok(v)
    }

    fn havoc_loop_env(
        &mut self,
        base_env: &BTreeMap<String, SymVal>,
        var_tys: &BTreeMap<String, Ty>,
        modified: &BTreeSet<String>,
        full_modified: &BTreeSet<String>,
        slice_field_mods: &BTreeMap<String, Option<BTreeSet<usize>>>,
        prefix: &str,
    ) -> Result<BTreeMap<String, SymVal>, String> {
        let mut out = base_env.clone();
        let pw = self.ptr_w();
        for name in modified {
            let Some(ty) = var_tys.get(name).cloned() else {
                continue;
            };
            let fresh_sym = if !full_modified.contains(name) {
                if let (Ty::Slice(elem), Some(SymVal::Slice { arrays, len })) =
                    (&ty, base_env.get(name))
                {
                    let sorts = slice_elem_sorts(elem)?;
                    let field_mods = slice_field_mods.get(name).and_then(|o| o.as_ref());
                    let mut new_arrays = Vec::with_capacity(arrays.len());
                    for (fi, (prev_arr, esort)) in arrays.iter().zip(sorts).enumerate() {
                        if let Some(mod_set) = field_mods {
                            if !mod_set.contains(&fi) {
                                new_arrays.push(prev_arr.clone());
                                continue;
                            }
                        }
                        let sym = self.fresh(&format!("{prefix}_{}_f{fi}", sanitize_ident(name)));
                        self.decls.push(format!(
                            "(declare-const {sym} (Array {} {esort}))",
                            self.bv_sort(pw)
                        ));
                        new_arrays.push(sym);
                    }
                    SymVal::Slice {
                        arrays: new_arrays,
                        len: len.clone(),
                    }
                } else {
                    self.declare_sym(&ty, &format!("{prefix}_{}", sanitize_ident(name)))?
                }
            } else {
                self.declare_sym(&ty, &format!("{prefix}_{}", sanitize_ident(name)))?
            };
            out.insert(name.clone(), fresh_sym);
        }
        Ok(out)
    }

    fn assign_target_ty(
        &self,
        target: &AssignTarget,
        var_tys: &BTreeMap<String, Ty>,
    ) -> Result<Ty, String> {
        match target {
            AssignTarget::Var(name) => var_tys
                .get(name)
                .cloned()
                .ok_or_else(|| format!("unknown assign target type `{name}`")),
            AssignTarget::Field { base, name } => match self.assign_target_ty(base, var_tys)? {
                Ty::Struct(sname) => self
                    .prog
                    .structs
                    .get(&sname)
                    .and_then(|s| s.fields.iter().find(|(k, _)| k == name).map(|(_, t)| t.clone()))
                    .ok_or_else(|| format!("unknown field `{name}` on `{sname}`")),
                Ty::Tuple(ts) => {
                    let idx = name
                        .parse::<usize>()
                        .map_err(|_| format!("invalid tuple index `{name}`"))?;
                    ts.get(idx).cloned().ok_or_else(|| "tuple index OOB".to_owned())
                }
                other => Err(format!("field access on `{}`", other.slime_name())),
            },
            AssignTarget::Index { base, .. } => match self.assign_target_ty(base, var_tys)? {
                Ty::Slice(elem) => Ok(*elem),
                other => Err(format!("index on `{}`", other.slime_name())),
            },
        }
    }

    fn write_target_sym(
        &mut self,
        target: &AssignTarget,
        new_val: SymVal,
        state: &mut ExecState,
    ) -> Result<SymVal, String> {
        match target {
            AssignTarget::Var(_) => Ok(new_val),
            AssignTarget::Field { base, name } => {
                let (parent, writeback) = self.read_target_for_write(base, state)?;
                let updated = sym_set_field(parent, name, new_val)?;
                writeback(updated)
            }
            AssignTarget::Index { base, index } => {
                let (parent, writeback) = self.read_target_for_write(base, state)?;
                let iv = self.enc_expr_in(index, state)?.as_scalar()?;
                let iv_pw = resize_bv(&iv, int_bits(&index.ty)?, self.ptr_w(), false);
                let SymVal::Slice { arrays, len } = parent else {
                    return Err("index assign on non-slice".to_owned());
                };
                self.push_vc(
                    FailureKind::IndexOutOfBounds,
                    "slice write index may be out of bounds".to_owned(),
                    implies(&state.active, &format!("(bvult {iv_pw} {len})")),
                );
                let elem_ty = self.assign_target_ty(target, &state.var_tys)?;
                let updated = SymVal::Slice {
                    arrays: store_slice_elem(&arrays, &iv_pw, &new_val, &elem_ty)?,
                    len,
                };
                writeback(updated)
            }
        }
    }

    fn read_target_for_write(
        &mut self,
        target: &AssignTarget,
        state: &mut ExecState,
    ) -> Result<WriteTarget, String> {
        match target {
            AssignTarget::Var(name) => {
                let val = state
                    .env
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("unbound assign target `{name}`"))?;
                Ok((val, Box::new(Ok)))
            }
            AssignTarget::Field { base, name } => {
                let (parent, wb) = self.read_target_for_write(base, state)?;
                let child = sym_get_field(&parent, name)?;
                let field_name = name.clone();
                Ok((
                    child,
                    Box::new(move |new_child| wb(sym_set_field(parent, &field_name, new_child)?)),
                ))
            }
            AssignTarget::Index { base, index } => {
                let (parent, wb) = self.read_target_for_write(base, state)?;
                let iv = self.enc_expr_in(index, state)?.as_scalar()?;
                let iv_pw = resize_bv(&iv, int_bits(&index.ty)?, self.ptr_w(), false);
                let SymVal::Slice { arrays, len } = parent else {
                    return Err("index assign on non-slice".to_owned());
                };
                self.push_vc(
                    FailureKind::IndexOutOfBounds,
                    "slice index may be out of bounds".to_owned(),
                    implies(&state.active, &format!("(bvult {iv_pw} {len})")),
                );
                let elem_ty = self.assign_target_ty(target, &state.var_tys)?;
                let child = read_slice_elem(&arrays, &iv_pw, &elem_ty)?;
                Ok((
                    child,
                    Box::new(move |new_child| {
                        wb(SymVal::Slice {
                            arrays: store_slice_elem(&arrays, &iv_pw, &new_child, &elem_ty)?,
                            len,
                        })
                    }),
                ))
            }
        }
    }

    fn enc_expr(
        &mut self,
        expr: &VExpr,
        env: &BTreeMap<String, SymVal>,
        old_env: &BTreeMap<String, SymVal>,
        active: &str,
        traps: &mut Vec<(FailureKind, String, String)>,
    ) -> Result<SymVal, String> {
        match &expr.kind {
            VExprKind::Lit(v) => self.enc_value(v),
            VExprKind::Var(name) => env
                .get(name)
                .cloned()
                .ok_or_else(|| format!("unbound variable `{name}` in SMT encoder")),
            VExprKind::Old(inner) => self.enc_expr(inner, old_env, old_env, active, traps),
            VExprKind::Binary { op, lhs, rhs } => {
                let lv = self.enc_expr(lhs, env, old_env, active, traps)?;
                let push_guarded_trap = |traps: &mut Vec<(FailureKind, String, String)>, k: FailureKind, d: String, guard: &str, cond: &str| {
                    let guarded = implies(guard, cond);
                    let mut body = cond;
                    while let Some(rest) = body.strip_prefix("(=> ").and_then(|r| r.strip_suffix(')')) {
                        let bytes = rest.as_bytes();
                        let (mut depth, mut end) = (0usize, 0usize);
                        while end < bytes.len() {
                            match bytes[end] {
                                b'(' => depth += 1,
                                b')' => depth = depth.saturating_sub(1),
                                b' ' if depth == 0 => break,
                                _ => {}
                            }
                            end += 1;
                        }
                        if end >= bytes.len() {
                            break;
                        }
                        body = rest[end + 1..].trim_start();
                    }
                    if traps.iter().any(|(tk, _, tc)| *tk == k && (tc == &guarded || tc == body)) {
                        return;
                    }
                    traps.push((k, d, guarded));
                };
                if *op == VBinOp::And {
                    let lb = lv.as_scalar()?;
                    let mut rtraps = Vec::new();
                    let rb = self
                        .enc_expr(rhs, env, old_env, &and_bool(active, &lb), &mut rtraps)?
                        .as_scalar()?;
                    for (k, d, c) in rtraps {
                        push_guarded_trap(traps, k, d, &lb, &c);
                    }
                    return Ok(SymVal::Scalar(and_bool(&lb, &rb)));
                }
                if *op == VBinOp::Or {
                    let lb = lv.as_scalar()?;
                    let not_lb = format!("(not {lb})");
                    let mut rtraps = Vec::new();
                    let rb = self
                        .enc_expr(rhs, env, old_env, &and_bool(active, &not_lb), &mut rtraps)?
                        .as_scalar()?;
                    for (k, d, c) in rtraps {
                        push_guarded_trap(traps, k, d, &not_lb, &c);
                    }
                    return Ok(SymVal::Scalar(or_bool(&lb, &rb)));
                }
                if *op == VBinOp::Implies {
                    let lb = lv.as_scalar()?;
                    let mut rtraps = Vec::new();
                    let rb = self
                        .enc_expr(rhs, env, old_env, &and_bool(active, &lb), &mut rtraps)?
                        .as_scalar()?;
                    for (k, d, c) in rtraps {
                        push_guarded_trap(traps, k, d, &lb, &c);
                    }
                    return Ok(SymVal::Scalar(implies(&lb, &rb)));
                }
                let rv = self.enc_expr(rhs, env, old_env, active, traps)?;
                self.enc_binary(*op, &lv, &rv, &lhs.ty, &rhs.ty, traps)
            }
            VExprKind::Unary { op, expr: inner } => {
                let v = self.enc_expr(inner, env, old_env, active, traps)?.as_scalar()?;
                match op {
                    VUnaryOp::Not => Ok(SymVal::Scalar(format!("(not {v})"))),
                    VUnaryOp::BitNot => Ok(SymVal::Scalar(format!("(bvnot {v})"))),
                    VUnaryOp::Neg => {
                        let Ty::Int { signed: true, bits } = inner.ty else {
                            return Err("unary `-` on non-signed integer".to_owned());
                        };
                        let min_bv = self.bv_lit(1u128 << (bits - 1), bits);
                        traps.push((
                            FailureKind::Overflow,
                            "signed negation overflow on MIN".to_owned(),
                            format!("(distinct {v} {min_bv})"),
                        ));
                        Ok(SymVal::Scalar(format!("(bvneg {v})")))
                    }
                }
            }
            VExprKind::Cast { expr: inner, to_ty, .. } => {
                let sv = self.enc_expr(inner, env, old_env, active, traps)?.as_scalar()?;
                self.enc_cast(&sv, &inner.ty, to_ty, traps)
            }
            VExprKind::Field { base, name } => {
                let bv = self.enc_expr(base, env, old_env, active, traps)?;
                sym_get_field(&bv, name)
            }
            VExprKind::FieldSet { base, name, value } => {
                let bv = self.enc_expr(base, env, old_env, active, traps)?;
                let vv = self.enc_expr(value, env, old_env, active, traps)?;
                sym_set_field(bv, name, vv)
            }
            VExprKind::Index { base, index } => {
                let bv = self.enc_expr(base, env, old_env, active, traps)?;
                let iv = self.enc_expr(index, env, old_env, active, traps)?.as_scalar()?;
                let SymVal::Slice { arrays, len } = bv else {
                    return Err("index on non-slice".to_owned());
                };
                let iv_pw = resize_bv(&iv, int_bits(&index.ty)?, self.ptr_w(), false);
                traps.push((
                    FailureKind::IndexOutOfBounds,
                    "slice read index may be out of bounds".to_owned(),
                    format!("(bvult {iv_pw} {len})"),
                ));
                read_slice_elem(&arrays, &iv_pw, &expr.ty)
            }
            VExprKind::IndexSet { base, index, value } => {
                let bv = self.enc_expr(base, env, old_env, active, traps)?;
                let iv = self.enc_expr(index, env, old_env, active, traps)?.as_scalar()?;
                let vv = self.enc_expr(value, env, old_env, active, traps)?;
                let SymVal::Slice { arrays, len } = bv else {
                    return Err("index_set on non-slice".to_owned());
                };
                let iv_pw = resize_bv(&iv, int_bits(&index.ty)?, self.ptr_w(), false);
                traps.push((
                    FailureKind::IndexOutOfBounds,
                    "slice write index may be out of bounds".to_owned(),
                    format!("(bvult {iv_pw} {len})"),
                ));
                Ok(SymVal::Slice {
                    arrays: store_slice_elem(&arrays, &iv_pw, &vv, &value.ty)?,
                    len,
                })
            }
            VExprKind::Len(base) => {
                let SymVal::Slice { len, .. } = self.enc_expr(base, env, old_env, active, traps)? else {
                    return Err("len() on non-slice".to_owned());
                };
                Ok(SymVal::Scalar(len))
            }
            VExprKind::IsEmpty(base) => {
                let SymVal::Slice { len, .. } = self.enc_expr(base, env, old_env, active, traps)? else {
                    return Err("is_empty() on non-slice".to_owned());
                };
                Ok(SymVal::Scalar(format!("(= {len} {})", self.bv_lit(0, self.ptr_w()))))
            }
            VExprKind::OptionSome(inner) => Ok(SymVal::Option {
                is_some: "true".to_owned(),
                payload: Box::new(self.enc_expr(inner, env, old_env, active, traps)?),
            }),
            VExprKind::OptionNone => {
                let Ty::Option(inner) = &expr.ty else {
                    return Err("None lacks Option type".to_owned());
                };
                let dummy = self.default_sym(inner)?;
                Ok(SymVal::Option {
                    is_some: "false".to_owned(),
                    payload: Box::new(dummy),
                })
            }
            VExprKind::ResultOk(inner) => {
                let Ty::Result(_, err_ty) = &expr.ty else {
                    return Err("Ok lacks Result type".to_owned());
                };
                let err_dummy = self.default_sym(err_ty)?;
                Ok(SymVal::Result {
                    is_ok: "true".to_owned(),
                    ok: Box::new(self.enc_expr(inner, env, old_env, active, traps)?),
                    err: Box::new(err_dummy),
                })
            }
            VExprKind::ResultErr(inner) => {
                let Ty::Result(ok_ty, _) = &expr.ty else {
                    return Err("Err lacks Result type".to_owned());
                };
                let ok_dummy = self.default_sym(ok_ty)?;
                Ok(SymVal::Result {
                    is_ok: "false".to_owned(),
                    ok: Box::new(ok_dummy),
                    err: Box::new(self.enc_expr(inner, env, old_env, active, traps)?),
                })
            }
            VExprKind::IsSome(inner) => match self.enc_expr(inner, env, old_env, active, traps)? {
                SymVal::Option { is_some, .. } => Ok(SymVal::Scalar(is_some)),
                _ => Err("is_some on non-Option".to_owned()),
            },
            VExprKind::IsNone(inner) => match self.enc_expr(inner, env, old_env, active, traps)? {
                SymVal::Option { is_some, .. } => Ok(SymVal::Scalar(format!("(not {is_some})"))),
                _ => Err("is_none on non-Option".to_owned()),
            },
            VExprKind::IsOk(inner) => match self.enc_expr(inner, env, old_env, active, traps)? {
                SymVal::Result { is_ok, .. } => Ok(SymVal::Scalar(is_ok)),
                _ => Err("is_ok on non-Result".to_owned()),
            },
            VExprKind::IsErr(inner) => match self.enc_expr(inner, env, old_env, active, traps)? {
                SymVal::Result { is_ok, .. } => Ok(SymVal::Scalar(format!("(not {is_ok})"))),
                _ => Err("is_err on non-Result".to_owned()),
            },
            VExprKind::Unwrap(inner) => match self.enc_expr(inner, env, old_env, active, traps)? {
                SymVal::Option { is_some, payload } => {
                    traps.push((
                        FailureKind::UnwrapFailed,
                        "unwrap called on None".to_owned(),
                        is_some,
                    ));
                    Ok(*payload)
                }
                SymVal::Result { is_ok, ok, .. } => {
                    traps.push((
                        FailureKind::UnwrapFailed,
                        "unwrap called on Err".to_owned(),
                        is_ok,
                    ));
                    Ok(*ok)
                }
                _ => Err("unwrap on non-Option/Result".to_owned()),
            },
            VExprKind::StructLit { name, fields } => {
                let mut fs = Vec::new();
                for (k, fe) in fields {
                    fs.push((k.clone(), self.enc_expr(fe, env, old_env, active, traps)?));
                }
                Ok(SymVal::Struct {
                    name: name.clone(),
                    fields: fs,
                })
            }
            VExprKind::TupleLit(es) => {
                let mut ps = Vec::new();
                for e in es {
                    ps.push(self.enc_expr(e, env, old_env, active, traps)?);
                }
                Ok(SymVal::Tuple(ps))
            }
            VExprKind::EnumLit {
                name,
                variant,
                payload,
            } => {
                let def = self
                    .prog
                    .enums
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("unknown enum `{name}`"))?;
                let vidx = def
                    .variants
                    .iter()
                    .position(|v| v.name == *variant)
                    .ok_or_else(|| format!("unknown variant `{variant}`"))?;
                let mut payloads = Vec::new();
                for (i, vdef) in def.variants.iter().enumerate() {
                    if i == vidx {
                        let mut ps = Vec::new();
                        for pe in payload {
                            ps.push(self.enc_expr(pe, env, old_env, active, traps)?);
                        }
                        payloads.push(ps);
                    } else {
                        let mut ps = Vec::new();
                        for pt in &vdef.payload {
                            ps.push(self.default_sym(pt)?);
                        }
                        payloads.push(ps);
                    }
                }
                Ok(SymVal::Enum {
                    name: name.clone(),
                    tag: format!("(_ bv{vidx} 32)"),
                    payloads,
                })
            }
            VExprKind::If {
                cond,
                then_expr,
                else_expr,
            } => {
                let c = self.enc_expr(cond, env, old_env, active, traps)?.as_scalar()?;
                let mut ttraps = Vec::new();
                let tv = self.enc_expr(then_expr, env, old_env, &and_bool(active, &c), &mut ttraps)?;
                for (k, d, f) in ttraps {
                    traps.push((k, d, implies(&c, &f)));
                }
                let mut etraps = Vec::new();
                let ev = self.enc_expr(
                    else_expr,
                    env,
                    old_env,
                    &and_bool(active, &format!("(not {c})")),
                    &mut etraps,
                )?;
                for (k, d, f) in etraps {
                    traps.push((k, d, implies(&format!("(not {c})"), &f)));
                }
                ite_sym(&c, &tv, &ev)
            }
            VExprKind::Match { scrutinee, arms } => {
                let sv = self.enc_expr(scrutinee, env, old_env, active, traps)?;
                let mut unmatched = "true".to_owned();
                let mut encoded_arms: Vec<(String, SymVal)> = Vec::with_capacity(arms.len());
                for arm in arms {
                    let mut aenv = env.clone();
                    let pat_cond = enc_pattern(&arm.pattern, &sv, &mut aenv)?;
                    let gcond = match &arm.guard {
                        Some(g) => {
                            let mut gtraps = Vec::new();
                            let guard_act = and_bool(active, &and_bool(&unmatched, &pat_cond));
                            let gv = self
                                .enc_expr(g, &aenv, old_env, &guard_act, &mut gtraps)?
                                .as_scalar()?;
                            for (k, d, f) in gtraps {
                                traps.push((k, d, implies(&and_bool(&unmatched, &pat_cond), &f)));
                            }
                            and_bool(&pat_cond, &gv)
                        }
                        None => pat_cond,
                    };
                    let arm_taken = and_bool(&unmatched, &gcond);
                    let mut atraps = Vec::new();
                    let bv = self.enc_expr(
                        &arm.body,
                        &aenv,
                        old_env,
                        &and_bool(active, &arm_taken),
                        &mut atraps,
                    )?;
                    for (k, d, f) in atraps {
                        traps.push((k, d, implies(&arm_taken, &f)));
                    }
                    encoded_arms.push((arm_taken, bv));
                    unmatched = and_bool(&unmatched, &format!("(not {gcond})"));
                }
                if unmatched != "false" {
                    traps.push((
                        FailureKind::AssertionFailed,
                        "non-exhaustive match".to_owned(),
                        format!("(not {unmatched})"),
                    ));
                }
                let mut iter = encoded_arms.into_iter().rev();
                let (_, mut acc) = iter.next().ok_or_else(|| "empty match".to_owned())?;
                for (cond, val) in iter {
                    acc = ite_sym(&cond, &val, &acc)?;
                }
                Ok(acc)
            }
            VExprKind::Call { name, args } => {
                if self.inline_stack.contains(name) {
                    return Err(format!("recursive call to `{name}` is unsupported without induction"));
                }
                let helper = self
                    .prog
                    .helpers
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("missing helper `{name}`"))?;
                let mut henv = BTreeMap::new();
                for (p, a) in helper.params.iter().zip(args) {
                    henv.insert(p.name.clone(), self.enc_expr(a, env, old_env, active, traps)?);
                }
                self.inline_stack.push(name.clone());
                let mut hst = ExecState {
                    env: henv.clone(),
                    var_tys: helper
                        .params
                        .iter()
                        .map(|p| (p.name.clone(), p.ty.clone()))
                        .collect(),
                    old_env: henv,
                    active: active.to_owned(),
                    returns: Vec::new(),
                };
                self.exec_stmts(&helper.body, &mut hst, false)?;
                let final_res = if let Some(t) = &helper.tail {
                    let tv = self.enc_expr_in(t, &mut hst)?;
                    if hst.active != "false" {
                        hst.returns.push((hst.active.clone(), tv, hst.env.clone()));
                    }
                    let mut iter = hst.returns.into_iter().rev();
                    let (_, mut acc, _) = iter
                        .next()
                        .ok_or_else(|| format!("helper `{name}` has no return path"))?;
                    for (rc, rv, _) in iter {
                        acc = ite_sym(&rc, &rv, &acc)?;
                    }
                    acc
                } else {
                    let mut iter = hst.returns.into_iter().rev();
                    let (_, mut acc, _) = iter
                        .next()
                        .ok_or_else(|| format!("helper `{name}` has no return path"))?;
                    for (rc, rv, _) in iter {
                        acc = ite_sym(&rc, &rv, &acc)?;
                    }
                    acc
                };
                self.inline_stack.pop();
                Ok(final_res)
            }
            VExprKind::Forall { var, lo, hi, body } => {
                let lo_s = self.enc_expr(lo, env, old_env, active, traps)?.as_scalar()?;
                let hi_s = self.enc_expr(hi, env, old_env, active, traps)?.as_scalar()?;
                let qsym = self.fresh(&format!("q_{}", sanitize_ident(var)));
                let pw = self.ptr_w();
                let mut qenv = env.clone();
                qenv.insert(var.clone(), SymVal::Scalar(qsym.clone()));
                let mut qtraps = Vec::new();
                let body_s = self.enc_expr(body, &qenv, old_env, active, &mut qtraps)?.as_scalar()?;
                let guard = format!("(and (bvule {lo_s} {qsym}) (bvult {qsym} {hi_s}))");
                let mut seen_qtraps = BTreeSet::new();
                for (k, d, c) in qtraps {
                    if !seen_qtraps.insert((k.as_str(), c.clone())) {
                        continue;
                    }
                    traps.push((
                        k,
                        d,
                        format!("(forall (({qsym} (_ BitVec {pw}))) (=> {guard} {c}))"),
                    ));
                }
                Ok(SymVal::Scalar(format!(
                    "(forall (({qsym} (_ BitVec {pw}))) (=> {guard} {body_s}))"
                )))
            }
            VExprKind::Exists { var, lo, hi, body } => {
                let lo_s = self.enc_expr(lo, env, old_env, active, traps)?.as_scalar()?;
                let hi_s = self.enc_expr(hi, env, old_env, active, traps)?.as_scalar()?;
                let qsym = self.fresh(&format!("q_{}", sanitize_ident(var)));
                let pw = self.ptr_w();
                let mut qenv = env.clone();
                qenv.insert(var.clone(), SymVal::Scalar(qsym.clone()));
                let mut qtraps = Vec::new();
                let body_s = self.enc_expr(body, &qenv, old_env, active, &mut qtraps)?.as_scalar()?;
                let guard = format!("(and (bvule {lo_s} {qsym}) (bvult {qsym} {hi_s}))");
                let mut seen_qtraps = BTreeSet::new();
                for (k, d, c) in qtraps {
                    if !seen_qtraps.insert((k.as_str(), c.clone())) {
                        continue;
                    }
                    traps.push((
                        k,
                        d,
                        format!("(forall (({qsym} (_ BitVec {pw}))) (=> {guard} {c}))"),
                    ));
                }
                Ok(SymVal::Scalar(format!(
                    "(exists (({qsym} (_ BitVec {pw}))) (and {guard} {body_s}))"
                )))
            }
            VExprKind::Sorted(slice) => {
                let SymVal::Slice { arrays, len } = self.enc_expr(slice, env, old_env, active, traps)? else {
                    return Err("sorted() on non-slice".to_owned());
                };
                let Ty::Slice(elem) = &slice.ty else {
                    return Err("sorted() on non-slice".to_owned());
                };
                let data = &arrays[0];
                let signed = matches!(**elem, Ty::Int { signed: true, .. });
                let cmp = if signed { "bvsle" } else { "bvule" };
                let pw = self.ptr_w();
                let qi = self.fresh("si");
                let qj = self.fresh("sj");
                Ok(SymVal::Scalar(format!(
                    "(forall (({qi} (_ BitVec {pw})) ({qj} (_ BitVec {pw}))) (=> (and (bvult {qi} {qj}) (bvult {qj} {len})) ({cmp} (select {data} {qi}) (select {data} {qj}))))"
                )))
            }
            VExprKind::AllDigits { bytes, start, end } => {
                let SymVal::Slice { arrays, len } = self.enc_expr(bytes, env, old_env, active, traps)? else {
                    return Err("all_digits() on non-slice".to_owned());
                };
                let data = &arrays[0];
                let st = self.enc_expr(start, env, old_env, active, traps)?.as_scalar()?;
                let en = self.enc_expr(end, env, old_env, active, traps)?.as_scalar()?;
                let pw = self.ptr_w();
                let qi = self.fresh("di");
                Ok(SymVal::Scalar(format!(
                    "(and (bvule {st} {en}) (bvule {en} {len}) (forall (({qi} (_ BitVec {pw}))) (=> (and (bvule {st} {qi}) (bvult {qi} {en})) (and (bvuge (select {data} {qi}) (_ bv48 8)) (bvule (select {data} {qi}) (_ bv57 8))))))"
                )))
            }
            VExprKind::DecFitsU64 { bytes, start, end } => {
                self.ensure_dec_val_axioms();
                let SymVal::Slice { arrays, len } = self.enc_expr(bytes, env, old_env, active, traps)? else {
                    return Err("dec_fits_u64() on non-slice".to_owned());
                };
                let data = &arrays[0];
                let st = self.enc_expr(start, env, old_env, active, traps)?.as_scalar()?;
                let en = self.enc_expr(end, env, old_env, active, traps)?.as_scalar()?;
                Ok(SymVal::Scalar(format!(
                    "(and (bvule {st} {en}) (bvule {en} {len}) (<= (dec_val {data} (bv2int {st}) (bv2int {en})) {}))",
                    u64::MAX
                )))
            }
            VExprKind::DecEq {
                bytes,
                start,
                end,
                target,
            } => {
                self.ensure_dec_val_axioms();
                let SymVal::Slice { arrays, len } = self.enc_expr(bytes, env, old_env, active, traps)? else {
                    return Err("dec_eq() on non-slice".to_owned());
                };
                let data = &arrays[0];
                let st = self.enc_expr(start, env, old_env, active, traps)?.as_scalar()?;
                let en = self.enc_expr(end, env, old_env, active, traps)?.as_scalar()?;
                let tgt = self.enc_expr(target, env, old_env, active, traps)?.as_scalar()?;
                Ok(SymVal::Scalar(format!(
                    "(and (bvule {st} {en}) (bvule {en} {len}) (= (dec_val {data} (bv2int {st}) (bv2int {en})) (bv2int {tgt})))"
                )))
            }
            VExprKind::DecCmp {
                op,
                bytes,
                start,
                end,
                target,
            } => {
                self.ensure_dec_val_axioms();
                let SymVal::Slice { arrays, len } = self.enc_expr(bytes, env, old_env, active, traps)? else {
                    return Err("dec_cmp() on non-slice".to_owned());
                };
                let data = &arrays[0];
                let st = self.enc_expr(start, env, old_env, active, traps)?.as_scalar()?;
                let en = self.enc_expr(end, env, old_env, active, traps)?.as_scalar()?;
                let tgt = self.enc_expr(target, env, old_env, active, traps)?.as_scalar()?;
                let sop = match op {
                    VBinOp::Lt => "<",
                    VBinOp::Le => "<=",
                    VBinOp::Gt => ">",
                    VBinOp::Ge => ">=",
                    VBinOp::Eq => "=",
                    _ => return Err("unsupported dec_cmp operator".to_owned()),
                };
                Ok(SymVal::Scalar(format!(
                    "(and (bvule {st} {en}) (bvule {en} {len}) ({sop} (dec_val {data} (bv2int {st}) (bv2int {en})) (bv2int {tgt})))"
                )))
            }
            VExprKind::VecNew => {
                let Ty::Slice(elem) = &expr.ty else {
                    return Err("Vec.new() lacks slice type".to_owned());
                };
                let pw = self.ptr_w();
                let sorts = slice_elem_sorts(elem)?;
                let def = self.default_sym(elem)?;
                let def_fields = match def {
                    SymVal::Tuple(xs) => xs,
                    single => vec![single],
                };
                let arrays = sorts
                    .iter()
                    .zip(&def_fields)
                    .map(|(esort, d)| {
                        Ok(format!(
                            "((as const (Array (_ BitVec {pw}) {esort})) {})",
                            d.as_scalar()?
                        ))
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                Ok(SymVal::Slice {
                    arrays,
                    len: self.bv_lit(0, pw),
                })
            }
            VExprKind::VecPush { base, value } => {
                let SymVal::Slice { arrays, len } = self.enc_expr(base, env, old_env, active, traps)? else {
                    return Err("push() on non-slice".to_owned());
                };
                let val = self.enc_expr(value, env, old_env, active, traps)?;
                let pw = self.ptr_w();
                let max_len = self.bv_lit((1u128 << pw) - 1, pw);
                traps.push((
                    FailureKind::Overflow,
                    "Vec.push length may overflow usize".to_owned(),
                    format!("(bvult {len} {max_len})"),
                ));
                Ok(SymVal::Slice {
                    arrays: store_slice_elem(&arrays, &len, &val, &value.ty)?,
                    len: format!("(bvadd {len} {})", self.bv_lit(1, pw)),
                })
            }
            VExprKind::ProbeDist0 { slots, pos, target } => {
                let SymVal::Slice { arrays, len } = self.enc_expr(slots, env, old_env, active, traps)? else {
                    return Err("probe_dist0() on non-slice".to_owned());
                };
                let f0_ok = match &slots.ty {
                    Ty::Slice(elem) => match elem.as_ref() {
                        Ty::Int { signed: false, bits: 32 } => true,
                        Ty::Tuple(ts) => matches!(
                            ts.first(),
                            Some(Ty::Int { signed: false, bits: 32 })
                        ),
                        _ => false,
                    },
                    _ => false,
                };
                if !f0_ok {
                    return Err("probe_dist0() requires u32 or tuple starting with u32".to_owned());
                }
                let pos_s = self.enc_expr(pos, env, old_env, active, traps)?.as_scalar()?;
                let tgt_s = self.enc_expr(target, env, old_env, active, traps)?.as_scalar()?;
                let fname = self.ensure_probe_dist0_axioms();
                Ok(SymVal::Scalar(format!("({fname} {} {len} {pos_s} {tgt_s})", arrays[0])))
            }
            VExprKind::Sum(_) => Err("slice `.sum()` over unbounded symbolic length requires explicit invariant/axiom".to_owned()),
            VExprKind::SliceLit(_) => Err("dynamic slice literals are unsupported in SMT encoder".to_owned()),
            VExprKind::Block { stmts, tail } => {
                let mut bst = ExecState {
                    env: env.clone(),
                    var_tys: BTreeMap::new(),
                    old_env: old_env.clone(),
                    active: active.to_owned(),
                    returns: Vec::new(),
                };
                self.exec_stmts(stmts, &mut bst, false)?;
                match tail {
                    Some(t) => self.enc_expr(t, &bst.env, old_env, &bst.active, traps),
                    None => Ok(SymVal::Scalar("true".to_owned())),
                }
            }
        }
    }

    fn enc_value(&mut self, v: &Value) -> Result<SymVal, String> {
        match v {
            Value::Unit => Ok(SymVal::Scalar("true".to_owned())),
            Value::Bool(b) => Ok(SymVal::Scalar(if *b { "true" } else { "false" }.to_owned())),
            Value::Int { bits, val, .. } => Ok(SymVal::Scalar(self.bv_lit(*val as u128, *bits))),
            Value::Tuple(vs) => Ok(SymVal::Tuple(
                vs.iter().map(|x| self.enc_value(x)).collect::<Result<Vec<_>, _>>()?,
            )),
            _ => Err("complex literal unsupported in SMT encoder".to_owned()),
        }
    }

    fn default_sym(&mut self, ty: &Ty) -> Result<SymVal, String> {
        match ty {
            Ty::Unit => Ok(SymVal::Scalar("true".to_owned())),
            Ty::Bool => Ok(SymVal::Scalar("false".to_owned())),
            Ty::Int { bits, .. } => Ok(SymVal::Scalar(self.bv_lit(0, *bits))),
            Ty::Tuple(ts) => Ok(SymVal::Tuple(
                ts.iter().map(|t| self.default_sym(t)).collect::<Result<Vec<_>, _>>()?,
            )),
            Ty::Struct(name) => {
                let def = self
                    .prog
                    .structs
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("unknown struct `{name}`"))?;
                let mut fs = Vec::new();
                for (k, ft) in &def.fields {
                    fs.push((k.clone(), self.default_sym(ft)?));
                }
                Ok(SymVal::Struct {
                    name: name.clone(),
                    fields: fs,
                })
            }
            _ => self.declare_sym(ty, "dummy"),
        }
    }

    fn enc_binary(
        &mut self,
        op: VBinOp,
        lv: &SymVal,
        rv: &SymVal,
        lty: &Ty,
        rty: &Ty,
        traps: &mut Vec<(FailureKind, String, String)>,
    ) -> Result<SymVal, String> {
        let pw = self.ptr_w();
        if op == VBinOp::Eq {
            let mut next = |p: &str| self.fresh(p);
            return Ok(SymVal::Scalar(eq_sym(lv, rv, pw, &mut next)?));
        }
        if op == VBinOp::Ne {
            let mut next = |p: &str| self.fresh(p);
            return Ok(SymVal::Scalar(format!("(not {})", eq_sym(lv, rv, pw, &mut next)?)));
        }
        let (l, r) = (lv.as_scalar()?, rv.as_scalar()?);
        let Ty::Int { signed, bits } = *lty else {
            return Err(format!("non-integer binary op `{op:?}` on `{}`", lty.slime_name()));
        };
        let msb = |x: &str| format!("((_ extract {} {}) {x})", bits - 1, bits - 1);
        let res = match op {
            VBinOp::Add => {
                let sum = format!("(bvadd {l} {r})");
                let no_ovf = if signed {
                    format!(
                        "(not (and (= {} {}) (distinct {} {})))",
                        msb(&l),
                        msb(&r),
                        msb(&sum),
                        msb(&l)
                    )
                } else {
                    format!("(bvuge {sum} {l})")
                };
                traps.push((FailureKind::Overflow, "integer addition may overflow".to_owned(), no_ovf));
                sum
            }
            VBinOp::Sub => {
                let diff = format!("(bvsub {l} {r})");
                let no_ovf = if signed {
                    format!(
                        "(not (and (distinct {} {}) (distinct {} {})))",
                        msb(&l),
                        msb(&r),
                        msb(&diff),
                        msb(&l)
                    )
                } else {
                    format!("(bvuge {l} {r})")
                };
                traps.push((FailureKind::Overflow, "integer subtraction may overflow".to_owned(), no_ovf));
                diff
            }
            VBinOp::Mul => {
                let prod = format!("(bvmul {l} {r})");
                let no_ovf = if signed {
                    format!(
                        "(= ((_ sign_extend {bits}) {prod}) (bvmul ((_ sign_extend {bits}) {l}) ((_ sign_extend {bits}) {r})))"
                    )
                } else {
                    format!(
                        "(= ((_ extract {} {bits}) (bvmul ((_ zero_extend {bits}) {l}) ((_ zero_extend {bits}) {r}))) {})",
                        bits * 2 - 1,
                        self.bv_lit(0, bits)
                    )
                };
                traps.push((FailureKind::Overflow, "integer multiplication may overflow".to_owned(), no_ovf));
                prod
            }
            VBinOp::Div => {
                let nz = format!("(distinct {r} {})", self.bv_lit(0, bits));
                let no_trap = if signed {
                    let min_bv = self.bv_lit(1u128 << (bits - 1), bits);
                    let neg1 = self.bv_lit(u128::MAX, bits);
                    format!("(and {nz} (not (and (= {l} {min_bv}) (= {r} {neg1}))))")
                } else {
                    nz
                };
                traps.push((FailureKind::DivideByZero, "division may trap (zero or MIN/-1)".to_owned(), no_trap));
                format!("({} {l} {r})", if signed { "bvsdiv" } else { "bvudiv" })
            }
            VBinOp::Rem => {
                let nz = format!("(distinct {r} {})", self.bv_lit(0, bits));
                let no_trap = if signed {
                    let min_bv = self.bv_lit(1u128 << (bits - 1), bits);
                    let neg1 = self.bv_lit(u128::MAX, bits);
                    format!("(and {nz} (not (and (= {l} {min_bv}) (= {r} {neg1}))))")
                } else {
                    nz
                };
                traps.push((FailureKind::DivideByZero, "remainder may trap (zero or MIN/-1)".to_owned(), no_trap));
                format!("({} {l} {r})", if signed { "bvsrem" } else { "bvurem" })
            }
            VBinOp::WrappingAdd => format!("(bvadd {l} {r})"),
            VBinOp::WrappingSub => format!("(bvsub {l} {r})"),
            VBinOp::WrappingMul => format!("(bvmul {l} {r})"),
            VBinOp::SaturatingAdd => {
                if signed {
                    let sum = format!("(bvadd {l} {r})");
                    let ovf_pos = format!("(and (= {} (_ bv0 1)) (= {} (_ bv0 1)) (= {} (_ bv1 1)))", msb(&l), msb(&r), msb(&sum));
                    let ovf_neg = format!("(and (= {} (_ bv1 1)) (= {} (_ bv1 1)) (= {} (_ bv0 1)))", msb(&l), msb(&r), msb(&sum));
                    let max_bv = self.bv_lit((1u128 << (bits - 1)) - 1, bits);
                    let min_bv = self.bv_lit(1u128 << (bits - 1), bits);
                    format!("(ite {ovf_pos} {max_bv} (ite {ovf_neg} {min_bv} {sum}))")
                } else {
                    let sum = format!("(bvadd {l} {r})");
                    format!("(ite (bvuge {sum} {l}) {sum} {})", self.bv_lit(u128::MAX, bits))
                }
            }
            VBinOp::SaturatingSub => {
                if signed {
                    let diff = format!("(bvsub {l} {r})");
                    let ovf_pos = format!("(and (= {} (_ bv0 1)) (= {} (_ bv1 1)) (= {} (_ bv1 1)))", msb(&l), msb(&r), msb(&diff));
                    let ovf_neg = format!("(and (= {} (_ bv1 1)) (= {} (_ bv0 1)) (= {} (_ bv0 1)))", msb(&l), msb(&r), msb(&diff));
                    let max_bv = self.bv_lit((1u128 << (bits - 1)) - 1, bits);
                    let min_bv = self.bv_lit(1u128 << (bits - 1), bits);
                    format!("(ite {ovf_pos} {max_bv} (ite {ovf_neg} {min_bv} {diff}))")
                } else {
                    format!("(ite (bvuge {l} {r}) (bvsub {l} {r}) {})", self.bv_lit(0, bits))
                }
            }
            VBinOp::BitAnd => format!("(bvand {l} {r})"),
            VBinOp::BitOr => format!("(bvor {l} {r})"),
            VBinOp::BitXor => format!("(bvxor {l} {r})"),
            VBinOp::Shl | VBinOp::Shr => {
                let Ty::Int { signed: r_signed, bits: r_bits } = *rty else {
                    return Err("shift rhs must be integer".to_owned());
                };
                let ok_rhs = if r_signed {
                    format!("(and (bvsge {r} {}) (bvslt {r} {}))", self.bv_lit(0, r_bits), self.bv_lit(bits as u128, r_bits))
                } else {
                    format!("(bvult {r} {})", self.bv_lit(bits as u128, r_bits))
                };
                traps.push((
                    FailureKind::ShiftOutOfRange,
                    format!("shift amount may be >= {bits}"),
                    ok_rhs,
                ));
                let r_adj = resize_bv(&r, r_bits, bits, r_signed);
                if op == VBinOp::Shl {
                    format!("(bvshl {l} {r_adj})")
                } else if signed {
                    format!("(bvashr {l} {r_adj})")
                } else {
                    format!("(bvlshr {l} {r_adj})")
                }
            }
            VBinOp::Lt => format!("({} {l} {r})", if signed { "bvslt" } else { "bvult" }),
            VBinOp::Le => format!("({} {l} {r})", if signed { "bvsle" } else { "bvule" }),
            VBinOp::Gt => format!("({} {l} {r})", if signed { "bvsgt" } else { "bvugt" }),
            VBinOp::Ge => format!("({} {l} {r})", if signed { "bvsge" } else { "bvuge" }),
            VBinOp::Eq | VBinOp::Ne | VBinOp::And | VBinOp::Or | VBinOp::Implies => unreachable!(),
        };
        Ok(SymVal::Scalar(res))
    }

    fn enc_cast(
        &self,
        sv: &str,
        from_ty: &Ty,
        to_ty: &Ty,
        traps: &mut Vec<(FailureKind, String, String)>,
    ) -> Result<SymVal, String> {
        let (
            Ty::Int { signed: fs, bits: fb },
            Ty::Int { signed: ts, bits: tb },
        ) = (from_ty, to_ty)
        else {
            return Err("non-integer cast in SMT encoder".to_owned());
        };
        let (fs, fb, ts, tb) = (*fs, *fb, *ts, *tb);
        let w = fb.max(tb);
        let wide = resize_bv(sv, fb, w, fs);
        let mut checks = Vec::new();
        if fs && !ts {
            checks.push(format!("(bvsge {sv} {})", self.bv_lit(0, fb)));
        }
        if fb > tb || (!fs && ts && fb == tb) {
            if ts {
                let max_t = (1u128 << (tb - 1)) - 1;
                if fs {
                    let min_t = self.bv_lit((-(1i128 << (tb - 1))) as u128, w);
                    checks.push(format!("(and (bvsge {wide} {min_t}) (bvsle {wide} {}))", self.bv_lit(max_t, w)));
                } else {
                    checks.push(format!("(bvule {wide} {})", self.bv_lit(max_t, w)));
                }
            } else {
                let max_t = (1u128 << tb) - 1;
                if fs {
                    checks.push(format!("(bvsle {wide} {})", self.bv_lit(max_t, w)));
                } else {
                    checks.push(format!("(bvule {wide} {})", self.bv_lit(max_t, w)));
                }
            }
        }
        if !checks.is_empty() {
            traps.push((
                FailureKind::CastOverflow,
                format!("cast from {} to {} may overflow", from_ty.slime_name(), to_ty.slime_name()),
                if checks.len() == 1 {
                    checks[0].clone()
                } else {
                    format!("(and {})", checks.join(" "))
                },
            ));
        }
        Ok(SymVal::Scalar(resize_bv(sv, fb, tb, fs)))
    }
}

type WriteTarget = (SymVal, Box<dyn FnOnce(SymVal) -> Result<SymVal, String>>);

struct ExecState {
    env: BTreeMap<String, SymVal>,
    var_tys: BTreeMap<String, Ty>,
    old_env: BTreeMap<String, SymVal>,
    active: String,
    returns: Vec<(String, SymVal, BTreeMap<String, SymVal>)>,
}

impl SymVal {
    fn as_scalar(&self) -> Result<String, String> {
        match self {
            Self::Scalar(s) => Ok(s.clone()),
            _ => Err("expected scalar SMT term".to_owned()),
        }
    }
}

fn int_bits(ty: &Ty) -> Result<u16, String> {
    match ty {
        Ty::Int { bits, .. } => Ok(*bits),
        _ => Err(format!("expected integer type, found `{}`", ty.slime_name())),
    }
}

fn resize_bv(expr: &str, from_bits: u16, to_bits: u16, signed: bool) -> String {
    if from_bits == to_bits {
        expr.to_owned()
    } else if to_bits > from_bits {
        let ext = if signed { "sign_extend" } else { "zero_extend" };
        format!("((_ {ext} {}) {expr})", to_bits - from_bits)
    } else {
        format!("((_ extract {} 0) {expr})", to_bits - 1)
    }
}

fn slice_elem_sorts(elem: &Ty) -> Result<Vec<String>, String> {
    let scalar_sort = |t: &Ty| -> Result<String, String> {
        match t {
            Ty::Bool => Ok("Bool".to_owned()),
            Ty::Int { bits, .. } => Ok(format!("(_ BitVec {bits})")),
            other => Err(format!(
                "unsupported slice element type `{}` in SMT encoder",
                other.slime_name()
            )),
        }
    };
    match elem {
        Ty::Tuple(ts) if !ts.is_empty() => ts.iter().map(scalar_sort).collect(),
        other => Ok(vec![scalar_sort(other)?]),
    }
}

fn read_slice_elem(arrays: &[String], idx: &str, elem_ty: &Ty) -> Result<SymVal, String> {
    match elem_ty {
        Ty::Tuple(ts) if ts.len() == arrays.len() => Ok(SymVal::Tuple(
            arrays
                .iter()
                .map(|a| SymVal::Scalar(format!("(select {a} {idx})")))
                .collect(),
        )),
        _ if arrays.len() == 1 => Ok(SymVal::Scalar(format!("(select {} {idx})", arrays[0]))),
        _ => Err("slice array arity mismatch on read".to_owned()),
    }
}

fn store_slice_elem(arrays: &[String], idx: &str, val: &SymVal, elem_ty: &Ty) -> Result<Vec<String>, String> {
    match (elem_ty, val) {
        (Ty::Tuple(ts), SymVal::Tuple(vs)) if ts.len() == arrays.len() && vs.len() == arrays.len() => {
            let mut out = Vec::with_capacity(arrays.len());
            for (a, v) in arrays.iter().zip(vs) {
                let s = v.as_scalar()?;
                let same_read = format!("(select {a} {idx})");
                if s == same_read {
                    out.push(a.clone());
                } else {
                    out.push(format!("(store {a} {idx} {s})"));
                }
            }
            Ok(out)
        }
        (_, SymVal::Scalar(s)) if arrays.len() == 1 => {
            let same_read = format!("(select {} {idx})", arrays[0]);
            if *s == same_read {
                Ok(arrays.to_vec())
            } else {
                Ok(vec![format!("(store {} {idx} {s})", arrays[0])])
            }
        }
        _ => Err("slice array arity mismatch on store".to_owned()),
    }
}

fn needs_logic_all(s: &str) -> bool {
    s.contains("(forall ")
        || s.contains("(exists ")
        || s.contains("dec_val")
        || s.contains("probe_dist0")
        || s.contains("bv2int")
}

fn vc_conclusion(formula: &str) -> &str {
    // Extract `B` from `(=> A B)` respecting nested parens; otherwise return `formula`.
    let Some(rest) = formula.strip_prefix("(=> ") else {
        return formula;
    };
    let bytes = rest.as_bytes();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            b' ' if depth == 0 => {
                return rest[i + 1..].strip_suffix(')').unwrap_or(&rest[i + 1..]);
            }
            _ => {}
        }
        i += 1;
    }
    formula
}

type SkolemBinders = Vec<(String, String, String)>;

fn peel_forall_guards_raw(
    mut node: &Sexp,
    max_depth: usize,
) -> (Vec<(String, String)>, Vec<Sexp>, &Sexp) {
    let mut vars = Vec::new();
    let mut guards = Vec::new();
    while vars.len() < max_depth {
        let Sexp::List(parts) = node else {
            break;
        };
        if parts.len() != 3 || !matches!(&parts[0], Sexp::Atom(op) if op == "forall") {
            break;
        }
        let Sexp::List(bs) = &parts[1] else {
            break;
        };
        if bs.len() != 1 {
            break;
        }
        let Sexp::List(bp) = &bs[0] else {
            break;
        };
        if bp.len() != 2 {
            break;
        }
        let Sexp::Atom(v) = &bp[0] else {
            break;
        };
        if vars.iter().any(|(prev, _)| prev == v) {
            break;
        }
        vars.push((v.clone(), bp[1].to_smt()));
        node = &parts[2];
        if vars.len() < max_depth {
            let mut probe = node;
            let mut pending = Vec::new();
            while let Sexp::List(imp) = probe {
                if imp.len() == 3 && matches!(&imp[0], Sexp::Atom(op) if op == "=>") {
                    pending.push(imp[1].clone());
                    probe = &imp[2];
                    if let Sexp::List(next) = probe {
                        if next.len() == 3 && matches!(&next[0], Sexp::Atom(op) if op == "forall") {
                            let shadows = matches!(
                                &next[1],
                                Sexp::List(nbs) if matches!(
                                    nbs.as_slice(),
                                    [Sexp::List(nbp)] if matches!(
                                        nbp.as_slice(),
                                        [Sexp::Atom(nv), _] if vars.iter().any(|(prev, _)| prev == nv)
                                    )
                                )
                            );
                            if !shadows {
                                guards.extend(pending);
                                node = probe;
                            }
                            break;
                        }
                    }
                } else {
                    break;
                }
            }
        }
    }
    (vars, guards, node)
}

/// Zero-allocation check for syntactically tautological SMT-LIB VCs (`true`, `(bvule (_ bv0 w) e)`,
/// or `H => C` where `C` equals an outer guard conjunct under no binder shadowing/capture).
fn is_tautological_vc(formula: &str) -> bool {
    fn next_sexp(s: &str) -> Option<(&str, &str)> {
        let s = s.trim_start();
        let bytes = s.as_bytes();
        let first = *bytes.first()?;
        if first == b'(' {
            let mut depth = 0usize;
            for (i, &b) in bytes.iter().enumerate() {
                match b {
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some((&s[..=i], &s[i + 1..]));
                        }
                    }
                    _ => {}
                }
            }
            None
        } else {
            let end = bytes
                .iter()
                .position(|b| b.is_ascii_whitespace() || *b == b'(' || *b == b')')
                .unwrap_or(bytes.len());
            Some((&s[..end], &s[end..]))
        }
    }
    fn unwrap_list(s: &str) -> Option<&str> {
        let s = s.trim();
        let inner = s.strip_prefix('(')?.strip_suffix(')')?;
        Some(inner)
    }
    fn push_conj<'a>(s: &'a str, out: &mut BTreeSet<&'a str>) {
        if let Some(inner) = unwrap_list(s) {
            if let Some(("and", mut rest)) = next_sexp(inner) {
                let mut parts = Vec::new();
                while let Some((item, r)) = next_sexp(rest) {
                    parts.push(item);
                    rest = r;
                }
                if !parts.is_empty() && rest.trim().is_empty() {
                    for p in parts {
                        push_conj(p, out);
                    }
                    return;
                }
            }
        }
        out.insert(s.trim());
    }
    fn is_bvule_zero(s: &str) -> bool {
        let Some(inner) = unwrap_list(s) else {
            return false;
        };
        let Some(("bvule", r1)) = next_sexp(inner) else {
            return false;
        };
        let Some((lhs, r2)) = next_sexp(r1) else {
            return false;
        };
        let Some((_, r3)) = next_sexp(r2) else {
            return false;
        };
        if !r3.trim().is_empty() {
            return false;
        }
        let Some(li) = unwrap_list(lhs) else {
            return false;
        };
        let Some(("_", lr1)) = next_sexp(li) else {
            return false;
        };
        let Some(("bv0", lr2)) = next_sexp(lr1) else {
            return false;
        };
        let Some((w, lr3)) = next_sexp(lr2) else {
            return false;
        };
        lr3.trim().is_empty() && !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit())
    }
    let Some((mut cur, root_rest)) = next_sexp(formula) else {
        return false;
    };
    if !root_rest.trim().is_empty() {
        return false;
    }
    let mut hyps: BTreeSet<&str> = BTreeSet::new();
    let mut hyp_idents: BTreeSet<&str> = BTreeSet::new();
    let mut binders: BTreeSet<&str> = BTreeSet::new();
    while let Some(inner) = unwrap_list(cur) {
        let Some((head, r1)) = next_sexp(inner) else {
            break;
        };
        match head {
            "=>" => {
                let Some((hyp, r2)) = next_sexp(r1) else {
                    break;
                };
                let Some((body, r3)) = next_sexp(r2) else {
                    break;
                };
                if !r3.trim().is_empty() {
                    break;
                }
                for_each_smt_ident(hyp, |id| {
                    hyp_idents.insert(id);
                });
                push_conj(hyp, &mut hyps);
                cur = body.trim();
            }
            "forall" => {
                let Some((bs, r2)) = next_sexp(r1) else {
                    break;
                };
                let Some((body, r3)) = next_sexp(r2) else {
                    break;
                };
                if !r3.trim().is_empty() {
                    break;
                }
                let Some(mut brest) = unwrap_list(bs) else {
                    return false;
                };
                while let Some((pair, next_b)) = next_sexp(brest) {
                    let Some(pi) = unwrap_list(pair) else {
                        return false;
                    };
                    let Some((name, _)) = next_sexp(pi) else {
                        return false;
                    };
                    // Bail out if an inner binder shadows a prior binder or free guard variable.
                    if hyp_idents.contains(name) || !binders.insert(name) {
                        return false;
                    }
                    brest = next_b;
                }
                if !brest.trim().is_empty() {
                    return false;
                }
                cur = body.trim();
            }
            _ => break,
        }
    }
    cur == "true" || is_bvule_zero(cur) || hyps.contains(cur)
}

fn peel_forall_guards(
    node: &Sexp,
    max_depth: usize,
) -> (SkolemBinders, Vec<Sexp>, &Sexp) {
    let (vars, raw_guards, mut tail) = peel_forall_guards_raw(node, max_depth);
    let binders: Vec<(String, String, String)> = vars
        .into_iter()
        .enumerate()
        .map(|(i, (v, s))| (v, s, format!("__slime_sk_{i}")))
        .collect();
    let mut guards: Vec<Sexp> = raw_guards
        .into_iter()
        .map(|mut g| {
            for (v, _, sk) in &binders {
                g = sexp_subst(&g, v, sk);
            }
            g
        })
        .collect();
    let mut probe = tail;
    let mut pending = Vec::new();
    while let Sexp::List(imp) = probe {
        if imp.len() == 3 && matches!(&imp[0], Sexp::Atom(op) if op == "=>") {
            let mut g = imp[1].clone();
            for (v, _, sk) in &binders {
                g = sexp_subst(&g, v, sk);
            }
            pending.push(g);
            probe = &imp[2];
            if parse_single_exists(probe).is_some() {
                guards.extend(pending);
                tail = probe;
                break;
            }
        } else {
            break;
        }
    }
    (binders, guards, tail)
}

// Find a common base for choosing universal instantiations. This does not
// equate the arrays or replace their contents. Preserve the original
// select/store equations even when both arms have the same underlying array.
fn store_root_array<'a>(s: &'a Sexp, aliases: &'a BTreeMap<String, String>) -> Option<&'a str> {
    match s {
        Sexp::Atom(name) => Some(aliases.get(name).unwrap_or(name)),
        Sexp::List(parts) => match parts.as_slice() {
            [Sexp::Atom(op), array, _, _] if op == "store" => store_root_array(array, aliases),
            [Sexp::Atom(op), _, yes, no] if op == "ite" => {
                let left = store_root_array(yes, aliases)?;
                let right = store_root_array(no, aliases)?;
                (left == right).then_some(left)
            }
            _ => None,
        },
    }
}

fn collect_array_index_terms(
    axioms: &[String],
    vc_tail: &Sexp,
    sk_binders: &[(String, String, String)],
) -> (BTreeMap<String, String>, BTreeMap<String, Vec<String>>) {
    let mut alias: BTreeMap<String, String> = BTreeMap::new();
    let mut qf_sexps: Vec<Sexp> = Vec::new();
    for a in axioms {
        if needs_logic_all(a) {
            continue;
        }
        for s in parse_sexps(a) {
            if let Sexp::List(parts) = &s {
                if parts.len() == 3 && matches!(&parts[0], Sexp::Atom(op) if op == "=") {
                    if let (Sexp::Atom(sym), Sexp::List(_)) = (&parts[1], &parts[2]) {
                        if let Some(root) = store_root_array(&parts[2], &alias) {
                            alias.insert(sym.clone(), root.to_owned());
                        }
                    }
                }
            }
            qf_sexps.push(s);
        }
    }
    let mut indices: BTreeMap<String, Vec<String>> = BTreeMap::new();
    fn walk(s: &Sexp, alias: &BTreeMap<String, String>, indices: &mut BTreeMap<String, Vec<String>>) {
        if let Sexp::List(parts) = s {
            if (parts.len() == 3 && matches!(&parts[0], Sexp::Atom(op) if op == "select"))
                || (parts.len() == 4 && matches!(&parts[0], Sexp::Atom(op) if op == "store"))
            {
                if let Some(root) = store_root_array(&parts[1], alias) {
                    let idx_s = parts[2].to_smt();
                    if !idx_s.contains("q_") && !needs_logic_all(&idx_s) {
                        let list = indices.entry(root.to_owned()).or_default();
                        if list.len() < 4 && !list.contains(&idx_s) {
                            list.push(idx_s);
                        }
                    }
                }
            }
            for p in parts {
                walk(p, alias, indices);
            }
        }
    }
    let mut sk_tail = vc_tail.clone();
    for (v, _, sk) in sk_binders {
        sk_tail = sexp_subst(&sk_tail, v, sk);
    }
    if !needs_logic_all(&sk_tail.to_smt()) {
        walk(&sk_tail, &alias, &mut indices);
    }
    for s in qf_sexps.iter().rev() {
        walk(s, &alias, &mut indices);
    }
    (alias, indices)
}

fn collect_bvult_hi_minus_one(s: &Sexp, bound_var: &str, ptr_bits: u16, out: &mut Vec<String>) {
    fn walk_guard(g: &Sexp, bound_var: &str, ptr_bits: u16, out: &mut Vec<String>) {
        if out.len() >= 5 {
            return;
        }
        let Sexp::List(parts) = g else {
            return;
        };
        if parts.len() == 3
            && matches!(&parts[0], Sexp::Atom(op) if op == "bvult")
            && matches!(&parts[1], Sexp::Atom(v) if v == bound_var)
        {
            let hi = parts[2].to_smt();
            if !hi.contains("q_") && !needs_logic_all(&hi) {
                let term = format!("(bvsub {hi} (_ bv1 {ptr_bits}))");
                if !out.contains(&term) {
                    out.push(term);
                }
            }
            return;
        }
        if matches!(parts.first(), Some(Sexp::Atom(op)) if op == "and") {
            for p in &parts[1..] {
                walk_guard(p, bound_var, ptr_bits, out);
            }
        }
    }
    let mut cur = s;
    while let Sexp::List(parts) = cur {
        if parts.len() == 3 && matches!(&parts[0], Sexp::Atom(op) if op == "=>") {
            walk_guard(&parts[1], bound_var, ptr_bits, out);
            cur = &parts[2];
        } else {
            break;
        }
    }
}

fn collect_selected_base_arrays(
    s: &Sexp,
    bound_var: &str,
    alias: &BTreeMap<String, String>,
    indices: &BTreeMap<String, Vec<String>>,
    out: &mut Vec<String>,
) {
    if out.len() >= 4 {
        return;
    }
    if let Sexp::List(parts) = s {
        if parts.len() == 3
            && matches!(&parts[0], Sexp::Atom(op) if op == "select")
            && matches!(&parts[2], Sexp::Atom(v) if v == bound_var)
        {
            if let Some(root) = store_root_array(&parts[1], alias) {
                if let Some(list) = indices.get(root) {
                    for t in list {
                        if out.len() >= 4 {
                            break;
                        }
                        if !out.contains(t) {
                            out.push(t.clone());
                        }
                    }
                }
            }
        }
        for p in parts {
            collect_selected_base_arrays(p, bound_var, alias, indices, out);
        }
    }
}

fn parse_single_exists(node: &Sexp) -> Option<(String, String, &Sexp)> {
    let Sexp::List(parts) = node else {
        return None;
    };
    if parts.len() != 3 || !matches!(&parts[0], Sexp::Atom(op) if op == "exists") {
        return None;
    }
    let Sexp::List(bs) = &parts[1] else {
        return None;
    };
    if bs.len() != 1 {
        return None;
    }
    let Sexp::List(bp) = &bs[0] else {
        return None;
    };
    if bp.len() != 2 {
        return None;
    }
    let Sexp::Atom(v) = &bp[0] else {
        return None;
    };
    Some((v.clone(), bp[1].to_smt(), &parts[2]))
}

fn collect_store_index_witnesses(
    formula: &str,
    axioms: &[String],
    want_sort: &str,
    ptr_bits: u16,
    out: &mut Vec<String>,
) {
    if want_sort != format!("(_ BitVec {ptr_bits})") {
        return;
    }
    fn walk(s: &Sexp, out: &mut Vec<String>) {
        if out.len() >= 8 {
            return;
        }
        if let Sexp::List(parts) = s {
            if parts.len() == 4 && matches!(&parts[0], Sexp::Atom(op) if op == "store") {
                let idx_s = parts[2].to_smt();
                if !needs_logic_all(&idx_s) && !idx_s.contains("q_") && !out.contains(&idx_s) {
                    out.push(idx_s);
                }
            }
            for p in parts {
                walk(p, out);
            }
        }
    }
    for f in std::iter::once(formula).chain(axioms.iter().rev().map(String::as_str)) {
        if f.contains("(store ") && !needs_logic_all(f) {
            for s in parse_sexps(f) {
                walk(&s, out);
            }
        }
    }
}

struct ParsedLeafCache {
    axioms: Vec<Option<Sexp>>,
    ax_needs_all: Vec<bool>,
    chained: Vec<Option<(String, String)>>,
    preconds: Vec<Option<Sexp>>,
    pre_needs_all: Vec<bool>,
}

impl ParsedLeafCache {
    fn new(leaf: &EncodedQuery<'_>) -> Self {
        let mut axioms = Vec::with_capacity(leaf.axioms.len());
        let mut ax_needs_all = Vec::with_capacity(leaf.axioms.len());
        let mut chained = Vec::with_capacity(leaf.axioms.len());
        for a in &leaf.axioms {
            let need = needs_logic_all(a);
            ax_needs_all.push(need);
            let parsed = if need {
                parse_sexps(a).into_iter().next()
            } else {
                None
            };
            let split = parsed.as_ref().and_then(split_chained_inv_sexp);
            axioms.push(parsed);
            chained.push(split);
        }
        let mut preconds = Vec::with_capacity(leaf.preconds.len());
        let mut pre_needs_all = Vec::with_capacity(leaf.preconds.len());
        for p in &leaf.preconds {
            let need = needs_logic_all(p);
            pre_needs_all.push(need);
            preconds.push(if need {
                parse_sexps(p).into_iter().next()
            } else {
                None
            });
        }
        Self {
            axioms,
            ax_needs_all,
            chained,
            preconds,
            pre_needs_all,
        }
    }
}

fn for_each_smt_ident<'a>(s: &'a str, mut f: impl FnMut(&'a str)) {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            f(&s[start..i]);
        } else {
            i += 1;
        }
    }
}

fn is_ssa_def_name(sym: &str) -> bool {
    !sym.is_empty()
        && sym
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && (sym.starts_with("inv_")
            || sym.starts_with("einv_")
            || sym.starts_with("post_")
            || sym.starts_with("iter_")
            || sym.starts_with("pact_")
            || sym.starts_with("eact_")
            || sym.starts_with("cond_")
            || sym.starts_with("let_")
            || sym.starts_with("st_")
            || sym.starts_with("loop_")
            || sym.starts_with("after_"))
}

fn coi_prune_qf_script(script: &str, extra_roots: &[&str]) -> String {
    // Sound equisatisfiable cone-of-influence pruning for `QF_AUFBV` scripts: drop SSA
    // definitions `(= sym rhs)` / `(=> sym rhs)` and `(declare-const sym _)` entries that are
    // not transitively reachable from roots (non-def assertions, preconditions, goals, or deltas).
    let lines: Vec<&str> = script.lines().collect();
    let mut decls: Vec<(usize, &str)> = Vec::new();
    let mut defs: BTreeMap<&str, Vec<(usize, &str)>> = BTreeMap::new();
    let mut kept_indices: Vec<usize> = Vec::with_capacity(lines.len());
    let mut need: BTreeSet<&str> = BTreeSet::new();
    let mut stack: Vec<&str> = Vec::new();

    for (idx, &line) in lines.iter().enumerate() {
        if let Some(rest) = line.strip_prefix("(declare-const ") {
            if let Some(sp) = rest.find(' ') {
                decls.push((idx, &rest[..sp]));
                continue;
            }
        }
        let def_lhs = line
            .strip_prefix("(assert (= ")
            .or_else(|| line.strip_prefix("(assert (=> "))
            .and_then(|r| r.strip_suffix("))"))
            .and_then(|r| r.find(' ').map(|sp| (&r[..sp], &r[sp + 1..])))
            .filter(|(sym, _)| is_ssa_def_name(sym));
        if let Some((sym, rhs)) = def_lhs {
            defs.entry(sym).or_default().push((idx, rhs));
            continue;
        }
        kept_indices.push(idx);
        for_each_smt_ident(line, |id| {
            if need.insert(id) {
                stack.push(id);
            }
        });
    }
    for root in extra_roots {
        for_each_smt_ident(root, |id| {
            if need.insert(id) {
                stack.push(id);
            }
        });
    }
    while let Some(sym) = stack.pop() {
        if let Some(entries) = defs.get(sym) {
            for &(idx, rhs) in entries {
                kept_indices.push(idx);
                for_each_smt_ident(rhs, |id| {
                    if need.insert(id) {
                        stack.push(id);
                    }
                });
            }
        }
    }
    for (idx, sym) in decls {
        if need.contains(sym) {
            kept_indices.push(idx);
        }
    }
    kept_indices.sort_unstable();
    let mut out = String::with_capacity(script.len());
    for idx in kept_indices {
        out.push_str(lines[idx]);
        out.push('\n');
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AufliaSort {
    Bool,
    Bv(u32),
    Array(u32),
}

#[derive(Clone)]
struct AufliaCtx {
    sorts: BTreeMap<String, AufliaSort>,
    select_bounds: BTreeMap<String, u32>,
    pow2_caps: BTreeSet<(String, u32)>,
    bvand_widths: BTreeSet<u32>,
    bvand_bounds: BTreeMap<String, (String, String, Option<String>)>,
    approx: bool,
}

fn parse_bv_sort_width(s: &Sexp) -> Option<u32> {
    let Sexp::List(parts) = s else {
        return None;
    };
    if parts.len() == 3
        && matches!(&parts[0], Sexp::Atom(a) if a == "_")
        && matches!(&parts[1], Sexp::Atom(b) if b == "BitVec")
    {
        if let Sexp::Atom(w) = &parts[2] {
            let width = w.parse::<u32>().ok()?;
            return (1..=64).contains(&width).then_some(width);
        }
    }
    None
}

fn parse_bv_lit(s: &Sexp) -> Option<(u128, u32)> {
    let Sexp::List(parts) = s else {
        return None;
    };
    if parts.len() == 3 && matches!(&parts[0], Sexp::Atom(a) if a == "_") {
        if let (Sexp::Atom(val_s), Sexp::Atom(w_s)) = (&parts[1], &parts[2]) {
            let digits = val_s.strip_prefix("bv")?;
            let width = w_s.parse::<u32>().ok()?;
            let val = digits.parse::<u128>().ok()?;
            if (1..=64).contains(&width) && val < (1u128 << width) {
                return Some((val, width));
            }
        }
    }
    None
}

fn parse_auflia_sort(s: &Sexp) -> Option<(String, AufliaSort)> {
    if matches!(s, Sexp::Atom(a) if a == "Bool") {
        return Some(("Bool".to_owned(), AufliaSort::Bool));
    }
    if let Some(w) = parse_bv_sort_width(s) {
        return Some(("Int".to_owned(), AufliaSort::Bv(w)));
    }
    let Sexp::List(parts) = s else {
        return None;
    };
    if parts.len() == 3 && matches!(&parts[0], Sexp::Atom(a) if a == "Array") {
        let _idx_w = parse_bv_sort_width(&parts[1])?;
        let val_w = parse_bv_sort_width(&parts[2])?;
        return Some(("(Array Int Int)".to_owned(), AufliaSort::Array(val_w)));
    }
    None
}

impl AufliaCtx {
    fn new() -> Self {
        Self {
            sorts: BTreeMap::new(),
            select_bounds: BTreeMap::new(),
            pow2_caps: BTreeSet::new(),
            bvand_widths: BTreeSet::new(),
            bvand_bounds: BTreeMap::new(),
            approx: false,
        }
    }

    /// Record top-level positive `(= (bvand cap (bvsub cap (_ bv1 w))) (_ bv0 w))` facts
    /// (symmetric on `=` / `bvand` operands).
    fn record_pow2_fact(&mut self, e: &Sexp) {
        let Sexp::List(eq) = e else {
            return;
        };
        if eq.len() != 3 || !matches!(&eq[0], Sexp::Atom(op) if op == "=") {
            return;
        }
        let check = |lhs: &Sexp, rhs: &Sexp| -> Option<(String, u32)> {
            let (0, zw) = parse_bv_lit(rhs)? else {
                return None;
            };
            let Sexp::List(ap) = lhs else {
                return None;
            };
            if ap.len() != 3 || !matches!(&ap[0], Sexp::Atom(op) if op == "bvand") {
                return None;
            }
            for (c_node, m_node) in [(&ap[1], &ap[2]), (&ap[2], &ap[1])] {
                let Sexp::Atom(cap) = c_node else {
                    continue;
                };
                let Sexp::List(sp) = m_node else {
                    continue;
                };
                if sp.len() == 3
                    && matches!(&sp[0], Sexp::Atom(op) if op == "bvsub")
                    && matches!(&sp[1], Sexp::Atom(s) if s == cap)
                    && matches!(parse_bv_lit(&sp[2]), Some((1, w)) if w == zw)
                {
                    return Some((cap.clone(), zw));
                }
            }
            None
        };
        if let Some(pair) = check(&eq[1], &eq[2]).or_else(|| check(&eq[2], &eq[1])) {
            self.pow2_caps.insert(pair);
        }
    }

    fn conv_expr(&mut self, e: &Sexp) -> Option<(String, AufliaSort)> {
        match e {
            Sexp::Atom(a) => match a.as_str() {
                "true" | "false" => Some((a.clone(), AufliaSort::Bool)),
                _ => self.sorts.get(a).copied().map(|s| (a.clone(), s)),
            },
            Sexp::List(parts) => {
                if let Some((val, w)) = parse_bv_lit(e) {
                    return Some((val.to_string(), AufliaSort::Bv(w)));
                }
                let head = parts.first()?;
                if let Sexp::List(idx_op) = head {
                    if parts.len() != 2
                        || idx_op.is_empty()
                        || !matches!(&idx_op[0], Sexp::Atom(a) if a == "_")
                    {
                        return None;
                    }
                    let (inner, AufliaSort::Bv(w)) = self.conv_expr(&parts[1])? else {
                        return None;
                    };
                    match idx_op.get(1) {
                        Some(Sexp::Atom(op)) if op == "zero_extend" && idx_op.len() == 3 => {
                            let Sexp::Atom(k_s) = &idx_op[2] else {
                                return None;
                            };
                            let k = k_s.parse::<u32>().ok()?;
                            let nw = w.checked_add(k)?;
                            return (nw <= 64).then_some((inner, AufliaSort::Bv(nw)));
                        }
                        Some(Sexp::Atom(op)) if op == "extract" && idx_op.len() == 4 => {
                            let (Sexp::Atom(hi_s), Sexp::Atom(lo_s)) = (&idx_op[2], &idx_op[3])
                            else {
                                return None;
                            };
                            let hi = hi_s.parse::<u32>().ok()?;
                            let lo = lo_s.parse::<u32>().ok()?;
                            if lo != 0 || hi >= w {
                                return None;
                            }
                            let nw = hi + 1;
                            if nw == w {
                                return Some((inner, AufliaSort::Bv(w)));
                            }
                            return Some((
                                format!("(mod {inner} {})", 1u128 << nw),
                                AufliaSort::Bv(nw),
                            ));
                        }
                        _ => return None,
                    }
                }
                let Sexp::Atom(op) = head else {
                    return None;
                };
                match op.as_str() {
                    "bvadd" | "bvsub" if parts.len() == 3 => {
                        let (a, AufliaSort::Bv(wa)) = self.conv_expr(&parts[1])? else {
                            return None;
                        };
                        let (b, AufliaSort::Bv(wb)) = self.conv_expr(&parts[2])? else {
                            return None;
                        };
                        if wa != wb {
                            return None;
                        }
                        let m = 1u128 << wa;
                        // Exact modular wraparound over `[0, m)` without introducing `mod`.
                        let expr = if op == "bvadd" {
                            let sum = format!("(+ {a} {b})");
                            format!("(ite (< {sum} {m}) {sum} (- {sum} {m}))")
                        } else {
                            let diff = format!("(- {a} {b})");
                            format!("(ite (>= {diff} 0) {diff} (+ {diff} {m}))")
                        };
                        Some((expr, AufliaSort::Bv(wa)))
                    }
                    "bvudiv" | "bvurem" if parts.len() == 3 => {
                        let (a, AufliaSort::Bv(wa)) = self.conv_expr(&parts[1])? else {
                            return None;
                        };
                        let (k, wb) = parse_bv_lit(&parts[2])?;
                        if wa != wb || k == 0 {
                            return None;
                        }
                        let iop = if op == "bvudiv" { "div" } else { "mod" };
                        Some((format!("({iop} {a} {k})"), AufliaSort::Bv(wa)))
                    }
                    "bvult" | "bvule" | "bvugt" | "bvuge" if parts.len() == 3 => {
                        let (a, AufliaSort::Bv(wa)) = self.conv_expr(&parts[1])? else {
                            return None;
                        };
                        let (b, AufliaSort::Bv(wb)) = self.conv_expr(&parts[2])? else {
                            return None;
                        };
                        if wa != wb {
                            return None;
                        }
                        let iop = match op.as_str() {
                            "bvult" => "<",
                            "bvule" => "<=",
                            "bvugt" => ">",
                            _ => ">=",
                        };
                        Some((format!("({iop} {a} {b})"), AufliaSort::Bool))
                    }
                    "and" | "or" | "=>" | "not" if parts.len() >= 2 => {
                        let mut args = Vec::with_capacity(parts.len() - 1);
                        for p in &parts[1..] {
                            let (s, AufliaSort::Bool) = self.conv_expr(p)? else {
                                return None;
                            };
                            args.push(s);
                        }
                        Some((format!("({op} {})", args.join(" ")), AufliaSort::Bool))
                    }
                    "=" | "distinct" if parts.len() == 3 => {
                        let (a, sa) = self.conv_expr(&parts[1])?;
                        let (b, sb) = self.conv_expr(&parts[2])?;
                        if sa != sb {
                            return None;
                        }
                        Some((format!("({op} {a} {b})"), AufliaSort::Bool))
                    }
                    "ite" if parts.len() == 4 => {
                        let (c, AufliaSort::Bool) = self.conv_expr(&parts[1])? else {
                            return None;
                        };
                        let (t, st) = self.conv_expr(&parts[2])?;
                        let (f, sf) = self.conv_expr(&parts[3])?;
                        if st != sf {
                            return None;
                        }
                        Some((format!("(ite {c} {t} {f})"), st))
                    }
                    "select" if parts.len() == 3 => {
                        let (arr, AufliaSort::Array(rw)) = self.conv_expr(&parts[1])? else {
                            return None;
                        };
                        let (idx, AufliaSort::Bv(_)) = self.conv_expr(&parts[2])? else {
                            return None;
                        };
                        let sel = format!("(select {arr} {idx})");
                        self.select_bounds.insert(sel.clone(), rw);
                        Some((sel, AufliaSort::Bv(rw)))
                    }
                    "store" if parts.len() == 4 => {
                        let (arr, AufliaSort::Array(rw)) = self.conv_expr(&parts[1])? else {
                            return None;
                        };
                        let (idx, AufliaSort::Bv(_)) = self.conv_expr(&parts[2])? else {
                            return None;
                        };
                        let (val, AufliaSort::Bv(vw)) = self.conv_expr(&parts[3])? else {
                            return None;
                        };
                        if vw != rw {
                            return None;
                        }
                        Some((format!("(store {arr} {idx} {val})"), AufliaSort::Array(rw)))
                    }
                    "bvand" if parts.len() == 3 => {
                        let (a, AufliaSort::Bv(wa)) = self.conv_expr(&parts[1])? else {
                            return None;
                        };
                        let (b, AufliaSort::Bv(wb)) = self.conv_expr(&parts[2])? else {
                            return None;
                        };
                        if wa != wb {
                            return None;
                        }
                        // Sound over-approximation: congruence plus `0 <= bvand(a, b) <= min(a, b)`.
                        // Marks `approx = true` so callers only trust `unsat` and fall back to exact
                        // `QF_AUFBV` on `sat`/`unknown`.
                        let uf = format!("(__bvand_uf_{wa} {a} {b})");
                        let pow2_cap = match &parts[2] {
                            Sexp::List(sp)
                                if sp.len() == 3
                                    && matches!(&sp[0], Sexp::Atom(op) if op == "bvsub")
                                    && matches!(parse_bv_lit(&sp[2]), Some((1, w)) if w == wa) =>
                            {
                                match &sp[1] {
                                    Sexp::Atom(cap) if self.pow2_caps.contains(&(cap.clone(), wa)) => {
                                        Some(cap.clone())
                                    }
                                    _ => None,
                                }
                            }
                            _ => None,
                        };
                        self.bvand_widths.insert(wa);
                        self.bvand_bounds
                            .entry(uf.clone())
                            .or_insert((a, b, pow2_cap));
                        self.approx = true;
                        Some((uf, AufliaSort::Bv(wa)))
                    }
                    _ => None,
                }
            }
        }
    }
}

fn fmt_bvand_bound(uf: &str, a: &str, b: &str, pow2_cap: Option<&str>) -> String {
    let Some(w) = uf
        .strip_prefix("(__bvand_uf_")
        .and_then(|r| r.split_once(' '))
        .map(|(w, _)| w)
    else {
        return String::new();
    };
    let body = if let Some(cap) = pow2_cap {
        format!(
            "(and (<= 0 __slime_auflia_u) (<= __slime_auflia_u __slime_auflia_a) (<= __slime_auflia_u __slime_auflia_b) (=> (and (> {cap} 0) (< __slime_auflia_a (+ {cap} {cap}))) (= __slime_auflia_u (ite (< __slime_auflia_a {cap}) __slime_auflia_a (- __slime_auflia_a {cap})))))"
        )
    } else {
        "(and (<= 0 __slime_auflia_u) (<= __slime_auflia_u __slime_auflia_a) (<= __slime_auflia_u __slime_auflia_b))".to_owned()
    };
    format!(
        "(assert (let ((__slime_auflia_a {a}) (__slime_auflia_b {b})) (let ((__slime_auflia_u (__bvand_uf_{w} __slime_auflia_a __slime_auflia_b))) {body})))\n"
    )
}

// Expose the assumptions of a negated implication to the solver before it
// searches the consequent. Every term belongs to the goal. If conversion of
// any guard fails, the entire query must stay in the original BV logic.
fn append_auflia_goal(ctx: &mut AufliaCtx, goal: &Sexp, out: &mut String) -> Option<()> {
    let Some([inner]) = goal.arguments("not") else {
        let (term, AufliaSort::Bool) = ctx.conv_expr(goal)? else { return None };
        out.push_str(&format!("(assert {term})\n"));
        return Some(());
    };
    let mut tail = inner;
    while let Some([guard, next]) = tail.arguments("=>") {
        let guards = guard.arguments("and").unwrap_or_else(|| std::slice::from_ref(guard));
        for condition in guards {
            let (term, AufliaSort::Bool) = ctx.conv_expr(condition)? else { return None };
            out.push_str(&format!("(assert {term})\n"));
        }
        tail = next;
    }
    let (term, AufliaSort::Bool) = ctx.conv_expr(tail)? else { return None };
    out.push_str(&format!("(assert (not {term}))\n"));
    Some(())
}

/// Exact integer translation of `QF_AUFBV` arithmetic and array queries into `QF_AUFLIA`
/// (with `[0, 2^w)` bounds on every scalar BV variable and `select` term).
/// Unsupported positive top-level conjuncts (e.g. `bvand`) are soundly dropped and flagged via
/// the returned `dropped` boolean so callers can fall back to `QF_AUFBV` when non-`unsat`.
fn qf_aufbv_to_auflia(script: &str) -> Option<(String, bool)> {
    render_auflia(script, AufliaCheck::Default)
}

enum AufliaCheck {
    Default,
    Retry,
}

fn render_auflia(script: &str, check: AufliaCheck) -> Option<(String, bool)> {
    let forms = parse_sexps(script);
    let mut ctx = AufliaCtx::new();
    let mut out = String::from("(set-logic QF_AUFLIA)\n");
    let mut scalar_bounds = Vec::new();
    let mut asserts = Vec::new();
    let mut is_qf_aufbv = false;
    let mut has_check_sat = false;
    let mut dropped = false;

    for f in &forms {
        let Sexp::List(parts) = f else {
            return None;
        };
        let Some(Sexp::Atom(head)) = parts.first() else {
            return None;
        };
        match head.as_str() {
            "set-logic" if parts.len() == 2 => {
                is_qf_aufbv = matches!(&parts[1], Sexp::Atom(l) if l == "QF_AUFBV");
            }
            "declare-const" if parts.len() == 3 => {
                let Sexp::Atom(name) = &parts[1] else {
                    return None;
                };
                let (sort_s, sort_info) = parse_auflia_sort(&parts[2])?;
                ctx.sorts.insert(name.clone(), sort_info);
                out.push_str(&format!("(declare-const {name} {sort_s})\n"));
                if let AufliaSort::Bv(w) = sort_info {
                    scalar_bounds.push(format!(
                        "(assert (and (<= 0 {name}) (< {name} {})))\n",
                        1u128 << w
                    ));
                }
            }
            "assert" if parts.len() == 2 => asserts.push(&parts[1]),
            "check-sat" if parts.len() == 1 => has_check_sat = true,
            _ => return None,
        }
    }
    if !is_qf_aufbv || !has_check_sat || asserts.is_empty() {
        return None;
    }
    let last_idx = asserts.len() - 1;
    for &a in &asserts[..last_idx] {
        let conj_parts: Vec<&Sexp> = match a {
            Sexp::List(p) if matches!(p.first(), Some(Sexp::Atom(op)) if op == "and") => {
                p[1..].iter().collect()
            }
            _ => vec![a],
        };
        for c in conj_parts {
            ctx.record_pow2_fact(c);
        }
    }
    let mut body = String::new();
    for (idx, &a) in asserts.iter().enumerate() {
        if idx == last_idx {
            append_auflia_goal(&mut ctx, a, &mut body)?;
            continue;
        }
        let conj_parts: Vec<&Sexp> = match a {
            Sexp::List(p) if matches!(p.first(), Some(Sexp::Atom(op)) if op == "and") => {
                p[1..].iter().collect()
            }
            _ => vec![a],
        };
        for c in conj_parts {
            match ctx.conv_expr(c) {
                Some((s, AufliaSort::Bool)) => body.push_str(&format!("(assert {s})\n")),
                _ => dropped = true,
            }
        }
    }
    for w in &ctx.bvand_widths {
        out.push_str(&format!("(declare-fun __bvand_uf_{w} (Int Int) Int)\n"));
    }
    for b in scalar_bounds {
        out.push_str(&b);
    }
    for (sel, w) in ctx.select_bounds {
        out.push_str(&format!(
            "(assert (and (<= 0 {sel}) (< {sel} {})))\n",
            1u128 << w
        ));
    }
    for (uf, (a, b, pow2_cap)) in ctx.bvand_bounds {
        out.push_str(&fmt_bvand_bound(&uf, &a, &b, pow2_cap.as_deref()));
    }
    out.push_str(&body);
    out.push_str(match check {
        AufliaCheck::Default => "(check-sat)\n",
        // Wraparound arithmetic creates nested conditionals inside array
        // indices. For a retry, simplify the guards, lift term ITEs, then
        // propagate the resulting equations before the same SMT check.
        // Only UNSAT retires a retry. All other outcomes take the original
        // standalone path, including exact bitvector fallback.
        AufliaCheck::Retry => concat!(
            "(check-sat-using (then simplify propagate-values solve-eqs ",
            "elim-term-ite simplify propagate-values solve-eqs smt))\n"
        ),
    });
    Some((out, dropped || ctx.approx))
}

fn qf_scope_to_auflia(prefix: &str, deltas: &[&str]) -> Option<(String, Vec<Option<String>>)> {
    let mut ctx = AufliaCtx::new();
    let mut out = String::from("(set-logic QF_AUFLIA)\n");
    let mut scalar_bounds = Vec::new();
    let mut body = String::new();
    let mut is_qf_aufbv = false;
    let pfx_forms = parse_sexps(prefix);
    for f in &pfx_forms {
        if let Sexp::List(parts) = f {
            if parts.len() == 2 && matches!(&parts[0], Sexp::Atom(h) if h == "assert") {
                let conj_parts: Vec<&Sexp> = match &parts[1] {
                    Sexp::List(p) if matches!(p.first(), Some(Sexp::Atom(op)) if op == "and") => {
                        p[1..].iter().collect()
                    }
                    other => vec![other],
                };
                for c in conj_parts {
                    ctx.record_pow2_fact(c);
                }
            }
        }
    }
    for f in &pfx_forms {
        let Sexp::List(parts) = f else {
            return None;
        };
        let Some(Sexp::Atom(head)) = parts.first() else {
            return None;
        };
        match head.as_str() {
            "set-logic" if parts.len() == 2 => {
                is_qf_aufbv = matches!(&parts[1], Sexp::Atom(l) if l == "QF_AUFBV");
            }
            "declare-const" if parts.len() == 3 => {
                let Sexp::Atom(name) = &parts[1] else {
                    return None;
                };
                let (sort_s, sort_info) = parse_auflia_sort(&parts[2])?;
                ctx.sorts.insert(name.clone(), sort_info);
                out.push_str(&format!("(declare-const {name} {sort_s})\n"));
                if let AufliaSort::Bv(w) = sort_info {
                    scalar_bounds.push(format!(
                        "(assert (and (<= 0 {name}) (< {name} {})))\n",
                        1u128 << w
                    ));
                }
            }
            "assert" if parts.len() == 2 => {
                let conj_parts: Vec<&Sexp> = match &parts[1] {
                    Sexp::List(p) if matches!(p.first(), Some(Sexp::Atom(op)) if op == "and") => {
                        p[1..].iter().collect()
                    }
                    other => vec![other],
                };
                for c in conj_parts {
                    if let Some((s, AufliaSort::Bool)) = ctx.conv_expr(c) {
                        body.push_str(&format!("(assert {s})\n"));
                    }
                }
            }
            _ => return None,
        }
    }
    if !is_qf_aufbv {
        return None;
    }
    for b in scalar_bounds {
        out.push_str(&b);
    }
    for (sel, w) in &ctx.select_bounds {
        out.push_str(&format!(
            "(assert (and (<= 0 {sel}) (< {sel} {})))\n",
            1u128 << *w
        ));
    }
    out.push_str(&body);
    let mut all_bvand_widths = ctx.bvand_widths.clone();
    let mut converted_deltas = Vec::with_capacity(deltas.len());
    for delta in deltas {
        let mut dctx = AufliaCtx {
            sorts: ctx.sorts.clone(),
            select_bounds: BTreeMap::new(),
            pow2_caps: ctx.pow2_caps.clone(),
            bvand_widths: BTreeSet::new(),
            bvand_bounds: BTreeMap::new(),
            approx: false,
        };
        let mut dout = String::new();
        let mut dbounds = Vec::new();
        let mut dasserts = Vec::new();
        let mut ok = true;
        let delta_forms = parse_sexps(delta);
        for f in &delta_forms {
            let Sexp::List(parts) = f else {
                ok = false;
                break;
            };
            let Some(Sexp::Atom(head)) = parts.first() else {
                ok = false;
                break;
            };
            match head.as_str() {
                "declare-const" if parts.len() == 3 => {
                    let Sexp::Atom(name) = &parts[1] else {
                        ok = false;
                        break;
                    };
                    let Some((sort_s, sort_info)) = parse_auflia_sort(&parts[2]) else {
                        ok = false;
                        break;
                    };
                    dctx.sorts.insert(name.clone(), sort_info);
                    dout.push_str(&format!("(declare-const {name} {sort_s})\n"));
                    if let AufliaSort::Bv(w) = sort_info {
                        dbounds.push(format!(
                            "(assert (and (<= 0 {name}) (< {name} {})))\n",
                            1u128 << w
                        ));
                    }
                }
                "assert" if parts.len() == 2 => dasserts.push(&parts[1]),
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok || dasserts.is_empty() {
            converted_deltas.push(None);
            continue;
        }
        let mut dbody = String::new();
        let last = dasserts.len() - 1;
        for (i, &a) in dasserts.iter().enumerate() {
            match dctx.conv_expr(a) {
                Some((s, AufliaSort::Bool)) => dbody.push_str(&format!("(assert {s})\n")),
                _ if i == last => {
                    ok = false;
                    break;
                }
                _ => {}
            }
        }
        if !ok {
            converted_deltas.push(None);
            continue;
        }
        for b in dbounds {
            dout.push_str(&b);
        }
        for (sel, w) in dctx.select_bounds {
            if !ctx.select_bounds.contains_key(&sel) {
                dout.push_str(&format!(
                    "(assert (and (<= 0 {sel}) (< {sel} {})))\n",
                    1u128 << w
                ));
            }
        }
        all_bvand_widths.extend(dctx.bvand_widths);
        for (uf, (a, b, pow2_cap)) in dctx.bvand_bounds {
            if !ctx.bvand_bounds.contains_key(&uf) {
                dout.push_str(&fmt_bvand_bound(&uf, &a, &b, pow2_cap.as_deref()));
            }
        }
        dout.push_str(&dbody);
        converted_deltas.push(Some(dout));
    }
    let mut full_out = String::from("(set-logic QF_AUFLIA)\n");
    for w in all_bvand_widths {
        full_out.push_str(&format!("(declare-fun __bvand_uf_{w} (Int Int) Int)\n"));
    }
    let rest = out.strip_prefix("(set-logic QF_AUFLIA)\n").unwrap_or(&out);
    full_out.push_str(rest);
    for (uf, (a, b, pow2_cap)) in ctx.bvand_bounds {
        full_out.push_str(&fmt_bvand_bound(&uf, &a, &b, pow2_cap.as_deref()));
    }
    Some((full_out, converted_deltas))
}

fn run_qf_auflia_first(
    z3_path: &str,
    script: &str,
    timeout_ms: u64,
    trust_sat_for_promote: bool,
) -> Z3Run {
    let start = Instant::now();
    if let Some((lia, dropped)) = qf_aufbv_to_auflia(script) {
        match run_z3(z3_path, &lia, timeout_ms.min(600)) {
            Z3Run::Unsat => return Z3Run::Unsat,
            Z3Run::Sat(m) if !dropped || trust_sat_for_promote => return Z3Run::Sat(m),
            _ => {}
        }
    }
    let spent = start.elapsed().as_millis() as u64;
    let rem = timeout_ms.saturating_sub(spent);
    if rem == 0 {
        return Z3Run::Timeout;
    }
    run_z3(z3_path, script, rem)
}

fn split_chained_inv_sexp(sexp: &Sexp) -> Option<(String, String)> {
    let Sexp::List(eqp) = sexp else {
        return None;
    };
    if eqp.len() != 3 || !matches!(&eqp[0], Sexp::Atom(op) if op == "=") {
        return None;
    }
    let Sexp::Atom(sym) = &eqp[1] else {
        return None;
    };
    if !sym.starts_with("inv_") && !sym.starts_with("einv_") && !sym.starts_with("post_") {
        return None;
    }
    let Sexp::List(andp) = &eqp[2] else {
        return None;
    };
    if andp.len() < 3 || !matches!(&andp[0], Sexp::Atom(op) if op == "and") {
        return None;
    }
    let mut qf_parts = Vec::new();
    let mut has_quant = false;
    for part in &andp[1..] {
        let s = part.to_smt();
        if needs_logic_all(&s) {
            has_quant = true;
        } else {
            qf_parts.push(s);
        }
    }
    if !has_quant || qf_parts.is_empty() {
        return None;
    }
    let qf_expr = if qf_parts.len() == 1 {
        qf_parts.remove(0)
    } else {
        format!("(and {})", qf_parts.join(" "))
    };
    Some((sym.clone(), qf_expr))
}

fn weaken_chained_hyp_mode(
    axiom: &str,
    uses_pd0: bool,
    mode: u8,
    drop_nested_forall: bool,
    is_disjoint_quant: &dyn Fn(&str) -> bool,
) -> Option<String> {
    // Matches `(= hyp_name (and prev_hyp body))` where `hyp_name` starts with `inv_` or `einv_`.
    let rest = axiom.strip_prefix("(= ")?;
    let sp = rest.find(' ')?;
    let sym = &rest[..sp];
    if !sym.starts_with("inv_") && !sym.starts_with("einv_") {
        return None;
    }
    let rhs = rest[sp + 1..].strip_suffix(')')?;
    let inner = rhs.strip_prefix("(and ")?;
    let sp2 = inner.find(' ')?;
    let prev = &inner[..sp2];
    if !prev.starts_with("inv_") && !prev.starts_with("einv_") {
        return None;
    }
    let body = &inner[sp2 + 1..inner.len() - 1];
    let drop_body = (!uses_pd0 && body.contains("probe_dist0"))
        || (is_disjoint_quant(body) && (body.contains("(forall ") || body.contains("(exists ")))
        || (drop_nested_forall && body.matches("(forall ").count() >= 2)
        || (mode == 1 && uses_pd0 && body.contains("(forall ") && !body.contains("(exists "))
        || (mode == 2 && body.contains("(forall ") && !body.contains("(exists "));
    if drop_body {
        Some(format!("(= {sym} {prev})"))
    } else {
        None
    }
}

fn collect_modified_slice_fields(stmts: &[VStmt]) -> BTreeMap<String, Option<BTreeSet<usize>>> {
    fn walk(stmts: &[VStmt], out: &mut BTreeMap<String, Option<BTreeSet<usize>>>) {
        for s in stmts {
            match s {
                VStmt::Assign { target, .. } => match target {
                    AssignTarget::Field { base, name } => {
                        if let AssignTarget::Index { base: ibase, .. } = base.as_ref() {
                            if let AssignTarget::Var(v) = ibase.as_ref() {
                                if let Ok(fi) = name.parse::<usize>() {
                                    match out.get_mut(v) {
                                        Some(None) => {}
                                        Some(Some(set)) => {
                                            set.insert(fi);
                                        }
                                        None => {
                                            let mut set = BTreeSet::new();
                                            set.insert(fi);
                                            out.insert(v.clone(), Some(set));
                                        }
                                    }
                                    continue;
                                }
                            }
                        }
                        out.insert(target.root_var().to_owned(), None);
                    }
                    _ => {
                        out.insert(target.root_var().to_owned(), None);
                    }
                },
                VStmt::If {
                    then_body,
                    else_body,
                    ..
                } => {
                    walk(then_body, out);
                    walk(else_body, out);
                }
                VStmt::While { body, .. } | VStmt::ForRange { body, .. } => walk(body, out),
                _ => {}
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(stmts, &mut out);
    out
}

fn sym_get_field(base: &SymVal, name: &str) -> Result<SymVal, String> {
    match base {
        SymVal::Struct { fields, .. } => fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .ok_or_else(|| format!("unknown field `{name}`")),
        SymVal::Tuple(ts) => {
            let idx = name.parse::<usize>().map_err(|_| format!("bad tuple field `{name}`"))?;
            ts.get(idx).cloned().ok_or_else(|| "tuple index OOB".to_owned())
        }
        _ => Err("field access on non-struct/tuple SMT term".to_owned()),
    }
}

fn sym_set_field(base: SymVal, name: &str, val: SymVal) -> Result<SymVal, String> {
    match base {
        SymVal::Struct { name: sn, mut fields } => {
            let slot = fields
                .iter_mut()
                .find(|(k, _)| k == name)
                .ok_or_else(|| format!("unknown field `{name}`"))?;
            slot.1 = val;
            Ok(SymVal::Struct { name: sn, fields })
        }
        SymVal::Tuple(mut ts) => {
            let idx = name.parse::<usize>().map_err(|_| format!("bad tuple field `{name}`"))?;
            let slot = ts.get_mut(idx).ok_or_else(|| "tuple index OOB".to_owned())?;
            *slot = val;
            Ok(SymVal::Tuple(ts))
        }
        _ => Err("field update on non-struct/tuple SMT term".to_owned()),
    }
}

fn eq_sym(a: &SymVal, b: &SymVal, pw: u16, fresh: &mut impl FnMut(&str) -> String) -> Result<String, String> {
    match (a, b) {
        (SymVal::Scalar(x), SymVal::Scalar(y)) => Ok(format!("(= {x} {y})")),
        (SymVal::Slice { arrays: dx, len: lx }, SymVal::Slice { arrays: dy, len: ly }) => {
            let mut checks = Vec::new();
            for (ax, ay) in dx.iter().zip(dy) {
                if ax != ay {
                    let qi = fresh("eq_i");
                    checks.push(format!(
                        "(forall (({qi} (_ BitVec {pw}))) (=> (bvult {qi} {lx}) (= (select {ax} {qi}) (select {ay} {qi}))))"
                    ));
                }
            }
            if checks.is_empty() {
                Ok(format!("(= {lx} {ly})"))
            } else {
                Ok(format!("(and (= {lx} {ly}) {})", checks.join(" ")))
            }
        }
        (SymVal::Tuple(xs), SymVal::Tuple(ys)) => {
            let parts: Vec<String> = xs.iter().zip(ys).map(|(p, q)| eq_sym(p, q, pw, fresh)).collect::<Result<_, _>>()?;
            Ok(format!("(and {})", parts.join(" ")))
        }
        (SymVal::Struct { fields: fx, .. }, SymVal::Struct { fields: fy, .. }) => {
            let parts: Vec<String> = fx.iter().zip(fy).map(|((_, p), (_, q))| eq_sym(p, q, pw, fresh)).collect::<Result<_, _>>()?;
            Ok(format!("(and {})", parts.join(" ")))
        }
        (SymVal::Option { is_some: ax, payload: px }, SymVal::Option { is_some: ay, payload: py }) => {
            Ok(format!(
                "(and (= {ax} {ay}) (=> {ax} {}))",
                eq_sym(px, py, pw, fresh)?
            ))
        }
        (SymVal::Result { is_ok: ax, ok: okx, err: errx }, SymVal::Result { is_ok: ay, ok: oky, err: erry }) => {
            Ok(format!(
                "(and (= {ax} {ay}) (ite {ax} {} {}))",
                eq_sym(okx, oky, pw, fresh)?,
                eq_sym(errx, erry, pw, fresh)?
            ))
        }
        (SymVal::Enum { tag: tx, payloads: px, .. }, SymVal::Enum { tag: ty, payloads: py, .. }) => {
            let mut parts = vec![format!("(= {tx} {ty})")];
            for (vidx, (vps, vqs)) in px.iter().zip(py).enumerate() {
                if !vps.is_empty() {
                    let peqs: Vec<String> = vps
                        .iter()
                        .zip(vqs)
                        .map(|(p, q)| eq_sym(p, q, pw, fresh))
                        .collect::<Result<_, _>>()?;
                    let body = if peqs.len() == 1 {
                        peqs[0].clone()
                    } else {
                        format!("(and {})", peqs.join(" "))
                    };
                    parts.push(format!("(=> (= {tx} (_ bv{vidx} 32)) {body})"));
                }
            }
            Ok(if parts.len() == 1 {
                parts[0].clone()
            } else {
                format!("(and {})", parts.join(" "))
            })
        }
        _ => Err("incompatible SMT values in equality".to_owned()),
    }
}

fn ite_sym(cond: &str, t: &SymVal, e: &SymVal) -> Result<SymVal, String> {
    if cond == "true" {
        return Ok(t.clone());
    }
    if cond == "false" {
        return Ok(e.clone());
    }
    match (t, e) {
        (SymVal::Scalar(x), SymVal::Scalar(y)) => {
            if x == y {
                Ok(t.clone())
            } else {
                Ok(SymVal::Scalar(format!("(ite {cond} {x} {y})")))
            }
        }
        (SymVal::Slice { arrays: dx, len: lx }, SymVal::Slice { arrays: dy, len: ly }) => {
            Ok(SymVal::Slice {
                arrays: dx
                    .iter()
                    .zip(dy)
                    .map(|(ax, ay)| if ax == ay { ax.clone() } else { format!("(ite {cond} {ax} {ay})") })
                    .collect(),
                len: if lx == ly { lx.clone() } else { format!("(ite {cond} {lx} {ly})") },
            })
        }
        (SymVal::Tuple(xs), SymVal::Tuple(ys)) => Ok(SymVal::Tuple(
            xs.iter().zip(ys).map(|(p, q)| ite_sym(cond, p, q)).collect::<Result<Vec<_>, _>>()?,
        )),
        (SymVal::Struct { name, fields: fx }, SymVal::Struct { fields: fy, .. }) => Ok(SymVal::Struct {
            name: name.clone(),
            fields: fx
                .iter()
                .zip(fy)
                .map(|((k, p), (_, q))| Ok((k.clone(), ite_sym(cond, p, q)?)))
                .collect::<Result<Vec<_>, String>>()?,
        }),
        (SymVal::Option { is_some: ax, payload: px }, SymVal::Option { is_some: ay, payload: py }) => Ok(SymVal::Option {
            is_some: format!("(ite {cond} {ax} {ay})"),
            payload: Box::new(ite_sym(cond, px, py)?),
        }),
        (SymVal::Result { is_ok: ax, ok: okx, err: errx }, SymVal::Result { is_ok: ay, ok: oky, err: erry }) => Ok(SymVal::Result {
            is_ok: format!("(ite {cond} {ax} {ay})"),
            ok: Box::new(ite_sym(cond, okx, oky)?),
            err: Box::new(ite_sym(cond, errx, erry)?),
        }),
        (SymVal::Enum { name, tag: tx, payloads: px }, SymVal::Enum { tag: ty, payloads: py, .. }) => {
            let mut np = Vec::new();
            for (vps, vqs) in px.iter().zip(py) {
                let mut row = Vec::new();
                for (p, q) in vps.iter().zip(vqs) {
                    row.push(ite_sym(cond, p, q)?);
                }
                np.push(row);
            }
            Ok(SymVal::Enum {
                name: name.clone(),
                tag: format!("(ite {cond} {tx} {ty})"),
                payloads: np,
            })
        }
        _ => Err("incompatible SMT branches in ite".to_owned()),
    }
}

fn enc_pattern(pat: &VPattern, val: &SymVal, env: &mut BTreeMap<String, SymVal>) -> Result<String, String> {
    match (pat, val) {
        (VPattern::Wildcard, _) => Ok("true".to_owned()),
        (VPattern::Bind(name), _) => {
            env.insert(name.clone(), val.clone());
            Ok("true".to_owned())
        }
        (VPattern::OptionNone, SymVal::Option { is_some, .. }) => Ok(format!("(not {is_some})")),
        (VPattern::OptionSome(inner), SymVal::Option { is_some, payload }) => {
            let pc = enc_pattern(inner, payload, env)?;
            Ok(and_bool(is_some, &pc))
        }
        (VPattern::ResultOk(inner), SymVal::Result { is_ok, ok, .. }) => {
            let pc = enc_pattern(inner, ok, env)?;
            Ok(and_bool(is_ok, &pc))
        }
        (VPattern::ResultErr(inner), SymVal::Result { is_ok, err, .. }) => {
            let pc = enc_pattern(inner, err, env)?;
            Ok(and_bool(&format!("(not {is_ok})"), &pc))
        }
        (VPattern::Lit(Value::Bool(b)), SymVal::Scalar(s)) => {
            Ok(if *b { s.clone() } else { format!("(not {s})") })
        }
        (VPattern::Lit(Value::Int { bits, val: n, .. }), SymVal::Scalar(s)) => {
            let mask = if *bits == 128 { u128::MAX } else { (1u128 << bits) - 1 };
            Ok(format!("(= {s} (_ bv{} {bits}))", (*n as u128) & mask))
        }
        _ => Err("unsupported pattern in SMT match encoder".to_owned()),
    }
}

fn and_bool(a: &str, b: &str) -> String {
    match (a, b) {
        ("false", _) | (_, "false") => "false".to_owned(),
        ("true", x) | (x, "true") => x.to_owned(),
        _ => format!("(and {a} {b})"),
    }
}

fn or_bool(a: &str, b: &str) -> String {
    match (a, b) {
        ("true", _) | (_, "true") => "true".to_owned(),
        ("false", x) | (x, "false") => x.to_owned(),
        _ => format!("(or {a} {b})"),
    }
}

fn implies(a: &str, b: &str) -> String {
    match (a, b) {
        ("false", _) | (_, "true") => "true".to_owned(),
        ("true", x) => x.to_owned(),
        _ => format!("(=> {a} {b})"),
    }
}

fn sanitize_ident(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

fn collect_whole_modified_vars(stmts: &[VStmt]) -> BTreeSet<String> {
    fn has_index(t: &AssignTarget) -> bool {
        match t {
            AssignTarget::Var(_) => false,
            AssignTarget::Field { base, .. } => has_index(base),
            AssignTarget::Index { .. } => true,
        }
    }
    let mut out = BTreeSet::new();
    for s in stmts {
        match s {
            VStmt::Assign { target, .. } if !has_index(target) => {
                out.insert(target.root_var().to_owned());
            }
            VStmt::If {
                then_body,
                else_body,
                ..
            } => {
                out.extend(collect_whole_modified_vars(then_body));
                out.extend(collect_whole_modified_vars(else_body));
            }
            VStmt::While { body, .. } | VStmt::ForRange { body, .. } => {
                out.extend(collect_whole_modified_vars(body));
            }
            _ => {}
        }
    }
    out
}

fn collect_modified_vars(stmts: &[VStmt]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for s in stmts {
        match s {
            VStmt::Assign { target, .. } => {
                out.insert(target.root_var().to_owned());
            }
            VStmt::If {
                then_body,
                else_body,
                ..
            } => {
                out.extend(collect_modified_vars(then_body));
                out.extend(collect_modified_vars(else_body));
            }
            VStmt::While { body, .. } | VStmt::ForRange { body, .. } => {
                out.extend(collect_modified_vars(body));
            }
            _ => {}
        }
    }
    out
}

fn contains_break_or_continue(stmts: &[VStmt]) -> bool {
    stmts.iter().any(|s| match s {
        VStmt::Break | VStmt::Continue => true,
        VStmt::If {
            then_body,
            else_body,
            ..
        } => contains_break_or_continue(then_body) || contains_break_or_continue(else_body),
        // Inner loops handle their own break/continue.
        VStmt::While { .. } | VStmt::ForRange { .. } => false,
        _ => false,
    })
}

fn stmts_mutate_slice(stmts: &[VStmt], var_tys: &BTreeMap<String, Ty>) -> bool {
    collect_modified_vars(stmts)
        .iter()
        .any(|v| matches!(var_tys.get(v), Some(Ty::Slice(_))))
}

fn stmts_have_loop(stmts: &[VStmt]) -> bool {
    stmts.iter().any(|s| match s {
        VStmt::While { .. } | VStmt::ForRange { .. } => true,
        VStmt::If {
            then_body,
            else_body,
            ..
        } => stmts_have_loop(then_body) || stmts_have_loop(else_body),
        _ => false,
    })
}

// ============================================================================
// Strict SMT-LIB2 S-expression model parser
// ============================================================================

#[derive(Clone, Debug)]
enum Sexp {
    Atom(String),
    List(Vec<Sexp>),
}

impl Sexp {
    fn arguments(&self, operator: &str) -> Option<&[Sexp]> {
        let Self::List(items) = self else { return None };
        match items.as_slice() {
            [Self::Atom(op), args @ ..] if op == operator => Some(args),
            _ => None,
        }
    }

    fn to_smt(&self) -> String {
        let mut out = String::new();
        self.write_smt(&mut out, None);
        out
    }

    // Render the final substitution directly. Earlier substitutions must
    // still run in order because their replacements may contain a later name.
    fn substituted_smt(&self, var: &str, replacement: &str) -> String {
        let mut out = String::new();
        self.write_smt(&mut out, Some((var, replacement)));
        out
    }

    fn write_smt(&self, out: &mut String, substitution: Option<(&str, &str)>) {
        match self {
            Self::Atom(s) => match substitution {
                Some((var, value)) if s == var => out.push_str(value),
                _ => out.push_str(s),
            },
            Self::List(items) => {
                let active = substitution.filter(|(var, _)| !shadows(items, var));
                out.push('(');
                for (i, item) in items.iter().enumerate() {
                    if i != 0 {
                        out.push(' ');
                    }
                    item.write_smt(out, active);
                }
                out.push(')');
            }
        }
    }
}

fn shadows(items: &[Sexp], var: &str) -> bool {
    let [Sexp::Atom(kw), Sexp::List(binders), _] = items else {
        return false;
    };
    matches!(kw.as_str(), "forall" | "exists")
        && binders.iter().any(|binder| {
            matches!(binder, Sexp::List(pair) if matches!(pair.first(), Some(Sexp::Atom(n)) if n == var))
        })
}

fn sexp_subst(s: &Sexp, var: &str, repl: &str) -> Sexp {
    match s {
        Sexp::Atom(a) if a == var => Sexp::Atom(repl.to_owned()),
        Sexp::Atom(_) => s.clone(),
        Sexp::List(items) if shadows(items, var) => s.clone(),
        Sexp::List(items) => Sexp::List(items.iter().map(|e| sexp_subst(e, var, repl)).collect()),
    }
}

fn parse_sexps(input: &str) -> Vec<Sexp> {
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        skip_ws(bytes, &mut i);
        if i >= bytes.len() {
            break;
        }
        if let Some(s) = parse_one_sexp(bytes, &mut i) {
            out.push(s);
        } else {
            break;
        }
    }
    out
}

fn skip_ws(b: &[u8], i: &mut usize) {
    while *i < b.len() {
        if b[*i].is_ascii_whitespace() {
            *i += 1;
        } else if b[*i] == b';' {
            while *i < b.len() && b[*i] != b'\n' {
                *i += 1;
            }
        } else {
            break;
        }
    }
}

fn parse_one_sexp(b: &[u8], i: &mut usize) -> Option<Sexp> {
    skip_ws(b, i);
    if *i >= b.len() {
        return None;
    }
    if b[*i] == b'(' {
        *i += 1;
        let mut items = Vec::new();
        loop {
            skip_ws(b, i);
            if *i >= b.len() {
                return None;
            }
            if b[*i] == b')' {
                *i += 1;
                return Some(Sexp::List(items));
            }
            items.push(parse_one_sexp(b, i)?);
        }
    } else if b[*i] == b'|' {
        let start = *i + 1;
        *i += 1;
        while *i < b.len() && b[*i] != b'|' {
            *i += 1;
        }
        let s = std::str::from_utf8(&b[start..*i]).ok()?.to_owned();
        if *i < b.len() {
            *i += 1;
        }
        Some(Sexp::Atom(s))
    } else {
        let start = *i;
        while *i < b.len() && !b[*i].is_ascii_whitespace() && b[*i] != b'(' && b[*i] != b')' {
            *i += 1;
        }
        let s = std::str::from_utf8(&b[start..*i]).ok()?.to_owned();
        Some(Sexp::Atom(s))
    }
}

fn parse_model_params(
    prog: &VProgram,
    stdout: &str,
    params: &[ParamSym],
    _ptr_bits: PointerBits,
    allow_huge_slices: bool,
) -> Option<Vec<(String, Value)>> {
    let sexps = parse_sexps(stdout);
    let model_list = sexps.into_iter().find_map(|s| match s {
        Sexp::List(items) if !items.is_empty() => match &items[0] {
            Sexp::Atom(a) if a == "define-fun" => Some(vec![Sexp::List(items)]),
            _ => Some(items),
        },
        _ => None,
    })?;
    let mut defs: BTreeMap<String, Sexp> = BTreeMap::new();
    for item in model_list {
        if let Sexp::List(parts) = item {
            if parts.len() == 5 {
                if let (Sexp::Atom(kw), Sexp::Atom(name)) = (&parts[0], &parts[1]) {
                    if kw == "define-fun" {
                        defs.insert(name.clone(), parts[4].clone());
                    }
                }
            }
        }
    }
    let mut out = Vec::with_capacity(params.len());
    for p in params {
        let v = decode_sym_value(prog, &p.sym, &p.ty, p.is_size, &defs, allow_huge_slices)?;
        out.push((p.name.clone(), v));
    }
    Some(out)
}

fn decode_sym_value(
    prog: &VProgram,
    sym: &SymVal,
    ty: &Ty,
    is_size: bool,
    defs: &BTreeMap<String, Sexp>,
    allow_huge_slices: bool,
) -> Option<Value> {
    match (sym, ty) {
        (_, Ty::Unit) => Some(Value::Unit),
        (SymVal::Scalar(name), Ty::Bool) => match defs.get(name) {
            Some(Sexp::Atom(a)) if a == "true" => Some(Value::Bool(true)),
            Some(Sexp::Atom(a)) if a == "false" => Some(Value::Bool(false)),
            None => Some(Value::Bool(false)),
            _ => None,
        },
        (SymVal::Scalar(name), Ty::Int { signed, bits }) => {
            let raw = match defs.get(name) {
                Some(expr) => parse_bv_u128(expr)?,
                None => 0,
            };
            let val = raw_bv_to_i128(raw, *signed, *bits);
            Value::int(*signed, *bits, val, is_size)
        }
        (SymVal::Slice { arrays, len }, Ty::Slice(elem)) => {
            let len_raw = match defs.get(len) {
                Some(expr) => parse_bv_u128(expr)?,
                None => 0,
            };
            if len_raw > 64 {
                if allow_huge_slices {
                    return Some(Value::SymbolicSlice {
                        len: len_raw,
                        elem_ty: elem.slime_name(),
                    });
                }
                return None;
            }
            let n = len_raw as usize;
            let mut items = Vec::with_capacity(n);
            for i in 0..n {
                let item = match elem.as_ref() {
                    Ty::Tuple(ts) if ts.len() == arrays.len() => {
                        let mut parts = Vec::with_capacity(ts.len());
                        for (a, ft) in arrays.iter().zip(ts) {
                            let raw = match defs.get(a) {
                                Some(ae) => eval_array_select(ae, i as u128)?,
                                None => 0,
                            };
                            parts.push(decode_packed_bv(raw, ft)?);
                        }
                        Value::Tuple(parts)
                    }
                    _ if arrays.len() == 1 => {
                        let raw = match defs.get(&arrays[0]) {
                            Some(ae) => eval_array_select(ae, i as u128)?,
                            None => 0,
                        };
                        decode_packed_bv(raw, elem)?
                    }
                    _ => return None,
                };
                items.push(item);
            }
            Some(Value::Slice(items))
        }
        (SymVal::Tuple(syms), Ty::Tuple(ts)) => {
            let mut out = Vec::with_capacity(syms.len());
            for (s, t) in syms.iter().zip(ts) {
                out.push(decode_sym_value(prog, s, t, false, defs, allow_huge_slices)?);
            }
            Some(Value::Tuple(out))
        }
        (SymVal::Option { is_some, payload }, Ty::Option(inner)) => {
            let some = match defs.get(is_some) {
                Some(Sexp::Atom(a)) if a == "true" => true,
                Some(Sexp::Atom(a)) if a == "false" => false,
                None => false,
                _ => return None,
            };
            if some {
                Some(Value::Option(Some(Box::new(decode_sym_value(
                    prog, payload, inner, false, defs, allow_huge_slices,
                )?))))
            } else {
                Some(Value::Option(None))
            }
        }
        (SymVal::Result { is_ok, ok, err }, Ty::Result(ok_t, err_t)) => {
            let ok_flag = match defs.get(is_ok) {
                Some(Sexp::Atom(a)) if a == "true" => true,
                Some(Sexp::Atom(a)) if a == "false" => false,
                None => false,
                _ => return None,
            };
            if ok_flag {
                Some(Value::Result(Ok(Box::new(decode_sym_value(
                    prog, ok, ok_t, false, defs, allow_huge_slices,
                )?))))
            } else {
                Some(Value::Result(Err(Box::new(decode_sym_value(
                    prog, err, err_t, false, defs, allow_huge_slices,
                )?))))
            }
        }
        (SymVal::Struct { name, fields }, Ty::Struct(sname)) => {
            let sdef = prog.structs.get(sname)?;
            let mut out = Vec::with_capacity(fields.len());
            for (k, fsym) in fields {
                let fty = sdef.fields.iter().find(|(n, _)| n == k).map(|(_, t)| t)?;
                let fsz = sdef.field_is_size.get(k).copied().unwrap_or(false);
                let v = decode_sym_value(prog, fsym, fty, fsz, defs, allow_huge_slices)?;
                out.push((k.clone(), v));
            }
            Some(Value::Struct {
                name: name.clone(),
                fields: out,
            })
        }
        (SymVal::Enum { name, tag, payloads }, Ty::Enum(ename)) => {
            let edef = prog.enums.get(ename)?;
            let tidx = match defs.get(tag) {
                Some(expr) => parse_bv_u128(expr)? as usize,
                None => 0,
            };
            let vdef = edef.variants.get(tidx)?;
            let psyms = payloads.get(tidx)?;
            let mut pvals = Vec::with_capacity(vdef.payload.len());
            for (s, t) in psyms.iter().zip(&vdef.payload) {
                pvals.push(decode_sym_value(prog, s, t, false, defs, allow_huge_slices)?);
            }
            Some(Value::Enum {
                name: name.clone(),
                variant: vdef.name.clone(),
                payload: pvals,
            })
        }
        _ => None,
    }
}

fn decode_packed_bv(raw: u128, ty: &Ty) -> Option<Value> {
    match ty {
        Ty::Bool => Some(Value::Bool(raw != 0)),
        Ty::Int { signed, bits } => Value::int(*signed, *bits, raw_bv_to_i128(raw, *signed, *bits), false),
        Ty::Tuple(ts) => {
            let mut shift = 0u16;
            let mut out = vec![Value::Unit; ts.len()];
            for (i, t) in ts.iter().enumerate().rev() {
                let w = int_bits(t).ok()?;
                let mask = (1u128 << w) - 1;
                out[i] = decode_packed_bv((raw >> shift) & mask, t)?;
                shift += w;
            }
            Some(Value::Tuple(out))
        }
        _ => None,
    }
}

fn parse_bv_u128(s: &Sexp) -> Option<u128> {
    parse_bv_with_width(s).map(|(v, _)| v)
}

fn parse_bv_with_width(s: &Sexp) -> Option<(u128, u16)> {
    match s {
        Sexp::Atom(a) => {
            if let Some(hex) = a.strip_prefix("#x") {
                let v = u128::from_str_radix(hex, 16).ok()?;
                Some((v, (hex.len() * 4) as u16))
            } else if let Some(bin) = a.strip_prefix("#b") {
                let v = u128::from_str_radix(bin, 2).ok()?;
                Some((v, bin.len() as u16))
            } else {
                None
            }
        }
        Sexp::List(items) if items.len() == 3 => {
            if let (Sexp::Atom(u), Sexp::Atom(bv), Sexp::Atom(w)) = (&items[0], &items[1], &items[2]) {
                if u == "_" {
                    let num = bv.strip_prefix("bv")?;
                    return Some((num.parse::<u128>().ok()?, w.parse::<u16>().ok()?));
                }
            }
            None
        }
        _ => None,
    }
}

fn raw_bv_to_i128(raw: u128, signed: bool, bits: u16) -> i128 {
    let mask = if bits == 128 { u128::MAX } else { (1u128 << bits) - 1 };
    let masked = raw & mask;
    if signed {
        let sign_bit = 1u128 << (bits - 1);
        if (masked & sign_bit) != 0 {
            (masked as i128) - (1i128 << bits)
        } else {
            masked as i128
        }
    } else {
        masked as i128
    }
}

fn eval_array_select(expr: &Sexp, idx: u128) -> Option<u128> {
    match expr {
        Sexp::List(items) if items.len() == 4 => {
            if let Sexp::Atom(op) = &items[0] {
                if op == "store" {
                    let k = parse_bv_u128(&items[2])?;
                    if k == idx {
                        return parse_bv_u128(&items[3]);
                    }
                    return eval_array_select(&items[1], idx);
                }
            }
            None
        }
        Sexp::List(items) if items.len() == 2 => {
            // ((as const (Array ...)) #x00)
            if let Sexp::List(head) = &items[0] {
                if matches!(head.first(), Some(Sexp::Atom(a)) if a == "as") {
                    return parse_bv_u128(&items[1]);
                }
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qf_aufbv_to_auflia_preserves_soundness_boundaries() {
        let bvand_premise = "\
(set-logic QF_AUFBV)
(declare-const x (_ BitVec 64))
(assert (and (bvuge x (_ bv2 64)) (= (bvand x (bvsub x (_ bv1 64))) (_ bv0 64))))
(assert (not (bvuge x (_ bv1 64))))
(check-sat)
";
        let (lia, dropped) = qf_aufbv_to_auflia(bvand_premise).expect("premise bvand drops cleanly");
        assert!(dropped);
        assert!(lia.starts_with("(set-logic QF_AUFLIA)\n"));
        assert!(lia.contains("(<= 0 x) (< x 18446744073709551616)"));

        let bvand_goal = "\
(set-logic QF_AUFBV)
(declare-const x (_ BitVec 64))
(assert (not (= (bvand x (_ bv1 64)) (_ bv0 64))))
(check-sat)
";
        let (lia_goal, goal_approx) = qf_aufbv_to_auflia(bvand_goal).expect("bvand goal abstracts soundly");
        assert!(goal_approx);
        assert!(lia_goal.contains("__bvand_uf_64"));

        let div_zero = "\
(set-logic QF_AUFBV)
(declare-const x (_ BitVec 32))
(assert (not (= (bvudiv x (_ bv0 32)) (_ bv0 32))))
(check-sat)
";
        assert!(qf_aufbv_to_auflia(div_zero).is_none());

        let div_nonconst = "\
(set-logic QF_AUFBV)
(declare-const x (_ BitVec 32))
(declare-const y (_ BitVec 32))
(assert (not (= (bvudiv x y) (_ bv0 32))))
(check-sat)
";
        assert!(qf_aufbv_to_auflia(div_nonconst).is_none());

        let arr_query = "\
(set-logic QF_AUFBV)
(declare-const a (Array (_ BitVec 64) (_ BitVec 32)))
(declare-const i (_ BitVec 64))
(assert (bvult (select a i) (_ bv10 32)))
(assert (not (bvult (select (store a i (_ bv5 32)) i) (_ bv10 32))))
(check-sat)
";
        let (lia, dropped) = qf_aufbv_to_auflia(arr_query).expect("pure array query converts");
        assert!(!dropped);
        assert!(lia.contains("(<= 0 (select a i)) (< (select a i) 4294967296)"));
        assert!(lia.contains("(<= 0 (select (store a i 5) i)) (< (select (store a i 5) i) 4294967296)"));

        // Verify Z3 4.8.12 agrees on a BV-only `bvand` fact via `run_qf_auflia_first` fallback.
        if let Some(z3) = resolve_z3_bin(None) {
            let bvand_needed = "\
(set-logic QF_AUFBV)
(declare-const x (_ BitVec 64))
(assert (= (bvand x (_ bv1 64)) (_ bv0 64)))
(assert (not (= (bvand x (_ bv1 64)) (_ bv0 64))))
(check-sat)
";
            assert!(matches!(
                run_qf_auflia_first(&z3, bvand_needed, 2_000, false),
                Z3Run::Unsat
            ));
            let bvand_bit_exact = "\
(set-logic QF_AUFBV)
(declare-const x (_ BitVec 64))
(assert (= x (_ bv2 64)))
(assert (not (= (bvand x (_ bv1 64)) (_ bv0 64))))
(check-sat)
";
            assert!(matches!(
                run_qf_auflia_first(&z3, bvand_bit_exact, 2_000, false),
                Z3Run::Unsat
            ));
            let sat_arr = "\
(set-logic QF_AUFBV)
(declare-const a (Array (_ BitVec 64) (_ BitVec 32)))
(declare-const i (_ BitVec 64))
(declare-const j (_ BitVec 64))
(assert (not (= (select (store a i (_ bv7 32)) j) (_ bv7 32))))
(check-sat)
";
            assert!(matches!(
                run_qf_auflia_first(&z3, sat_arr, 2_000, false),
                Z3Run::Sat(_)
            ));
        }
    }

    #[test]
    fn peel_forall_guards_raw_stops_on_shadowed_binder() {
        let formula = "(=> true (forall ((x (_ BitVec 64))) (=> (= x (_ bv0 64)) (forall ((x (_ BitVec 64))) (=> (= x (_ bv1 64)) false)))))";
        let sexp = parse_sexps(formula).into_iter().next().expect("parses");
        let Sexp::List(parts) = sexp else {
            panic!("expected imp list");
        };
        let (vars, guards, tail) = peel_forall_guards_raw(&parts[2], 2);
        assert_eq!(vars.len(), 1);
        assert_eq!(vars[0].0, "x");
        assert!(guards.is_empty());
        assert!(tail.to_smt().contains("(forall ((x (_ BitVec 64)))"));
    }

    #[test]
    fn try_prove_preconds_sat_keeps_referenced_let_axioms() {
        let Some(z3) = resolve_z3_bin(None) else {
            return;
        };
        let prog = VProgram {
            ptr_bits: PointerBits::W64,
            target: VFunction {
                name: "f".to_owned(),
                params: Vec::new(),
                ret_ty: Ty::Bool,
                ret_is_size: false,
                body: Vec::new(),
                tail: None,
                contract: crate::ir::VContract::default(),
            },
            helpers: BTreeMap::new(),
            enums: BTreeMap::new(),
            structs: BTreeMap::new(),
        };
        let enc_contradiction = EncodedQuery {
            prog: &prog,
            ptr_bits: PointerBits::W64,
            decls: vec!["(declare-const let_0 (_ BitVec 64))".to_owned()],
            axioms: vec!["(= let_0 (_ bv1 64))".to_owned()],
            pre_axiom_len: 0,
            preconds: vec!["(= let_0 (_ bv99 64))".to_owned()],
            pre_traps: Vec::new(),
            vcs: Vec::new(),
            params: Vec::new(),
            all_loops_terminate: true,
        };
        assert!(!enc_contradiction.try_prove_preconds_sat(&z3, &|| 2_000));
        let enc_pre_len = EncodedQuery {
            pre_axiom_len: 1,
            ..enc_contradiction
        };
        assert!(!enc_pre_len.try_prove_preconds_sat(&z3, &|| 2_000));
        let enc_sat = EncodedQuery {
            preconds: vec!["(= let_0 (_ bv1 64))".to_owned()],
            ..enc_pre_len
        };
        assert!(enc_sat.try_prove_preconds_sat(&z3, &|| 2_000));
    }

    #[test]
    fn is_tautological_vc_respects_capture_and_non_tautologies() {
        assert!(is_tautological_vc(
            "(=> post (forall ((q (_ BitVec 64))) (=> (and (bvule (_ bv0 64) q) (bvult q n)) (bvult q n))))"
        ));
        assert!(is_tautological_vc(
            "(=> post (forall ((q (_ BitVec 64))) (=> (bvult q n) (bvule (_ bv0 64) q))))"
        ));
        assert!(!is_tautological_vc(
            "(=> (= q (_ bv0 64)) (forall ((q (_ BitVec 64))) (= q (_ bv0 64))))"
        ));
        assert!(!is_tautological_vc(
            "(=> post (forall ((q (_ BitVec 64))) (=> (bvult q n) (forall ((q (_ BitVec 64))) (bvult q n)))))"
        ));
        assert!(!is_tautological_vc(
            "(=> post (forall ((q (_ BitVec 64))) (=> (bvult q n) (bvult q m))))"
        ));
    }
}

#[cfg(test)]
mod quantifier_tests;

#[cfg(test)]
mod render_tests;

#[cfg(test)]
mod batch_tests;

#[cfg(test)]
mod guarded_store_tests;
