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
    /// Solver found a satisfying counterexample assignment for a failing VC.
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

    // Multi-loop quantified functions with slice-mutating `if` branches explode when merged into
    // one monolithic `(ite ...)` array query; split into `ite`-free straight-line paths directly.
    if has_quantified_multi_loop(&program.target) {
        let budget = rem_ms();
        if budget > 0 {
            if let Some(outcome) =
                verify_with_branch_splits(program, &z3_path, budget, cfg.timeout_ms)
            {
                if matches!(outcome, SmtOutcome::Proved { .. } | SmtOutcome::Timeout { .. }) {
                    return outcome;
                }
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
                if let Some(outcome) = verify_with_branch_splits(program, &z3_path, fb_budget, cfg.timeout_ms) {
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
    type QfiJob = (String, usize, usize, usize, Vc);

    // Run independent leaf queries concurrently (capped at 4 workers) and fail closed on any non-unsat.
    let mut seen_scripts: BTreeSet<String> = BTreeSet::new();
    let mut job_scripts: Vec<ScopeJob> = Vec::new();
    if let Some(ps) = {
        let l0 = &leaves[0];
        (!l0.pre_traps.is_empty()).then(|| l0.render_check(&l0.pre_traps, true, false))
    } {
        job_scripts.push((ps, None));
    }
    // Schedule pure-QF universal-instantiation jobs for single-/double-binder `forall` VCs;
    // any VC proved `unsat` via QF_AUFBV skips the slow `ALL` solver.
    let mut qfi_jobs: Vec<QfiJob> = Vec::new();
    for (li, leaf) in leaves.iter().enumerate() {
        let mut by_scope: BTreeMap<(usize, usize, u8), Vec<Vc>> = BTreeMap::new();
        for vc in &leaf.vcs {
            let dl = vc.decl_len.min(leaf.decls.len());
            let al = vc.axiom_len.min(leaf.axioms.len());
            if let Some(qfi) = leaf.render_check_qf_inst(vc, dl, al) {
                if seen_scripts.insert(qfi.clone()) {
                    qfi_jobs.push((qfi, li, dl, al, vc.clone()));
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
            let script = if bucket >= 1 && group.len() == 1 {
                // Sound weakening upfront for `probe_dist0` / `exists` singletons; any non-`unsat`
                // falls back cleanly via `prove_scope_group_individually` to the full `ALL` query.
                let mode = if bucket == 1 { 1 } else { 2 };
                leaf.render_check_pruned(&group[0], dl, al, mode)
            } else {
                leaf.render_check_prefix(&group, false, dl, al)
            };
            if seen_scripts.insert(script.clone()) {
                job_scripts.push((script, Some((li, dl, al, group))));
            }
        }
    }
    let representative = leaves[0].render_check(&leaves[0].vcs, false, true);

    let failed = std::sync::atomic::AtomicBool::new(false);
    let timed_out = std::sync::atomic::AtomicBool::new(false);
    let max_workers = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(4);
    // Run fast `QF_AUFBV` universal-instantiation jobs via 4 persistent `z3 -in` `(reset)` streams
    // (avoiding per-query fork/exec overhead); any non-`unsat` falls back cleanly to `ALL`.
    let qfi_fallback: std::sync::Mutex<Vec<ScopeJob>> = std::sync::Mutex::new(Vec::new());
    if !qfi_jobs.is_empty() {
        let workers = qfi_jobs.len().min(max_workers).max(1);
        let chunk_size = qfi_jobs.len().div_ceil(workers);
        let chunks: Vec<&[QfiJob]> = qfi_jobs.chunks(chunk_size).collect();
        thread::scope(|s| {
            for chunk in chunks {
                s.spawn(|| {
                    let b = rem_ms();
                    if b == 0 {
                        timed_out.store(true, std::sync::atomic::Ordering::Relaxed);
                        failed.store(true, std::sync::atomic::Ordering::Relaxed);
                        return;
                    }
                    let scripts: Vec<&str> = chunk.iter().map(|(sc, _, _, _, _)| sc.as_str()).collect();
                    let verdicts = run_z3_reset_batch(z3_path, &scripts, 200, b);
                    for ((_, li, dl, al, vc), v) in chunk.iter().zip(verdicts) {
                        if v == Some(true) {
                            continue;
                        }
                        let full = leaves[*li].render_check_prefix(std::slice::from_ref(vc), false, *dl, *al);
                        if let Ok(mut fb) = qfi_fallback.lock() {
                            fb.push((full, Some((*li, *dl, *al, vec![vc.clone()]))));
                        }
                    }
                });
            }
        });
    }
    if let Ok(mut fb) = qfi_fallback.lock() {
        for (s, m) in fb.drain(..) {
            if seen_scripts.insert(s.clone()) {
                job_scripts.push((s, m));
            }
        }
    }
    let next_idx = std::sync::atomic::AtomicUsize::new(0);
    let workers = job_scripts.len().min(max_workers).max(1);
    thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                while !failed.load(std::sync::atomic::Ordering::Relaxed) {
                    let i = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((script, meta)) = job_scripts.get(i) else {
                        break;
                    };
                    let b = rem_ms();
                    if b == 0 {
                        timed_out.store(true, std::sync::atomic::Ordering::Relaxed);
                        failed.store(true, std::sync::atomic::Ordering::Relaxed);
                        break;
                    }
                    let batch_b = match meta {
                        Some((_, _, _, g)) if g.len() > 1 => b.min(1_800),
                        Some((_, _, _, g))
                            if g[0].formula.contains("probe_dist0")
                                || g[0].formula.contains("(exists ") =>
                        {
                            b.min(600)
                        }
                        _ => b,
                    };
                    match run_z3(z3_path, script, batch_b) {
                        Z3Run::Unsat => {}
                        Z3Run::Timeout | Z3Run::Unknown(_) => {
                            if let Some((li, dl, al, group)) = meta {
                                if prove_scope_group_individually(
                                    z3_path,
                                    &leaves[*li],
                                    group,
                                    *dl,
                                    *al,
                                    &rem_ms,
                                ) {
                                    continue;
                                }
                            }
                            timed_out.store(true, std::sync::atomic::Ordering::Relaxed);
                            failed.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                        Z3Run::Sat(_) => {
                            // If a pruned singleton returned `sat`, fall back to full unpruned check!
                            if let Some((li, dl, al, group)) = meta {
                                if group.len() == 1
                                    && (group[0].formula.contains("probe_dist0")
                                        || group[0].formula.contains("(exists "))
                                {
                                    let full = leaves[*li].render_check_prefix(group, false, *dl, *al);
                                    let b2 = rem_ms();
                                    if b2 > 0
                                        && matches!(run_z3(z3_path, &full, b2.min(2_500)), Z3Run::Unsat)
                                    {
                                        continue;
                                    }
                                }
                            }
                            failed.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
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
            let b = rem_ms().min(2_000);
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
                    return Some(SmtOutcome::Timeout {
                        limit_ms,
                        query: vs,
                    });
                }
                Z3Run::Unknown(reason) => {
                    return Some(SmtOutcome::Unknown { reason, query: vs });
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
        if group.len() == 1 {
            if let Some(qfi) = leaf.render_check_qf_inst(vc, dl, al) {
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
                if let Some(qfi) = leaf.render_check_qf_inst(vc, dl, al) {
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
    match run_z3(z3_path, script, timeout_ms) {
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

/// Runs independent SMT-LIB2 scripts inside one persistent `z3 -in` process separated by
/// `(reset)` and uniquely indexed `(echo ...)` sentinels. Returns `Some(true)` ONLY for
/// cleanly delimited `unsat` results (every other outcome returns `None`, failing closed).
fn run_z3_reset_batch(
    z3_path: &str,
    scripts: &[&str],
    per_query_ms: u64,
    total_budget_ms: u64,
) -> Vec<Option<bool>> {
    let mut results = vec![None; scripts.len()];
    if scripts.is_empty() {
        return results;
    }
    let mut combined = String::new();
    for (idx, sc) in scripts.iter().enumerate() {
        combined.push_str(&format!("(set-option :timeout {per_query_ms})\n"));
        combined.push_str(sc);
        combined.push_str(&format!("\n(echo \"__SLIME_QEND_{idx}__\")\n(reset)\n"));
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
    if let Some(mut stdin) = child.stdin.take() {
        let payload = combined.into_bytes();
        thread::spawn(move || {
            let _ = stdin.write_all(&payload);
        });
    }
    let out_handle = child.stdout.take().map(|mut out| {
        thread::spawn(move || {
            let mut buf = String::new();
            let _ = out.read_to_string(&mut buf);
            buf
        })
    });
    let err_handle = child.stderr.take().map(|mut err| {
        thread::spawn(move || {
            let mut buf = String::new();
            let _ = err.read_to_string(&mut buf);
            buf
        })
    });
    let deadline = Instant::now() + Duration::from_millis(total_budget_ms.max(1));
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    let stdout = out_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    let _ = err_handle.and_then(|h| h.join().ok());
    let mut last_verdict: Option<&str> = None;
    let mut saw_error = false;
    for raw in stdout.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("\"__SLIME_QEND_").and_then(|s| s.strip_suffix("__\""))
            .or_else(|| line.strip_prefix("__SLIME_QEND_").and_then(|s| s.strip_suffix("__")))
        {
            if let Ok(idx) = rest.parse::<usize>() {
                if idx < results.len() && !saw_error && last_verdict == Some("unsat") {
                    results[idx] = Some(true);
                }
            }
            last_verdict = None;
            saw_error = false;
        } else if line.starts_with("(error") {
            saw_error = true;
        } else if matches!(line, "unsat" | "sat" | "unknown") {
            last_verdict = Some(line);
        }
    }
    results
}

fn run_z3(z3_path: &str, script: &str, timeout_ms: u64) -> Z3Run {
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

    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(script.as_bytes()).is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return Z3Run::Unknown("failed writing query to z3 stdin".to_owned());
        }
    }

    // Drain stdout and stderr concurrently so large Z3 models (>64 KiB) never deadlock the pipe.
    let out_handle = child.stdout.take().map(|mut out| {
        thread::spawn(move || {
            let mut buf = String::new();
            let _ = out.read_to_string(&mut buf);
            buf
        })
    });
    let err_handle = child.stderr.take().map(|mut err| {
        thread::spawn(move || {
            let mut buf = String::new();
            let _ = err.read_to_string(&mut buf);
            buf
        })
    });

    let deadline = Instant::now() + Duration::from_millis(timeout_ms.saturating_add(500));
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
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
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Z3Run::Unknown(format!("error waiting for z3: {e}"));
            }
        }
    }

    let stdout = out_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    let stderr = err_handle.and_then(|h| h.join().ok()).unwrap_or_default();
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
    fn render_check_qf_inst(&self, vc: &Vc, decl_len: usize, axiom_len: usize) -> Option<String> {
        // Sound first-order logic reduction for 1- or 2-binder nested `forall` VCs:
        // Skolemize outer `forall` binder(s) to fresh constants `__slime_sk_0`, `__slime_sk_1`,
        // and apply universal instantiation (`∀x. P(x) ⊢ P(c)`) to matching antecedent `forall`s
        // (dropping uninstantiated quantifiers is strictly sound antecedent weakening).
        let vc_sexp = parse_sexps(&vc.formula).into_iter().next()?;
        let Sexp::List(imp_parts) = vc_sexp else {
            return None;
        };
        if imp_parts.len() != 3 || !matches!(&imp_parts[0], Sexp::Atom(op) if op == "=>") {
            return None;
        }
        let hyp = &imp_parts[1];
        let mut sk_binders: Vec<(String, String, String)> = Vec::new();
        let mut cur = &imp_parts[2];
        while sk_binders.len() < 2 {
            let Sexp::List(fa_parts) = cur else {
                break;
            };
            if fa_parts.len() != 3 || !matches!(&fa_parts[0], Sexp::Atom(op) if op == "forall") {
                break;
            }
            let Sexp::List(binders) = &fa_parts[1] else {
                break;
            };
            if binders.len() != 1 {
                break;
            }
            let Sexp::List(bpair) = &binders[0] else {
                break;
            };
            if bpair.len() != 2 {
                break;
            }
            let Sexp::Atom(qv) = &bpair[0] else {
                break;
            };
            let sk = format!("__slime_sk_{}", sk_binders.len());
            sk_binders.push((qv.clone(), bpair[1].to_smt(), sk));
            cur = &fa_parts[2];
        }
        if sk_binders.is_empty() {
            return None;
        }
        let inst_match = |sexp: &Sexp| -> Option<String> {
            let mut vars: Vec<(String, String)> = Vec::new();
            let mut node = sexp;
            while vars.len() < sk_binders.len() {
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
                let Sexp::Atom(v) = &bp[0] else {
                    break;
                };
                vars.push((v.clone(), bp[1].to_smt()));
                node = &parts[2];
            }
            if vars.is_empty() {
                return None;
            }
            // Match either exact arity (1->1, 2->2 at `(sk0, sk1)` — plus symmetric `(sk1, sk0)`)
            // or 1-binder antecedent at each matching `sk_i`.
            if vars.len() == sk_binders.len()
                && vars.iter().zip(&sk_binders).all(|((_, vt), (_, st, _))| vt == st)
            {
                let mut conj = Vec::new();
                let mut inst1 = node.clone();
                for ((v, _), (_, _, sk)) in vars.iter().zip(&sk_binders) {
                    inst1 = sexp_subst(&inst1, v, sk);
                }
                let s1 = inst1.to_smt();
                if !needs_logic_all(&s1) {
                    conj.push(s1);
                }
                if vars.len() == 2 && vars[0].1 == vars[1].1 {
                    let inst2 = sexp_subst(&sexp_subst(node, &vars[0].0, &sk_binders[1].2), &vars[1].0, &sk_binders[0].2);
                    let s2 = inst2.to_smt();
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
                        let s = sexp_subst(node, &vars[0].0, sk).to_smt();
                        if !needs_logic_all(&s) {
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
        for a in self.axioms.iter().take(axiom_len) {
            if let Some(ax_sexp) = parse_sexps(a).into_iter().next() {
                if let Sexp::List(eqp) = &ax_sexp {
                    if eqp.len() == 3 && matches!(&eqp[0], Sexp::Atom(op) if op == "=") {
                        if let Sexp::Atom(sym) = &eqp[1] {
                            if sym.starts_with("inv_") || sym.starts_with("einv_") {
                                if let Sexp::List(andp) = &eqp[2] {
                                    if andp.len() == 3 && matches!(&andp[0], Sexp::Atom(op) if op == "and") {
                                        let body_s = andp[2].to_smt();
                                        if needs_logic_all(&body_s) {
                                            if let Some(inst_s) = inst_match(&andp[2]) {
                                                out.push_str(&format!("(assert (= {sym} (and {} {inst_s})))\n", andp[1].to_smt()));
                                            } else {
                                                out.push_str(&format!("(assert (= {sym} {}))\n", andp[1].to_smt()));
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
                    if let Some(inst_s) = inst_match(&ax_sexp) {
                        out.push_str(&format!("(assert {inst_s})\n"));
                    }
                    continue;
                }
            }
            if needs_logic_all(a) {
                continue;
            }
            out.push_str(&format!("(assert {a})\n"));
        }
        for p in &self.preconds {
            if needs_logic_all(p) {
                if let Some(p_sexp) = parse_sexps(p).into_iter().next() {
                    if let Some(inst_s) = inst_match(&p_sexp) {
                        out.push_str(&format!("(assert {inst_s})\n"));
                    }
                }
                continue;
            }
            out.push_str(&format!("(assert {p})\n"));
        }
        let hyp_s = hyp.to_smt();
        let mut body_node = cur.clone();
        for (qv, _, sk) in &sk_binders {
            body_node = sexp_subst(&body_node, qv, sk);
        }
        let body_s = body_node.to_smt();
        if needs_logic_all(&hyp_s) || needs_logic_all(&body_s) {
            return None;
        }
        out.push_str(&format!("(assert {hyp_s})\n(assert (not {body_s}))\n(check-sat)\n"));
        Some(out)
    }

    fn render_check_pruned(&self, vc: &Vc, decl_len: usize, axiom_len: usize, mode: u8) -> String {
        // Sound premise weakening for a timed-out single VC:
        // - mode 0: keep `probe_dist0` only if VC uses it; drop unrelated slice-field quantifiers
        //   (determined strictly from the VC conclusion) and quadratic nested `forall`s.
        // - mode 1: also drop non-`exists` `forall` preconditions and `inv_*` `forall` conjuncts
        //   when proving a `probe_dist0` VC (or drop all `probe_dist0` axioms otherwise).
        let uses_pd0 = vc.formula.contains("probe_dist0");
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
            (concl_uses_f0 && has_f12 && !has_f0) || (concl_uses_f12 && has_f0 && !has_f12)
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
            if let Some(weaker) = weaken_chained_hyp_mode(a, uses_pd0, mode, mode == 0 && !vc_has_nested_fa, &is_disjoint_quant) {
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
            if mode == 0 && !vc_has_nested_fa && p.matches("(forall ").count() >= 2 {
                continue;
            }
            if mode == 1 && uses_pd0 && (p.contains("(forall ") || p.contains("(exists ")) {
                continue;
            }
            if mode == 2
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
        out
    }

    fn render_check(&self, vcs: &[Vc], is_pre: bool, include_axioms: bool) -> String {
        let mut out = String::new();
        out.push_str("(set-option :produce-models true)\n");
        let uses_quant = vcs.iter().any(|v| needs_logic_all(&v.formula))
            || self.axioms.iter().any(|a| needs_logic_all(a))
            || (!is_pre && self.preconds.iter().any(|p| needs_logic_all(p)));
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
            split_in_loop: false,
            branch_idx: 0,
            first_unsplit_branch: None,
        }
    }

    fn new_split(prog: &'a VProgram, choices: Vec<bool>) -> Self {
        let mut s = Self::new(prog);
        s.split_choices = Some(choices);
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

                let should_split = self.split_choices.is_some()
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
                let mut body_st = ExecState {
                    env: havoc_env.clone(),
                    var_tys: state.var_tys.clone(),
                    old_env: state.old_env.clone(),
                    active: iter_active.clone(),
                    returns: Vec::new(),
                };
                self.exec_scoped_stmts(body, &mut body_st, true)?;
                if let Some(d) = self.first_unsplit_branch.take() {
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
                if *op == VBinOp::And {
                    let lb = lv.as_scalar()?;
                    let mut rtraps = Vec::new();
                    let rb = self
                        .enc_expr(rhs, env, old_env, &and_bool(active, &lb), &mut rtraps)?
                        .as_scalar()?;
                    for (k, d, c) in rtraps {
                        traps.push((k, d, implies(&lb, &c)));
                    }
                    return Ok(SymVal::Scalar(and_bool(&lb, &rb)));
                }
                if *op == VBinOp::Or {
                    let lb = lv.as_scalar()?;
                    let mut rtraps = Vec::new();
                    let rb = self
                        .enc_expr(rhs, env, old_env, &and_bool(active, &format!("(not {lb})")), &mut rtraps)?
                        .as_scalar()?;
                    for (k, d, c) in rtraps {
                        traps.push((k, d, implies(&format!("(not {lb})"), &c)));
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
                        traps.push((k, d, implies(&lb, &c)));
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
                for (k, d, c) in qtraps {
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
                for (k, d, c) in qtraps {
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
    fn to_smt(&self) -> String {
        match self {
            Self::Atom(s) => s.clone(),
            Self::List(items) => {
                let parts: Vec<String> = items.iter().map(Self::to_smt).collect();
                format!("({})", parts.join(" "))
            }
        }
    }
}

fn sexp_subst(s: &Sexp, var: &str, repl: &str) -> Sexp {
    match s {
        Sexp::Atom(a) if a == var => Sexp::Atom(repl.to_owned()),
        Sexp::Atom(_) => s.clone(),
        Sexp::List(items) => {
            if items.len() == 3 {
                if let (Sexp::Atom(kw), Sexp::List(bs)) = (&items[0], &items[1]) {
                    if kw == "forall" || kw == "exists" {
                        let shadowed = bs.iter().any(|b| {
                            matches!(b, Sexp::List(pair) if matches!(pair.first(), Some(Sexp::Atom(n)) if n == var))
                        });
                        if shadowed {
                            return s.clone();
                        }
                    }
                }
            }
            Sexp::List(items.iter().map(|e| sexp_subst(e, var, repl)).collect())
        }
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
