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

    // Prefer the exact pure-Int+Array encoder when decimal-parser ghost specs appear
    // or non-bitwise unsigned multiplication+division triggers BV bit-blast blowup.
    // Every `uW`/`iW` variable keeps exact `[min, max]` range bounds and no-trap VCs.
    if crate::smt_int::uses_dec_ghost(&program.target)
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
                if let Some(outcome) = verify_with_smt_int(program, &z3_path, fb_budget) {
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
    Slice { data: String, len: String },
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
    fn render_check(&self, vcs: &[Vc], is_pre: bool, include_axioms: bool) -> String {
        let mut out = String::new();
        out.push_str("(set-option :produce-models true)\n");
        out.push_str("(set-logic ALL)\n");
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
        out.push_str("(set-logic ALL)\n");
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
    preconds: Vec<String>,
    pre_traps: Vec<Vc>,
    vcs: Vec<Vc>,
    all_loops_terminate: bool,
    inline_stack: Vec<String>,
}

impl<'a> Encoder<'a> {
    fn new(prog: &'a VProgram) -> Self {
        Self {
            prog,
            next_id: 0,
            decls: Vec::new(),
            axioms: Vec::new(),
            dec_val_emitted: false,
            preconds: Vec::new(),
            pre_traps: Vec::new(),
            vcs: Vec::new(),
            all_loops_terminate: true,
            inline_stack: Vec::new(),
        }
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
                let esort = self.scalar_smt_sort(elem)?;
                let data = self.fresh(&format!("{hint}_data"));
                let len = self.fresh(&format!("{hint}_len"));
                self.decls.push(format!(
                    "(declare-const {data} (Array {} {esort}))",
                    self.bv_sort(self.ptr_w())
                ));
                self.decls
                    .push(format!("(declare-const {len} {})", self.bv_sort(self.ptr_w())));
                Ok(SymVal::Slice { data, len })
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

    fn scalar_smt_sort(&self, ty: &Ty) -> Result<String, String> {
        match ty {
            Ty::Bool => Ok("Bool".to_owned()),
            Ty::Int { bits, .. } => Ok(self.bv_sort(*bits)),
            Ty::Tuple(ts) => {
                // Support tuple slices (e.g. `[(u32, u32, u32)]` in `std/map.slime`) via concat BV!
                let mut total = 0u16;
                for t in ts {
                    let Ty::Int { bits, .. } = t else {
                        return Err(format!("unsupported slice element tuple field `{}`", t.slime_name()));
                    };
                    total += bits;
                }
                Ok(self.bv_sort(total))
            }
            other => Err(format!(
                "unsupported slice element type `{}` in SMT encoder",
                other.slime_name()
            )),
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
            "(forall ((a (Array (_ BitVec {pw}) (_ BitVec 8))) (s Int) (e Int)) (=> (<= s e) (= (dec_val a s (+ e 1)) (+ (* 10 (dec_val a s e)) (- (ubv_to_int (select a ((_ int2bv {pw}) e))) 48)))))"
        ));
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
                self.pre_traps.push(Vc {
                    kind: k,
                    detail: d,
                    formula: format!("(=> {acc_pre} {cond})"),
                });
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
                    self.vcs.push(Vc {
                        kind: FailureKind::ContractTrap,
                        detail: format!("ensures trap ({}): {d}", k.as_str()),
                        formula: format!("(=> {post_hyp} {cond})"),
                    });
                }
                let eb = ev.as_scalar()?;
                self.vcs.push(Vc {
                    kind: FailureKind::PostconditionViolated,
                    detail: "ensures postcondition violated".to_owned(),
                    formula: format!("(=> {ret_cond} {eb})"),
                });
                post_hyp = and_bool(&post_hyp, &eb);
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
                let v = self.enc_expr_in(init, state)?;
                state.env.insert(name.clone(), v);
                state.var_tys.insert(name.clone(), ty.clone());
                Ok(())
            }
            VStmt::Assign { target, value } => {
                let v = self.enc_expr_in(value, state)?;
                let cur = self.read_target_sym(target, state)?;
                let updated = self.update_target_sym(target, cur, v, state)?;
                let root = target.root_var().to_owned();
                state.env.insert(root, updated);
                Ok(())
            }
            VStmt::If {
                cond,
                then_body,
                else_body,
            } => {
                let c = self.enc_expr_in(cond, state)?.as_scalar()?;
                let pre_active = state.active.clone();
                let pre_env = state.env.clone();

                let mut then_st = ExecState {
                    env: pre_env.clone(),
                    var_tys: state.var_tys.clone(),
                    old_env: state.old_env.clone(),
                    active: and_bool(&pre_active, &c),
                    returns: Vec::new(),
                };
                self.exec_scoped_stmts(then_body, &mut then_st, in_loop)?;

                let mut else_st = ExecState {
                    env: pre_env,
                    var_tys: state.var_tys.clone(),
                    old_env: state.old_env.clone(),
                    active: and_bool(&pre_active, &format!("(not {c})")),
                    returns: Vec::new(),
                };
                self.exec_scoped_stmts(else_body, &mut else_st, in_loop)?;

                state.returns.extend(then_st.returns);
                state.returns.extend(else_st.returns);
                let merged_active = or_bool(&then_st.active, &else_st.active);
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
                        merged.insert(k, m);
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
                self.vcs.push(Vc {
                    kind: FailureKind::AssertionFailed,
                    detail: "assert may evaluate to false".to_owned(),
                    formula: implies(&state.active, &c),
                });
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
        let entry_active = state.active.clone();

        // 1. Initiation: pre & entry_active => each invariant (plus no traps).
        for (i, inv) in invariants.iter().enumerate() {
            let iv = self.enc_expr_in(inv, state)?.as_scalar()?;
            self.vcs.push(Vc {
                kind: FailureKind::LoopInvariantViolated,
                detail: format!("loop invariant #{i} failed on entry"),
                formula: implies(&entry_active, &iv),
            });
        }

        // 2. Havoc modified variables for arbitrary iteration state using exact tracked `Ty`.
        let mut havoc_env = state.env.clone();
        for name in modified {
            if let Some(ty) = state.var_tys.get(name).cloned() {
                let fresh_sym = self.declare_sym(&ty, &format!("loop_{}", sanitize_ident(name)))?;
                havoc_env.insert(name.clone(), fresh_sym);
            }
        }

        // Build assumption of invariants at arbitrary iteration.
        let mut inv_hyp = "true".to_owned();
        for inv in invariants {
            let mut traps = Vec::new();
            let iv = self.enc_expr(inv, &havoc_env, &state.old_env, &entry_active, &mut traps)?.as_scalar()?;
            for (k, d, c) in traps {
                self.vcs.push(Vc {
                    kind: k,
                    detail: format!("loop invariant trap: {d}"),
                    formula: implies(&and_bool(&entry_active, &inv_hyp), &c),
                });
            }
            inv_hyp = and_bool(&inv_hyp, &iv);
        }

        let mut cond_traps = Vec::new();
        let guard_b = self
            .enc_expr(cond, &havoc_env, &state.old_env, &and_bool(&entry_active, &inv_hyp), &mut cond_traps)?
            .as_scalar()?;
        for (k, d, c) in cond_traps {
            self.vcs.push(Vc {
                kind: k,
                detail: format!("loop condition trap: {d}"),
                formula: implies(&and_bool(&entry_active, &inv_hyp), &c),
            });
        }

        let iter_active = and_bool(&and_bool(&entry_active, &inv_hyp), &guard_b);

        // Termination measure before body.
        let dec_before = if let Some(dec) = decreases {
            let mut dec_traps = Vec::new();
            let dv = self
                .enc_expr(dec, &havoc_env, &state.old_env, &iter_active, &mut dec_traps)?
                .as_scalar()?;
            for (k, d, c) in dec_traps {
                self.vcs.push(Vc {
                    kind: k,
                    detail: format!("decreases measure trap: {d}"),
                    formula: implies(&iter_active, &c),
                });
            }
            Some((dv, dec.ty.clone()))
        } else {
            self.all_loops_terminate = false;
            None
        };

        // Execute loop body once symbolically.
        let mut body_st = ExecState {
            env: havoc_env.clone(),
            var_tys: state.var_tys.clone(),
            old_env: state.old_env.clone(),
            active: iter_active,
            returns: Vec::new(),
        };
        self.exec_scoped_stmts(body, &mut body_st, true)?;

        // Forward any early returns out of the loop body!
        state.returns.extend(body_st.returns);

        // For inclusive `for var in lo..=hi`, when `var == end` at iteration start the body
        // executes once and exits cleanly without another step or decrement check.
        let cont_active = if let Some((iv, ev)) = inclusive_stop {
            if let (Some(SymVal::Scalar(isym)), Some(SymVal::Scalar(esym))) =
                (havoc_env.get(iv), havoc_env.get(ev))
            {
                and_bool(&body_st.active, &format!("(distinct {isym} {esym})"))
            } else {
                body_st.active.clone()
            }
        } else {
            body_st.active.clone()
        };

        // 3. Preservation on continuing paths!
        if cont_active != "false" {
            for (i, inv) in invariants.iter().enumerate() {
                let mut traps = Vec::new();
                let iv = self
                    .enc_expr(inv, &body_st.env, &state.old_env, &cont_active, &mut traps)?
                    .as_scalar()?;
                for (k, d, c) in traps {
                    self.vcs.push(Vc {
                        kind: k,
                        detail: format!("loop invariant #{i} trap after body: {d}"),
                        formula: implies(&cont_active, &c),
                    });
                }
                self.vcs.push(Vc {
                    kind: FailureKind::LoopInvariantViolated,
                    detail: format!("loop invariant #{i} not preserved by loop body"),
                    formula: implies(&cont_active, &iv),
                });
            }
            if let (Some(dec), Some((dv_before, dec_ty))) = (decreases, dec_before) {
                let mut dec_traps = Vec::new();
                let dv_after = self
                    .enc_expr(dec, &body_st.env, &state.old_env, &cont_active, &mut dec_traps)?
                    .as_scalar()?;
                for (k, d, c) in dec_traps {
                    self.vcs.push(Vc {
                        kind: k,
                        detail: format!("decreases measure trap after body: {d}"),
                        formula: implies(&cont_active, &c),
                    });
                }
                let Ty::Int { signed, bits } = dec_ty else {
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
                self.vcs.push(Vc {
                    kind: FailureKind::TerminationViolated,
                    detail: "loop termination measure did not strictly decrease".to_owned(),
                    formula: implies(&cont_active, &strictly_smaller),
                });
            }
        }

        // 4. After loop: havoc modified vars again using exact tracked `Ty` and assume invariants && !cond!
        let mut exit_env = state.env.clone();
        for name in modified {
            if let Some(ty) = state.var_tys.get(name).cloned() {
                let fresh_sym = self.declare_sym(&ty, &format!("after_{}", sanitize_ident(name)))?;
                exit_env.insert(name.clone(), fresh_sym);
            }
        }
        let mut exit_hyp = "true".to_owned();
        for inv in invariants {
            let mut traps = Vec::new();
            let iv = self
                .enc_expr(inv, &exit_env, &state.old_env, &entry_active, &mut traps)?
                .as_scalar()?;
            exit_hyp = and_bool(&exit_hyp, &iv);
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
        let post_active = and_bool(&entry_active, &post_cond);
        for (k, d, c) in exit_traps {
            self.vcs.push(Vc {
                kind: k,
                detail: format!("loop exit condition trap: {d}"),
                formula: implies(&and_bool(&entry_active, &exit_hyp), &c),
            });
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
            self.vcs.push(Vc {
                kind: k,
                detail: d,
                formula: implies(&active, &cond),
            });
        }
        Ok(v)
    }

    fn read_target_sym(&mut self, target: &AssignTarget, state: &mut ExecState) -> Result<SymVal, String> {
        match target {
            AssignTarget::Var(name) => state
                .env
                .get(name)
                .cloned()
                .ok_or_else(|| format!("unbound assign target `{name}`")),
            AssignTarget::Field { base, name } => {
                let bv = self.read_target_sym(base, state)?;
                sym_get_field(&bv, name)
            }
            AssignTarget::Index { base, index } => {
                let bv = self.read_target_sym(base, state)?;
                let iv = self.enc_expr_in(index, state)?.as_scalar()?;
                let iv_pw = resize_bv(&iv, int_bits(&index.ty)?, self.ptr_w(), false);
                let SymVal::Slice { data, len } = bv else {
                    return Err("index assign on non-slice".to_owned());
                };
                self.vcs.push(Vc {
                    kind: FailureKind::IndexOutOfBounds,
                    detail: "slice index may be out of bounds".to_owned(),
                    formula: implies(&state.active, &format!("(bvult {iv_pw} {len})")),
                });
                Ok(SymVal::Scalar(format!("(select {data} {iv_pw})")))
            }
        }
    }

    fn update_target_sym(
        &mut self,
        target: &AssignTarget,
        _cur: SymVal,
        new_val: SymVal,
        state: &mut ExecState,
    ) -> Result<SymVal, String> {
        match target {
            AssignTarget::Var(_) => Ok(new_val),
            AssignTarget::Field { base, name } => {
                let parent = self.read_target_sym(base, state)?;
                let updated = sym_set_field(parent.clone(), name, new_val)?;
                self.update_target_sym(base, parent, updated, state)
            }
            AssignTarget::Index { base, index } => {
                let parent = self.read_target_sym(base, state)?;
                let iv = self.enc_expr_in(index, state)?.as_scalar()?;
                let iv_pw = resize_bv(&iv, int_bits(&index.ty)?, self.ptr_w(), false);
                let SymVal::Slice { data, len } = parent.clone() else {
                    return Err("index assign on non-slice".to_owned());
                };
                self.vcs.push(Vc {
                    kind: FailureKind::IndexOutOfBounds,
                    detail: "slice write index may be out of bounds".to_owned(),
                    formula: implies(&state.active, &format!("(bvult {iv_pw} {len})")),
                });
                let elem_bv = pack_sym_to_bv(&new_val)?;
                let updated = SymVal::Slice {
                    data: format!("(store {data} {iv_pw} {elem_bv})"),
                    len,
                };
                self.update_target_sym(base, parent, updated, state)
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
                let SymVal::Slice { data, len } = bv else {
                    return Err("index on non-slice".to_owned());
                };
                let iv_pw = resize_bv(&iv, int_bits(&index.ty)?, self.ptr_w(), false);
                traps.push((
                    FailureKind::IndexOutOfBounds,
                    "slice read index may be out of bounds".to_owned(),
                    format!("(bvult {iv_pw} {len})"),
                ));
                let raw = format!("(select {data} {iv_pw})");
                unpack_bv_to_sym(&raw, &expr.ty)
            }
            VExprKind::IndexSet { base, index, value } => {
                let bv = self.enc_expr(base, env, old_env, active, traps)?;
                let iv = self.enc_expr(index, env, old_env, active, traps)?.as_scalar()?;
                let vv = self.enc_expr(value, env, old_env, active, traps)?;
                let SymVal::Slice { data, len } = bv else {
                    return Err("index_set on non-slice".to_owned());
                };
                let iv_pw = resize_bv(&iv, int_bits(&index.ty)?, self.ptr_w(), false);
                traps.push((
                    FailureKind::IndexOutOfBounds,
                    "slice write index may be out of bounds".to_owned(),
                    format!("(bvult {iv_pw} {len})"),
                ));
                let elem_bv = pack_sym_to_bv(&vv)?;
                Ok(SymVal::Slice {
                    data: format!("(store {data} {iv_pw} {elem_bv})"),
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
                let SymVal::Slice { data, len } = self.enc_expr(slice, env, old_env, active, traps)? else {
                    return Err("sorted() on non-slice".to_owned());
                };
                let Ty::Slice(elem) = &slice.ty else {
                    return Err("sorted() on non-slice".to_owned());
                };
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
                let SymVal::Slice { data, len } = self.enc_expr(bytes, env, old_env, active, traps)? else {
                    return Err("all_digits() on non-slice".to_owned());
                };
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
                let SymVal::Slice { data, len } = self.enc_expr(bytes, env, old_env, active, traps)? else {
                    return Err("dec_fits_u64() on non-slice".to_owned());
                };
                let st = self.enc_expr(start, env, old_env, active, traps)?.as_scalar()?;
                let en = self.enc_expr(end, env, old_env, active, traps)?.as_scalar()?;
                Ok(SymVal::Scalar(format!(
                    "(and (bvule {st} {en}) (bvule {en} {len}) (<= (dec_val {data} (ubv_to_int {st}) (ubv_to_int {en})) {}))",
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
                let SymVal::Slice { data, len } = self.enc_expr(bytes, env, old_env, active, traps)? else {
                    return Err("dec_eq() on non-slice".to_owned());
                };
                let st = self.enc_expr(start, env, old_env, active, traps)?.as_scalar()?;
                let en = self.enc_expr(end, env, old_env, active, traps)?.as_scalar()?;
                let tgt = self.enc_expr(target, env, old_env, active, traps)?.as_scalar()?;
                Ok(SymVal::Scalar(format!(
                    "(and (bvule {st} {en}) (bvule {en} {len}) (= (dec_val {data} (ubv_to_int {st}) (ubv_to_int {en})) (ubv_to_int {tgt})))"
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
                let SymVal::Slice { data, len } = self.enc_expr(bytes, env, old_env, active, traps)? else {
                    return Err("dec_cmp() on non-slice".to_owned());
                };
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
                    "(and (bvule {st} {en}) (bvule {en} {len}) ({sop} (dec_val {data} (ubv_to_int {st}) (ubv_to_int {en})) (ubv_to_int {tgt})))"
                )))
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

fn pack_sym_to_bv(sym: &SymVal) -> Result<String, String> {
    match sym {
        SymVal::Scalar(s) => Ok(s.clone()),
        SymVal::Tuple(ts) => {
            let parts: Vec<String> = ts.iter().map(pack_sym_to_bv).collect::<Result<_, _>>()?;
            if parts.len() == 1 {
                Ok(parts[0].clone())
            } else {
                Ok(format!("(concat {})", parts.join(" ")))
            }
        }
        _ => Err("cannot pack non-scalar/tuple value into array element".to_owned()),
    }
}

fn unpack_bv_to_sym(bv: &str, ty: &Ty) -> Result<SymVal, String> {
    match ty {
        Ty::Int { .. } | Ty::Bool => Ok(SymVal::Scalar(bv.to_owned())),
        Ty::Tuple(ts) => {
            let mut total = 0u16;
            for t in ts {
                total += int_bits(t)?;
            }
            let mut hi = total;
            let mut parts = Vec::new();
            for t in ts {
                let w = int_bits(t)?;
                let lo = hi - w;
                parts.push(SymVal::Scalar(format!("((_ extract {} {lo}) {bv})", hi - 1)));
                hi = lo;
            }
            Ok(SymVal::Tuple(parts))
        }
        _ => Err(format!("cannot unpack array element into `{}`", ty.slime_name())),
    }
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
        (SymVal::Slice { data: dx, len: lx }, SymVal::Slice { data: dy, len: ly }) => {
            if dx == dy {
                Ok(format!("(= {lx} {ly})"))
            } else {
                let qi = fresh("eq_i");
                Ok(format!(
                    "(and (= {lx} {ly}) (forall (({qi} (_ BitVec {pw}))) (=> (bvult {qi} {lx}) (= (select {dx} {qi}) (select {dy} {qi})))))"
                ))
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
        (SymVal::Slice { data: dx, len: lx }, SymVal::Slice { data: dy, len: ly }) => {
            Ok(SymVal::Slice {
                data: if dx == dy { dx.clone() } else { format!("(ite {cond} {dx} {dy})") },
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

// ============================================================================
// Strict SMT-LIB2 S-expression model parser
// ============================================================================

#[derive(Clone, Debug)]
enum Sexp {
    Atom(String),
    List(Vec<Sexp>),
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
        (SymVal::Slice { data, len }, Ty::Slice(elem)) => {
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
            let arr_expr = defs.get(data);
            for i in 0..n {
                let raw = match arr_expr {
                    Some(ae) => eval_array_select(ae, i as u128)?,
                    None => 0,
                };
                items.push(decode_packed_bv(raw, elem)?);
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
