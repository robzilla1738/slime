//! Exact mathematical `Int`+`Array` SMT encoder (with full fixed-width range constraints
//! and no-trap VCs) for non-bitwise integer division/multiplication (`charge_units`) and
//! arbitrary-length decimal parsers (`parse_content_length`).
//!
//! Soundness guarantee: every `uW`/`iW` variable is constrained to `[min(T), max(T)]`, every
//! arithmetic op emits an explicit no-overflow/no-div-by-zero VC, and any bitwise/wrapping op
//! returns `None` so the caller uses exact fixed-width `QF_BV` instead.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{AssignTarget, VBinOp, VExpr, VExprKind, VFunction, VPattern, VProgram, VStmt, VUnaryOp};
use crate::smt::{run_z3_raw, SmtOutcome, Z3RawStatus};
use crate::types::{FailureKind, Ty, Value};

/// Returns `true` when `f` combines multiplication and division (or quantified slice specs)
/// without bitwise ops, where exact range-constrained `Int` avoids `QF_BV` bit-blast timeouts.
pub(crate) fn prefers_int_solver(f: &VFunction) -> bool {
    let mut has_mul = false;
    let mut has_div = false;
    let mut has_quant = false;
    let mut has_bit = false;
    let mut scan_op = |op: VBinOp| match op {
        VBinOp::Mul => has_mul = true,
        VBinOp::Div | VBinOp::Rem => has_div = true,
        VBinOp::BitAnd | VBinOp::BitOr | VBinOp::BitXor | VBinOp::Shl | VBinOp::Shr
        | VBinOp::WrappingAdd | VBinOp::WrappingSub | VBinOp::WrappingMul => has_bit = true,
        _ => {}
    };
    fn walk_expr(e: &VExpr, f: &mut impl FnMut(VBinOp), has_quant: &mut bool) {
        match &e.kind {
            VExprKind::Sorted(_) | VExprKind::Forall { .. } | VExprKind::Exists { .. } => {
                *has_quant = true;
                match &e.kind {
                    VExprKind::Forall { lo, hi, body, .. } | VExprKind::Exists { lo, hi, body, .. } => {
                        walk_expr(lo, f, has_quant);
                        walk_expr(hi, f, has_quant);
                        walk_expr(body, f, has_quant);
                    }
                    _ => {}
                }
            }
            VExprKind::Binary { op, lhs, rhs } => { f(*op); walk_expr(lhs, f, has_quant); walk_expr(rhs, f, has_quant); }
            VExprKind::Unary { expr, .. } | VExprKind::Old(expr) | VExprKind::Cast { expr, .. }
            | VExprKind::IsSome(expr) | VExprKind::IsNone(expr) | VExprKind::OptionSome(expr)
            | VExprKind::IsOk(expr) | VExprKind::IsErr(expr) | VExprKind::ResultOk(expr)
            | VExprKind::ResultErr(expr) | VExprKind::Field { base: expr, .. }
            | VExprKind::Unwrap(expr) => walk_expr(expr, f, has_quant),
            VExprKind::StructLit { fields, .. } => {
                for (_, fe) in fields { walk_expr(fe, f, has_quant); }
            }
            VExprKind::EnumLit { payload, .. } => {
                for pe in payload { walk_expr(pe, f, has_quant); }
            }
            VExprKind::If { cond, then_expr, else_expr } => {
                walk_expr(cond, f, has_quant); walk_expr(then_expr, f, has_quant); walk_expr(else_expr, f, has_quant);
            }
            VExprKind::Match { scrutinee, arms } => {
                walk_expr(scrutinee, f, has_quant);
                for a in arms {
                    if let Some(g) = &a.guard {
                        walk_expr(g, f, has_quant);
                    }
                    walk_expr(&a.body, f, has_quant);
                }
            }
            _ => {}
        }
    }
    fn walk_stmt(s: &VStmt, f: &mut impl FnMut(VBinOp), has_quant: &mut bool) {
        match s {
            VStmt::Let { init, .. } => walk_expr(init, f, has_quant),
            VStmt::Assign { value, .. } => walk_expr(value, f, has_quant),
            VStmt::If { cond, then_body, else_body } => {
                walk_expr(cond, f, has_quant);
                for x in then_body { walk_stmt(x, f, has_quant); }
                for x in else_body { walk_stmt(x, f, has_quant); }
            }
            VStmt::While { cond, invariants, decreases, body } => {
                walk_expr(cond, f, has_quant);
                for inv in invariants { walk_expr(inv, f, has_quant); }
                if let Some(d) = decreases { walk_expr(d, f, has_quant); }
                for x in body { walk_stmt(x, f, has_quant); }
            }
            VStmt::ForRange { start, end, invariants, decreases, body, .. } => {
                walk_expr(start, f, has_quant);
                walk_expr(end, f, has_quant);
                for inv in invariants { walk_expr(inv, f, has_quant); }
                if let Some(d) = decreases { walk_expr(d, f, has_quant); }
                for x in body { walk_stmt(x, f, has_quant); }
            }
            VStmt::Return(Some(e)) | VStmt::Assert(e) | VStmt::Expr(e) => walk_expr(e, f, has_quant),
            _ => {}
        }
    }
    for r in &f.contract.requires { walk_expr(r, &mut scan_op, &mut has_quant); }
    for e in &f.contract.ensures { walk_expr(e, &mut scan_op, &mut has_quant); }
    for s in &f.body { walk_stmt(s, &mut scan_op, &mut has_quant); }
    if let Some(t) = &f.tail { walk_expr(t, &mut scan_op, &mut has_quant); }
    (has_mul && has_div || has_quant) && !has_bit
}

/// Returns `true` when `f` references `dec_val` ghost predicates (`dec_fits_u64`/`dec_eq`/`dec_le`/etc.).
pub(crate) fn uses_dec_ghost(f: &VFunction) -> bool {
    let mut found = false;
    for r in &f.contract.requires {
        scan_dec(r, &mut found);
    }
    for e in &f.contract.ensures {
        scan_dec(e, &mut found);
    }
    for s in &f.body {
        scan_dec_stmt(s, &mut found);
    }
    if let Some(t) = &f.tail {
        scan_dec(t, &mut found);
    }
    found
}

fn scan_dec_stmt(s: &VStmt, out: &mut bool) {
    match s {
        VStmt::Let { init, .. } => scan_dec(init, out),
        VStmt::Assign { value, .. } => scan_dec(value, out),
        VStmt::If { cond, then_body, else_body } => {
            scan_dec(cond, out);
            for x in then_body { scan_dec_stmt(x, out); }
            for x in else_body { scan_dec_stmt(x, out); }
        }
        VStmt::While { cond, invariants, decreases, body } => {
            scan_dec(cond, out);
            for i in invariants { scan_dec(i, out); }
            if let Some(d) = decreases { scan_dec(d, out); }
            for x in body { scan_dec_stmt(x, out); }
        }
        VStmt::ForRange { start, end, invariants, decreases, body, .. } => {
            scan_dec(start, out);
            scan_dec(end, out);
            for i in invariants { scan_dec(i, out); }
            if let Some(d) = decreases { scan_dec(d, out); }
            for x in body { scan_dec_stmt(x, out); }
        }
        VStmt::Return(Some(e)) | VStmt::Assert(e) | VStmt::Expr(e) => scan_dec(e, out),
        _ => {}
    }
}

fn scan_dec(e: &VExpr, out: &mut bool) {
    match &e.kind {
        VExprKind::DecFitsU64 { .. } | VExprKind::DecEq { .. } | VExprKind::DecCmp { .. } => {
            *out = true;
        }
        VExprKind::Binary { lhs, rhs, .. } => {
            scan_dec(lhs, out);
            scan_dec(rhs, out);
        }
        VExprKind::Unary { expr, .. }
        | VExprKind::Old(expr)
        | VExprKind::Cast { expr, .. }
        | VExprKind::IsSome(expr)
        | VExprKind::IsNone(expr)
        | VExprKind::OptionSome(expr)
        | VExprKind::Unwrap(expr) => scan_dec(expr, out),
        VExprKind::Forall { lo, hi, body, .. } | VExprKind::Exists { lo, hi, body, .. } => {
            scan_dec(lo, out);
            scan_dec(hi, out);
            scan_dec(body, out);
        }
        _ => {}
    }
}

/// Attempts an exact `Int`+`Array` proof via Z3. Returns `None` if the function uses
/// bitwise/wrapping/unsupported constructs (never returns a false proof).
pub(crate) fn verify_with_smt_int(
    program: &VProgram,
    z3_path: &str,
    timeout_ms: u64,
) -> Option<SmtOutcome> {
    let mut enc = IntEnc::new(program);
    let q = enc.encode_fn(&program.target).ok()?;
    // 1. Check precondition well-formedness before assuming `requires`.
    if !q.pre_traps.is_empty() {
        match run_z3_raw(z3_path, &q.render_pre(), timeout_ms.min(2_500)) {
            Z3RawStatus::Unsat => {}
            Z3RawStatus::Sat => {
                // Defer to BV encoder to extract a concrete witness for the precondition trap.
                return Some(SmtOutcome::Unknown {
                    reason: "precondition trap detected in Int+Array encoder (deferred to BV)".to_owned(),
                    query: q.render_pre(),
                });
            }
            Z3RawStatus::Timeout => {
                return Some(SmtOutcome::Timeout {
                    limit_ms: timeout_ms,
                    query: q.render_pre(),
                });
            }
            Z3RawStatus::Unknown(reason) => {
                return Some(SmtOutcome::Unknown {
                    reason,
                    query: q.render_pre(),
                });
            }
        }
    }
    let script = q.render(&q.vcs);
    match run_z3_raw(z3_path, &script, timeout_ms) {
        Z3RawStatus::Unsat => {
            let vacuous = if q.preconds.is_empty() {
                false
            } else {
                let vac_script = q.render_vacuity();
                matches!(
                    run_z3_raw(z3_path, &vac_script, timeout_ms.min(2_000)),
                    Z3RawStatus::Unsat
                )
            };
            Some(SmtOutcome::Proved {
                vacuous_precondition: vacuous,
                termination_proved: q.all_loops_terminate,
                query: script,
            })
        }
        Z3RawStatus::Sat => {
            // Return Unknown so callers fall back to primary BV model/counterexample cleanly.
            Some(SmtOutcome::Unknown {
                reason: "exact Int+Array encoder found satisfiable negation (model extraction deferred to BV)".to_owned(),
                query: script,
            })
        }
        Z3RawStatus::Timeout => Some(SmtOutcome::Timeout {
            limit_ms: timeout_ms,
            query: script,
        }),
        Z3RawStatus::Unknown(reason) => Some(SmtOutcome::Unknown {
            reason,
            query: script,
        }),
    }
}

#[derive(Clone)]
enum Sym {
    Scalar(String),
    Slice { data: String, len: String },
    Option { is_some: String, payload: Box<Sym> },
    Result { is_ok: String, ok: Box<Sym>, err: Box<Sym> },
    Struct { fields: Vec<(String, Sym)> },
    Enum { tag: String, payloads: Vec<Vec<Sym>> },
}

impl Sym {
    fn scalar(&self) -> Result<String, ()> {
        match self {
            Self::Scalar(s) => Ok(s.clone()),
            _ => Err(()),
        }
    }
}

struct Query {
    decls: Vec<String>,
    axioms: Vec<String>,
    preconds: Vec<String>,
    pre_traps: Vec<(FailureKind, String, String)>,
    vcs: Vec<(FailureKind, String, String)>,
    all_loops_terminate: bool,
}

impl Query {
    fn render_pre(&self) -> String {
        let mut s = String::from("(set-logic ALL)\n");
        for d in &self.decls {
            s.push_str(d);
            s.push('\n');
        }
        for a in &self.axioms {
            s.push_str("(assert ");
            s.push_str(a);
            s.push_str(")\n");
        }
        let negs = self
            .pre_traps
            .iter()
            .map(|(_, _, f)| format!("(not {f})"))
            .collect::<Vec<_>>()
            .join(" ");
        if self.pre_traps.len() == 1 {
            s.push_str(&format!("(assert {negs})\n"));
        } else {
            s.push_str(&format!("(assert (or {negs}))\n"));
        }
        s.push_str("(check-sat)\n");
        s
    }

    fn render(&self, vcs: &[(FailureKind, String, String)]) -> String {
        let mut s = String::from("(set-logic ALL)\n");
        for d in &self.decls {
            s.push_str(d);
            s.push('\n');
        }
        for a in &self.axioms {
            s.push_str("(assert ");
            s.push_str(a);
            s.push_str(")\n");
        }
        for p in &self.preconds {
            s.push_str("(assert ");
            s.push_str(p);
            s.push_str(")\n");
        }
        if vcs.is_empty() {
            s.push_str("(assert false)\n");
        } else if vcs.len() == 1 {
            s.push_str(&format!("(assert (not {}))\n", vcs[0].2));
        } else {
            let negs = vcs
                .iter()
                .map(|(_, _, f)| format!("(not {f})"))
                .collect::<Vec<_>>()
                .join(" ");
            s.push_str(&format!("(assert (or {negs}))\n"));
        }
        s.push_str("(check-sat)\n");
        s
    }

    fn render_vacuity(&self) -> String {
        let mut s = String::from("(set-logic ALL)\n");
        for d in &self.decls {
            s.push_str(d);
            s.push('\n');
        }
        for a in &self.axioms {
            s.push_str("(assert ");
            s.push_str(a);
            s.push_str(")\n");
        }
        for p in &self.preconds {
            s.push_str("(assert ");
            s.push_str(p);
            s.push_str(")\n");
        }
        s.push_str("(check-sat)\n");
        s
    }
}

struct State {
    env: BTreeMap<String, Sym>,
    var_tys: BTreeMap<String, Ty>,
    old_env: BTreeMap<String, Sym>,
    active: String,
    returns: Vec<(String, Sym, BTreeMap<String, Sym>)>,
}

struct IntEnc<'a> {
    prog: &'a VProgram,
    next: usize,
    decls: Vec<String>,
    axioms: Vec<String>,
    dec_emitted: bool,
    preconds: Vec<String>,
    pre_traps: Vec<(FailureKind, String, String)>,
    vcs: Vec<(FailureKind, String, String)>,
    all_loops_terminate: bool,
}

impl<'a> IntEnc<'a> {
    fn new(prog: &'a VProgram) -> Self {
        Self {
            prog,
            next: 0,
            decls: Vec::new(),
            axioms: Vec::new(),
            dec_emitted: false,
            preconds: Vec::new(),
            pre_traps: Vec::new(),
            vcs: Vec::new(),
            all_loops_terminate: true,
        }
    }

    fn fresh(&mut self, p: &str) -> String {
        let id = self.next;
        self.next += 1;
        format!("{p}_{id}")
    }

    fn default_sym(&mut self, ty: &Ty) -> Result<Sym, ()> {
        match ty {
            Ty::Unit => Ok(Sym::Scalar("true".to_owned())),
            Ty::Bool => Ok(Sym::Scalar("false".to_owned())),
            Ty::Int { .. } => Ok(Sym::Scalar("0".to_owned())),
            Ty::Struct(name) => {
                let sdef = self.prog.structs.get(name).cloned().ok_or(())?;
                let mut fs = Vec::with_capacity(sdef.fields.len());
                for (fname, fty) in &sdef.fields {
                    fs.push((fname.clone(), self.default_sym(fty)?));
                }
                Ok(Sym::Struct { fields: fs })
            }
            Ty::Enum(name) => {
                let edef = self.prog.enums.get(name).cloned().ok_or(())?;
                let mut payloads = Vec::with_capacity(edef.variants.len());
                for vdef in &edef.variants {
                    let mut row = Vec::with_capacity(vdef.payload.len());
                    for pty in &vdef.payload {
                        row.push(self.default_sym(pty)?);
                    }
                    payloads.push(row);
                }
                Ok(Sym::Enum { tag: "0".to_owned(), payloads })
            }
            _ => Err(()),
        }
    }

    fn emit_dec_axioms(&mut self) {
        if self.dec_emitted {
            return;
        }
        self.dec_emitted = true;
        self.decls
            .push("(declare-fun dec_val ((Array Int Int) Int Int) Int)".to_owned());
        self.axioms.push(
            "(forall ((a (Array Int Int)) (s Int)) (! (= (dec_val a s s) 0) :pattern ((dec_val a s s))))".to_owned(),
        );
        self.axioms.push(
            "(forall ((a (Array Int Int)) (s Int) (e Int)) (! (=> (<= s e) (= (dec_val a s (+ e 1)) (+ (* 10 (dec_val a s e)) (- (select a e) 48)))) :pattern ((dec_val a s (+ e 1)))))".to_owned(),
        );
        // Inductive monotonicity lemma: non-negative decimal prefix never shrinks when ASCII digits are appended.
        self.axioms.push(
            "(forall ((a (Array Int Int)) (s Int) (k Int) (m Int)) (! (=> (and (<= s k) (<= k m) (>= (dec_val a s k) 0) (forall ((j Int)) (! (=> (and (<= k j) (< j m)) (and (>= (select a j) 48) (<= (select a j) 57))) :pattern ((select a j))))) (<= (dec_val a s k) (dec_val a s m))) :pattern ((dec_val a s k) (dec_val a s m))))".to_owned(),
        );
    }

    fn int_lit(val: i128) -> String {
        if val < 0 {
            format!("(- {})", val.unsigned_abs())
        } else {
            val.to_string()
        }
    }

    fn range_assert(&self, sym: &str, ty: &Ty) -> Option<String> {
        let lo = ty.int_min()?;
        let hi = ty.int_max()?;
        Some(format!("(and (>= {sym} {}) (<= {sym} {}))", Self::int_lit(lo), Self::int_lit(hi)))
    }

    fn decl(&mut self, ty: &Ty, hint: &str) -> Result<Sym, ()> {
        match ty {
            Ty::Unit => Ok(Sym::Scalar("true".to_owned())),
            Ty::Bool => {
                let s = self.fresh(hint);
                self.decls.push(format!("(declare-const {s} Bool)"));
                Ok(Sym::Scalar(s))
            }
            Ty::Int { .. } => {
                let s = self.fresh(hint);
                self.decls.push(format!("(declare-const {s} Int)"));
                if let Some(ra) = self.range_assert(&s, ty) {
                    self.axioms.push(ra);
                }
                Ok(Sym::Scalar(s))
            }
            Ty::Slice(elem) => {
                let lo = elem.int_min().ok_or(())?;
                let hi = elem.int_max().ok_or(())?;
                let data = self.fresh(&format!("{hint}_d"));
                let len = self.fresh(&format!("{hint}_l"));
                self.decls
                    .push(format!("(declare-const {data} (Array Int Int))"));
                self.decls.push(format!("(declare-const {len} Int)"));
                let ptr_max = Ty::uint(self.prog.ptr_bits.bits()).int_max().ok_or(())?;
                self.axioms
                    .push(format!("(and (>= {len} 0) (<= {len} {ptr_max}))"));
                self.axioms.push(format!(
                    "(forall ((k Int)) (! (and (>= (select {data} k) {}) (<= (select {data} k) {})) :pattern ((select {data} k))))",
                    Self::int_lit(lo),
                    Self::int_lit(hi)
                ));
                Ok(Sym::Slice { data, len })
            }
            Ty::Struct(name) => {
                let sdef = self.prog.structs.get(name).cloned().ok_or(())?;
                let mut fs = Vec::with_capacity(sdef.fields.len());
                for (fname, fty) in &sdef.fields {
                    fs.push((fname.clone(), self.decl(fty, &format!("{hint}_{fname}"))?));
                }
                Ok(Sym::Struct { fields: fs })
            }
            Ty::Enum(name) => {
                let edef = self.prog.enums.get(name).cloned().ok_or(())?;
                let tag = self.fresh(&format!("{hint}_tag"));
                self.decls.push(format!("(declare-const {tag} Int)"));
                self.axioms.push(format!("(and (>= {tag} 0) (< {tag} {}))", edef.variants.len()));
                let mut payloads = Vec::with_capacity(edef.variants.len());
                for (vi, vdef) in edef.variants.iter().enumerate() {
                    let mut row = Vec::with_capacity(vdef.payload.len());
                    for (pi, pty) in vdef.payload.iter().enumerate() {
                        row.push(self.decl(pty, &format!("{hint}_v{vi}_{pi}"))?);
                    }
                    payloads.push(row);
                }
                Ok(Sym::Enum { tag, payloads })
            }
            _ => Err(()),
        }
    }

    fn encode_fn(&mut self, f: &VFunction) -> Result<Query, ()> {
        let mut env = BTreeMap::new();
        let mut var_tys = BTreeMap::new();
        for p in &f.params {
            let s = self.decl(&p.ty, &format!("p_{}", p.name))?;
            env.insert(p.name.clone(), s);
            var_tys.insert(p.name.clone(), p.ty.clone());
        }
        let old_env = env.clone();
        let mut acc_pre = "true".to_owned();
        for req in &f.contract.requires {
            let saved = self.vcs.len();
            let b = self.enc(req, &env, &old_env, &acc_pre)?.scalar()?;
            let req_traps: Vec<_> = self.vcs.drain(saved..).collect();
            for (k, d, f) in req_traps {
                self.pre_traps.push((k, d, imp(&acc_pre, &f)));
            }
            self.preconds.push(b.clone());
            acc_pre = and_s(&acc_pre, &b);
        }
        let mut st = State {
            env,
            var_tys,
            old_env,
            active: "true".to_owned(),
            returns: Vec::new(),
        };
        self.exec_stmts(&f.body, &mut st)?;
        if let Some(t) = &f.tail {
            let tv = self.enc(t, &st.env, &st.old_env, &st.active)?;
            if st.active != "false" {
                st.returns.push((st.active.clone(), tv, st.env.clone()));
            }
        }
        for (rc, rv, penv) in st.returns {
            let mut post_hyp = rc.clone();
            for (idx, ens) in f.contract.ensures.iter().enumerate() {
                let binder = f
                    .contract
                    .ensures_binders
                    .get(idx)
                    .unwrap_or(&f.contract.ensures_binder);
                let mut post = penv.clone();
                post.insert(binder.clone(), rv.clone());
                let eb = self.enc(ens, &post, &st.old_env, &post_hyp)?.scalar()?;
                self.vcs.push((
                    FailureKind::PostconditionViolated,
                    "ensures postcondition violated".to_owned(),
                    imp(&rc, &eb),
                ));
                post_hyp = and_s(&post_hyp, &eb);
            }
        }
        Ok(Query {
            decls: std::mem::take(&mut self.decls),
            axioms: std::mem::take(&mut self.axioms),
            preconds: std::mem::take(&mut self.preconds),
            pre_traps: std::mem::take(&mut self.pre_traps),
            vcs: std::mem::take(&mut self.vcs),
            all_loops_terminate: self.all_loops_terminate,
        })
    }

    fn exec_stmts(&mut self, stmts: &[VStmt], st: &mut State) -> Result<(), ()> {
        for s in stmts {
            if st.active == "false" {
                break;
            }
            self.exec_stmt(s, st)?;
        }
        Ok(())
    }

    fn exec_scoped_stmts(&mut self, stmts: &[VStmt], st: &mut State) -> Result<(), ()> {
        let mut shadowed: BTreeMap<String, (Option<Sym>, Option<Ty>)> = BTreeMap::new();
        let res = (|| -> Result<(), ()> {
            for s in stmts {
                if st.active == "false" {
                    break;
                }
                if let VStmt::Let { name, .. } = s {
                    shadowed
                        .entry(name.clone())
                        .or_insert_with(|| (st.env.get(name).cloned(), st.var_tys.get(name).cloned()));
                }
                self.exec_stmt(s, st)?;
            }
            Ok(())
        })();
        for (k, (prev_v, prev_t)) in shadowed {
            match prev_v {
                Some(v) => {
                    st.env.insert(k.clone(), v);
                }
                None => {
                    st.env.remove(&k);
                }
            }
            match prev_t {
                Some(t) => {
                    st.var_tys.insert(k, t);
                }
                None => {
                    st.var_tys.remove(&k);
                }
            }
        }
        res
    }

    fn exec_stmt(&mut self, stmt: &VStmt, st: &mut State) -> Result<(), ()> {
        match stmt {
            VStmt::Let { name, ty, init } => {
                let v = self.enc(init, &st.env, &st.old_env, &st.active)?;
                st.env.insert(name.clone(), v);
                st.var_tys.insert(name.clone(), ty.clone());
                Ok(())
            }
            VStmt::Assign { target: AssignTarget::Var(name), value } => {
                let v = self.enc(value, &st.env, &st.old_env, &st.active)?;
                st.env.insert(name.clone(), v);
                Ok(())
            }
            VStmt::Assign { target: t @ AssignTarget::Field { .. }, value } => {
                let v = self.enc(value, &st.env, &st.old_env, &st.active)?;
                let root = t.root_var().to_owned();
                let cur = st.env.get(&root).cloned().ok_or(())?;
                let updated = set_field_path(cur, t, v)?;
                st.env.insert(root, updated);
                Ok(())
            }
            VStmt::If { cond, then_body, else_body } => {
                let c = self.enc(cond, &st.env, &st.old_env, &st.active)?.scalar()?;
                let pre_act = st.active.clone();
                let mut t = State {
                    env: st.env.clone(),
                    var_tys: st.var_tys.clone(),
                    old_env: st.old_env.clone(),
                    active: and_s(&pre_act, &c),
                    returns: Vec::new(),
                };
                self.exec_scoped_stmts(then_body, &mut t)?;
                let mut e = State {
                    env: st.env.clone(),
                    var_tys: st.var_tys.clone(),
                    old_env: st.old_env.clone(),
                    active: and_s(&pre_act, &format!("(not {c})")),
                    returns: Vec::new(),
                };
                self.exec_scoped_stmts(else_body, &mut e)?;
                st.returns.extend(t.returns);
                st.returns.extend(e.returns);
                st.active = or_s(&t.active, &e.active);
                let keys: Vec<String> = st.env.keys().cloned().collect();
                for k in keys {
                    if let (Some(tv), Some(ev)) = (t.env.get(&k), e.env.get(&k)) {
                        let m = if t.active == "false" {
                            ev.clone()
                        } else if e.active == "false" {
                            tv.clone()
                        } else {
                            ite_s(&c, tv, ev)?
                        };
                        st.env.insert(k, m);
                    }
                }
                Ok(())
            }
            VStmt::While {
                cond,
                invariants,
                decreases,
                body,
            } => {
                if invariants.is_empty() {
                    return Err(());
                }
                let entry_active = st.active.clone();
                let mut init_hyp = entry_active.clone();
                for (i, inv) in invariants.iter().enumerate() {
                    let iv = self.enc(inv, &st.env, &st.old_env, &init_hyp)?.scalar()?;
                    self.vcs.push((
                        FailureKind::LoopInvariantViolated,
                        format!("loop invariant #{i} failed on entry"),
                        imp(&entry_active, &iv),
                    ));
                    init_hyp = and_s(&init_hyp, &iv);
                }
                let mut modified = BTreeSet::new();
                collect_mod(body, &mut modified);
                let mut havoc = st.env.clone();
                for m in &modified {
                    if let Some(mty) = st.var_tys.get(m).cloned() {
                        havoc.insert(m.clone(), self.decl(&mty, &format!("lh_{m}"))?);
                    }
                }
                let mut inv_h = "true".to_owned();
                for inv in invariants {
                    let hyp = and_s(&entry_active, &inv_h);
                    let iv = self.enc(inv, &havoc, &st.old_env, &hyp)?.scalar()?;
                    inv_h = and_s(&inv_h, &iv);
                }
                let guard = self.enc(cond, &havoc, &st.old_env, &and_s(&entry_active, &inv_h))?.scalar()?;
                let iter_act = and_s(&and_s(&entry_active, &inv_h), &guard);
                let dec_before = match decreases {
                    Some(d) => Some(self.enc(d, &havoc, &st.old_env, &iter_act)?.scalar()?),
                    None => {
                        self.all_loops_terminate = false;
                        None
                    }
                };
                let mut b_st = State {
                    env: havoc,
                    var_tys: st.var_tys.clone(),
                    old_env: st.old_env.clone(),
                    active: iter_act,
                    returns: Vec::new(),
                };
                self.exec_scoped_stmts(body, &mut b_st)?;
                st.returns.extend(b_st.returns);
                if b_st.active != "false" {
                    let mut pres_hyp = b_st.active.clone();
                    for (i, inv) in invariants.iter().enumerate() {
                        let iv = self.enc(inv, &b_st.env, &st.old_env, &pres_hyp)?.scalar()?;
                        self.vcs.push((
                            FailureKind::LoopInvariantViolated,
                            format!("loop invariant #{i} not preserved"),
                            imp(&b_st.active, &iv),
                        ));
                        pres_hyp = and_s(&pres_hyp, &iv);
                    }
                    if let (Some(d), Some(before_v)) = (decreases, dec_before) {
                        let after_v = self.enc(d, &b_st.env, &st.old_env, &b_st.active)?.scalar()?;
                        self.vcs.push((
                            FailureKind::TerminationViolated,
                            "loop variant failed".to_owned(),
                            imp(&b_st.active, &format!("(and (>= {before_v} 0) (< {after_v} {before_v}))")),
                        ));
                    }
                }
                let mut exit_env = st.env.clone();
                for m in &modified {
                    if let Some(mty) = st.var_tys.get(m).cloned() {
                        exit_env.insert(m.clone(), self.decl(&mty, &format!("le_{m}"))?);
                    }
                }
                let mut exit_h = "true".to_owned();
                for inv in invariants {
                    let hyp = and_s(&entry_active, &exit_h);
                    let iv = self.enc(inv, &exit_env, &st.old_env, &hyp)?.scalar()?;
                    exit_h = and_s(&exit_h, &iv);
                }
                let exit_g = self.enc(cond, &exit_env, &st.old_env, &and_s(&entry_active, &exit_h))?.scalar()?;
                st.active = and_s(&entry_active, &and_s(&exit_h, &format!("(not {exit_g})")));
                st.env = exit_env;
                Ok(())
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
                    return Err(());
                }
                let start_s = self.enc(start, &st.env, &st.old_env, &st.active)?;
                let end_s = self.enc(end, &st.env, &st.old_env, &st.active)?;
                let saved_var = st.env.get(var).cloned();
                let saved_var_ty = st.var_tys.get(var).cloned();
                let end_name = self.fresh("__for_end");
                st.env.insert(var.clone(), start_s);
                st.var_tys.insert(var.clone(), ty.clone());
                st.env.insert(end_name.clone(), end_s);
                st.var_tys.insert(end_name.clone(), ty.clone());
                let entry_active = st.active.clone();

                // Initiation.
                let mut init_hyp = entry_active.clone();
                for (i, inv) in invariants.iter().enumerate() {
                    let iv = self.enc(inv, &st.env, &st.old_env, &init_hyp)?.scalar()?;
                    self.vcs.push((
                        FailureKind::LoopInvariantViolated,
                        format!("loop invariant #{i} failed on entry"),
                        imp(&entry_active, &iv),
                    ));
                    init_hyp = and_s(&init_hyp, &iv);
                }

                let mut modified = BTreeSet::new();
                collect_mod(body, &mut modified);
                if modified.contains(var) {
                    return Err(()); // Mutated `for` induction var falls back to strict analysis.
                }
                modified.insert(var.clone());

                let mut havoc = st.env.clone();
                for m in &modified {
                    if let Some(mty) = st.var_tys.get(m).cloned() {
                        havoc.insert(m.clone(), self.decl(&mty, &format!("lh_{m}"))?);
                    }
                }
                let mut inv_h = "true".to_owned();
                for inv in invariants {
                    let hyp = and_s(&entry_active, &inv_h);
                    let iv = self.enc(inv, &havoc, &st.old_env, &hyp)?.scalar()?;
                    inv_h = and_s(&inv_h, &iv);
                }
                let cur_v = havoc.get(var).ok_or(())?.scalar()?;
                let end_v = havoc.get(&end_name).ok_or(())?.scalar()?;
                let guard = if *inclusive {
                    format!("(<= {cur_v} {end_v})")
                } else {
                    format!("(< {cur_v} {end_v})")
                };
                let iter_act = and_s(&and_s(&entry_active, &inv_h), &guard);
                let dec_before = match decreases {
                    Some(d) => Some(self.enc(d, &havoc, &st.old_env, &iter_act)?.scalar()?),
                    None => None,
                };
                let mut b_st = State {
                    env: havoc,
                    var_tys: st.var_tys.clone(),
                    old_env: st.old_env.clone(),
                    active: iter_act,
                    returns: Vec::new(),
                };
                self.exec_scoped_stmts(body, &mut b_st)?;
                st.returns.extend(b_st.returns);
                let cont_act = if *inclusive {
                    and_s(&b_st.active, &format!("(distinct {cur_v} {end_v})"))
                } else {
                    b_st.active.clone()
                };
                if cont_act != "false" {
                    let cur_after = b_st.env.get(var).ok_or(())?.scalar()?;
                    let step_next = format!("(+ {cur_after} 1)");
                    b_st.env.insert(var.clone(), Sym::Scalar(step_next));
                    let mut pres_hyp = cont_act.clone();
                    for (i, inv) in invariants.iter().enumerate() {
                        let iv = self.enc(inv, &b_st.env, &st.old_env, &pres_hyp)?.scalar()?;
                        self.vcs.push((
                            FailureKind::LoopInvariantViolated,
                            format!("loop invariant #{i} not preserved"),
                            imp(&cont_act, &iv),
                        ));
                        pres_hyp = and_s(&pres_hyp, &iv);
                    }
                    if let (Some(d), Some(before_v)) = (decreases, dec_before) {
                        let after_v = self.enc(d, &b_st.env, &st.old_env, &cont_act)?.scalar()?;
                        self.vcs.push((
                            FailureKind::TerminationViolated,
                            "loop variant failed".to_owned(),
                            imp(&cont_act, &format!("(and (>= {before_v} 0) (< {after_v} {before_v}))")),
                        ));
                    } else {
                        self.vcs.push((
                            FailureKind::TerminationViolated,
                            "for loop variant".to_owned(),
                            imp(&cont_act, &format!("(< (- {end_v} (+ {cur_v} 1)) (- {end_v} {cur_v}))")),
                        ));
                    }
                }
                let mut exit_env = st.env.clone();
                for m in &modified {
                    if let Some(mty) = st.var_tys.get(m).cloned() {
                        exit_env.insert(m.clone(), self.decl(&mty, &format!("le_{m}"))?);
                    }
                }
                let mut exit_h = "true".to_owned();
                for inv in invariants {
                    let hyp = and_s(&entry_active, &exit_h);
                    let iv = self.enc(inv, &exit_env, &st.old_env, &hyp)?.scalar()?;
                    exit_h = and_s(&exit_h, &iv);
                }
                let ev = exit_env.get(var).ok_or(())?.scalar()?;
                let ee = exit_env.get(&end_name).ok_or(())?.scalar()?;
                st.active = and_s(&entry_active, &and_s(&exit_h, &format!("(>= {ev} {ee})")));
                exit_env.remove(&end_name);
                st.var_tys.remove(&end_name);
                match saved_var {
                    Some(v) => {
                        exit_env.insert(var.clone(), v);
                    }
                    None => {
                        exit_env.remove(var);
                    }
                }
                match saved_var_ty {
                    Some(t) => {
                        st.var_tys.insert(var.clone(), t);
                    }
                    None => {
                        st.var_tys.remove(var);
                    }
                }
                st.env = exit_env;
                Ok(())
            }
            VStmt::Return(Some(e)) => {
                let rv = self.enc(e, &st.env, &st.old_env, &st.active)?;
                if st.active != "false" {
                    st.returns.push((st.active.clone(), rv, st.env.clone()));
                    st.active = "false".to_owned();
                }
                Ok(())
            }
            VStmt::Assert(c) => {
                let cb = self.enc(c, &st.env, &st.old_env, &st.active)?.scalar()?;
                self.vcs.push((FailureKind::AssertionFailed, "assert failed".to_owned(), imp(&st.active, &cb)));
                Ok(())
            }
            VStmt::Expr(e) => {
                let _ = self.enc(e, &st.env, &st.old_env, &st.active)?;
                Ok(())
            }
            _ => Err(()),
        }
    }

    fn enc(&mut self, expr: &VExpr, env: &BTreeMap<String, Sym>, old: &BTreeMap<String, Sym>, active: &str) -> Result<Sym, ()> {
        match &expr.kind {
            VExprKind::Lit(Value::Bool(b)) => Ok(Sym::Scalar(if *b { "true" } else { "false" }.to_owned())),
            VExprKind::Lit(Value::Int { val, .. }) => Ok(Sym::Scalar(Self::int_lit(*val))),
            VExprKind::Lit(Value::Unit) => Ok(Sym::Scalar("true".to_owned())),
            VExprKind::Var(n) => env.get(n).cloned().ok_or(()),
            VExprKind::Old(e) => self.enc(e, old, old, active),
            VExprKind::Unary { op: VUnaryOp::Not, expr: e } => {
                Ok(Sym::Scalar(format!("(not {})", self.enc(e, env, old, active)?.scalar()?)))
            }
            VExprKind::Binary { op, lhs, rhs } => {
                let l = self.enc(lhs, env, old, active)?.scalar()?;
                if *op == VBinOp::And {
                    let r = self.enc(rhs, env, old, &and_s(active, &l))?.scalar()?;
                    return Ok(Sym::Scalar(and_s(&l, &r)));
                }
                if *op == VBinOp::Or {
                    let r = self.enc(rhs, env, old, &and_s(active, &format!("(not {l})")))?.scalar()?;
                    return Ok(Sym::Scalar(or_s(&l, &r)));
                }
                if *op == VBinOp::Implies {
                    let r = self.enc(rhs, env, old, &and_s(active, &l))?.scalar()?;
                    return Ok(Sym::Scalar(imp(&l, &r)));
                }
                let r = self.enc(rhs, env, old, active)?.scalar()?;
                match op {
                    VBinOp::Eq => Ok(Sym::Scalar(format!("(= {l} {r})"))),
                    VBinOp::Ne => Ok(Sym::Scalar(format!("(distinct {l} {r})"))),
                    VBinOp::Lt => Ok(Sym::Scalar(format!("(< {l} {r})"))),
                    VBinOp::Le => Ok(Sym::Scalar(format!("(<= {l} {r})"))),
                    VBinOp::Gt => Ok(Sym::Scalar(format!("(> {l} {r})"))),
                    VBinOp::Ge => Ok(Sym::Scalar(format!("(>= {l} {r})"))),
                    VBinOp::Add | VBinOp::Sub | VBinOp::Mul => {
                        let lo = expr.ty.int_min().ok_or(())?;
                        let hi = expr.ty.int_max().ok_or(())?;
                        let sop = match op {
                            VBinOp::Add => "+",
                            VBinOp::Sub => "-",
                            _ => "*",
                        };
                        let res = format!("({sop} {l} {r})");
                        self.vcs.push((
                            FailureKind::Overflow,
                            format!("integer {sop} may overflow"),
                            imp(active, &format!("(and (>= {res} {}) (<= {res} {}))", Self::int_lit(lo), Self::int_lit(hi))),
                        ));
                        Ok(Sym::Scalar(res))
                    }
                    VBinOp::Div | VBinOp::Rem => {
                        let signed = matches!(expr.ty, Ty::Int { signed: true, .. });
                        if signed {
                            let min = expr.ty.int_min().ok_or(())?;
                            self.vcs.push((
                                FailureKind::DivideByZero,
                                "signed div/rem may trap".to_owned(),
                                imp(active, &format!("(and (distinct {r} 0) (not (and (= {l} {}) (= {r} (- 1)))))", Self::int_lit(min))),
                            ));
                            return Err(()); // Negative truncation differs from Euclidean div/mod.
                        }
                        self.vcs.push((
                            FailureKind::DivideByZero,
                            "division/remainder by zero".to_owned(),
                            imp(active, &format!("(distinct {r} 0)")),
                        ));
                        let sop = if *op == VBinOp::Div { "div" } else { "mod" };
                        Ok(Sym::Scalar(format!("({sop} {l} {r})")))
                    }
                    _ => Err(()),
                }
            }
            VExprKind::Cast { expr: inner, to_ty, .. } => {
                let s = self.enc(inner, env, old, active)?.scalar()?;
                let lo = to_ty.int_min().ok_or(())?;
                let hi = to_ty.int_max().ok_or(())?;
                self.vcs.push((
                    FailureKind::CastOverflow,
                    format!("cast to {} may overflow", to_ty.slime_name()),
                    imp(active, &format!("(and (>= {s} {}) (<= {s} {}))", Self::int_lit(lo), Self::int_lit(hi))),
                ));
                Ok(Sym::Scalar(s))
            }
            VExprKind::Len(b) => match self.enc(b, env, old, active)? {
                Sym::Slice { len, .. } => Ok(Sym::Scalar(len)),
                _ => Err(()),
            },
            VExprKind::Index { base, index } => match self.enc(base, env, old, active)? {
                Sym::Slice { data, len } => {
                    let i = self.enc(index, env, old, active)?.scalar()?;
                    self.vcs.push((
                        FailureKind::IndexOutOfBounds,
                        "slice index may be out of bounds".to_owned(),
                        imp(active, &format!("(and (>= {i} 0) (< {i} {len}))")),
                    ));
                    Ok(Sym::Scalar(format!("(select {data} {i})")))
                }
                _ => Err(()),
            },
            VExprKind::OptionSome(e) => Ok(Sym::Option {
                is_some: "true".to_owned(),
                payload: Box::new(self.enc(e, env, old, active)?),
            }),
            VExprKind::OptionNone => Ok(Sym::Option {
                is_some: "false".to_owned(),
                payload: Box::new(Sym::Scalar("0".to_owned())),
            }),
            VExprKind::IsSome(e) => match self.enc(e, env, old, active)? {
                Sym::Option { is_some, .. } => Ok(Sym::Scalar(is_some)),
                _ => Err(()),
            },
            VExprKind::IsNone(e) => match self.enc(e, env, old, active)? {
                Sym::Option { is_some, .. } => Ok(Sym::Scalar(format!("(not {is_some})"))),
                _ => Err(()),
            },
            VExprKind::Unwrap(e) => match self.enc(e, env, old, active)? {
                Sym::Option { is_some, payload } => {
                    self.vcs.push((FailureKind::UnwrapFailed, "unwrap on None".to_owned(), imp(active, &is_some)));
                    Ok(*payload)
                }
                Sym::Result { is_ok, ok, .. } => {
                    self.vcs.push((FailureKind::UnwrapFailed, "unwrap on Err".to_owned(), imp(active, &is_ok)));
                    Ok(*ok)
                }
                _ => Err(()),
            },
            VExprKind::ResultOk(e) => {
                let ok = self.enc(e, env, old, active)?;
                let err_ty = match &expr.ty {
                    Ty::Result(_, et) => et.as_ref().clone(),
                    _ => return Err(()),
                };
                let err = self.default_sym(&err_ty)?;
                Ok(Sym::Result {
                    is_ok: "true".to_owned(),
                    ok: Box::new(ok),
                    err: Box::new(err),
                })
            }
            VExprKind::ResultErr(e) => {
                let err = self.enc(e, env, old, active)?;
                let ok_ty = match &expr.ty {
                    Ty::Result(ot, _) => ot.as_ref().clone(),
                    _ => return Err(()),
                };
                let ok = self.default_sym(&ok_ty)?;
                Ok(Sym::Result {
                    is_ok: "false".to_owned(),
                    ok: Box::new(ok),
                    err: Box::new(err),
                })
            }
            VExprKind::IsOk(e) => match self.enc(e, env, old, active)? {
                Sym::Result { is_ok, .. } => Ok(Sym::Scalar(is_ok)),
                _ => Err(()),
            },
            VExprKind::IsErr(e) => match self.enc(e, env, old, active)? {
                Sym::Result { is_ok, .. } => Ok(Sym::Scalar(format!("(not {is_ok})"))),
                _ => Err(()),
            },
            VExprKind::Field { base, name } => match self.enc(base, env, old, active)? {
                Sym::Struct { fields } => fields
                    .into_iter()
                    .find(|(k, _)| k == name)
                    .map(|(_, v)| v)
                    .ok_or(()),
                _ => Err(()),
            },
            VExprKind::StructLit { fields, .. } => {
                let mut out = Vec::with_capacity(fields.len());
                for (fname, fe) in fields {
                    out.push((fname.clone(), self.enc(fe, env, old, active)?));
                }
                Ok(Sym::Struct { fields: out })
            }
            VExprKind::EnumLit { name, variant, payload } => {
                let edef = self.prog.enums.get(name).cloned().ok_or(())?;
                let vidx = edef.variants.iter().position(|v| v.name == *variant).ok_or(())?;
                let mut payloads = Vec::with_capacity(edef.variants.len());
                for (i, vdef) in edef.variants.iter().enumerate() {
                    if i == vidx {
                        let mut row = Vec::with_capacity(payload.len());
                        for pe in payload {
                            row.push(self.enc(pe, env, old, active)?);
                        }
                        payloads.push(row);
                    } else {
                        let mut row = Vec::with_capacity(vdef.payload.len());
                        for pty in &vdef.payload {
                            row.push(self.default_sym(pty)?);
                        }
                        payloads.push(row);
                    }
                }
                Ok(Sym::Enum {
                    tag: vidx.to_string(),
                    payloads,
                })
            }
            VExprKind::Sorted(slice) => match self.enc(slice, env, old, active)? {
                Sym::Slice { data, len } => {
                    let qi = self.fresh("si");
                    let qj = self.fresh("sj");
                    Ok(Sym::Scalar(format!(
                        "(forall (({qi} Int) ({qj} Int)) (=> (and (<= 0 {qi}) (< {qi} {qj}) (< {qj} {len})) (<= (select {data} {qi}) (select {data} {qj}))))"
                    )))
                }
                _ => Err(()),
            },
            VExprKind::Forall { var, lo, hi, body } => {
                let lo_s = self.enc(lo, env, old, active)?.scalar()?;
                let hi_s = self.enc(hi, env, old, active)?.scalar()?;
                let q = self.fresh(&format!("q_{var}"));
                let mut qenv = env.clone();
                qenv.insert(var.clone(), Sym::Scalar(q.clone()));
                let saved_len = self.vcs.len();
                let body_s = self.enc(body, &qenv, old, active)?.scalar()?;
                let qguard = format!("(and (<= {lo_s} {q}) (< {q} {hi_s}))");
                // Re-scope any trap VCs produced inside the quantifier under `(forall q. qguard => ...)`.
                let inner_vcs: Vec<_> = self.vcs.drain(saved_len..).collect();
                for (k, d, f) in inner_vcs {
                    self.vcs.push((
                        k,
                        d,
                        format!("(forall (({q} Int)) (=> {qguard} {f}))"),
                    ));
                }
                Ok(Sym::Scalar(format!("(forall (({q} Int)) (=> {qguard} {body_s}))")))
            }
            VExprKind::Exists { var, lo, hi, body } => {
                let lo_s = self.enc(lo, env, old, active)?.scalar()?;
                let hi_s = self.enc(hi, env, old, active)?.scalar()?;
                let q = self.fresh(&format!("q_{var}"));
                let mut qenv = env.clone();
                qenv.insert(var.clone(), Sym::Scalar(q.clone()));
                let saved_len = self.vcs.len();
                let body_s = self.enc(body, &qenv, old, active)?.scalar()?;
                let qguard = format!("(and (<= {lo_s} {q}) (< {q} {hi_s}))");
                let inner_vcs: Vec<_> = self.vcs.drain(saved_len..).collect();
                for (k, d, f) in inner_vcs {
                    self.vcs.push((
                        k,
                        d,
                        format!("(forall (({q} Int)) (=> {qguard} {f}))"),
                    ));
                }
                Ok(Sym::Scalar(format!("(exists (({q} Int)) (and {qguard} {body_s}))")))
            }
            VExprKind::AllDigits { bytes, start, end } => match self.enc(bytes, env, old, active)? {
                Sym::Slice { data, len } => {
                    let st = self.enc(start, env, old, active)?.scalar()?;
                    let en = self.enc(end, env, old, active)?.scalar()?;
                    let q = self.fresh("di");
                    Ok(Sym::Scalar(format!(
                        "(and (<= 0 {st}) (<= {st} {en}) (<= {en} {len}) (forall (({q} Int)) (! (=> (and (<= {st} {q}) (< {q} {en})) (and (>= (select {data} {q}) 48) (<= (select {data} {q}) 57))) :pattern ((select {data} {q})))))"
                    )))
                }
                _ => Err(()),
            },
            VExprKind::DecFitsU64 { bytes, start, end } => {
                self.emit_dec_axioms();
                let Sym::Slice { data, len } = self.enc(bytes, env, old, active)? else {
                    return Err(());
                };
                let st = self.enc(start, env, old, active)?.scalar()?;
                let en = self.enc(end, env, old, active)?.scalar()?;
                Ok(Sym::Scalar(format!("(and (<= 0 {st}) (<= {st} {en}) (<= {en} {len}) (<= (dec_val {data} {st} {en}) {}))", u64::MAX)))
            }
            VExprKind::DecEq { bytes, start, end, target } => {
                self.emit_dec_axioms();
                let Sym::Slice { data, len } = self.enc(bytes, env, old, active)? else {
                    return Err(());
                };
                let st = self.enc(start, env, old, active)?.scalar()?;
                let en = self.enc(end, env, old, active)?.scalar()?;
                let tgt = self.enc(target, env, old, active)?.scalar()?;
                Ok(Sym::Scalar(format!("(and (<= 0 {st}) (<= {st} {en}) (<= {en} {len}) (= (dec_val {data} {st} {en}) {tgt}))")))
            }
            VExprKind::If { cond, then_expr, else_expr } => {
                let c = self.enc(cond, env, old, active)?.scalar()?;
                let tv = self.enc(then_expr, env, old, &and_s(active, &c))?;
                let ev = self.enc(else_expr, env, old, &and_s(active, &format!("(not {c})")))?;
                ite_s(&c, &tv, &ev)
            }
            VExprKind::Match { scrutinee, arms } => {
                let sv = self.enc(scrutinee, env, old, active)?;
                let mut unmatched = "true".to_owned();
                let mut enc_arms: Vec<(String, Sym)> = Vec::with_capacity(arms.len());
                for arm in arms {
                    if arm.guard.is_some() {
                        // Fall back cleanly to QF_BV, which gates arm guards and guard traps soundly.
                        return Err(());
                    }
                    let mut aenv = env.clone();
                    let pc = match (&arm.pattern, &sv) {
                        (VPattern::Wildcard, _) => "true".to_owned(),
                        (VPattern::Bind(n), _) => { aenv.insert(n.clone(), sv.clone()); "true".to_owned() }
                        (VPattern::OptionNone, Sym::Option { is_some, .. }) => format!("(not {is_some})"),
                        (VPattern::OptionSome(inner), Sym::Option { is_some, payload }) => {
                            match inner.as_ref() {
                                VPattern::Wildcard => {}
                                VPattern::Bind(n) => { aenv.insert(n.clone(), (**payload).clone()); }
                                _ => return Err(()),
                            }
                            is_some.clone()
                        }
                        _ => return Err(()),
                    };
                    let taken = and_s(&unmatched, &pc);
                    let bv = self.enc(&arm.body, &aenv, old, &and_s(active, &taken))?;
                    enc_arms.push((taken, bv));
                    unmatched = and_s(&unmatched, &format!("(not {pc})"));
                }
                if unmatched != "false" {
                    self.vcs.push((
                        FailureKind::AssertionFailed,
                        "non-exhaustive match".to_owned(),
                        imp(active, &format!("(not {unmatched})")),
                    ));
                }
                let mut it = enc_arms.into_iter().rev();
                let (_, mut acc) = it.next().ok_or(())?;
                for (c, v) in it {
                    acc = ite_s(&c, &v, &acc)?;
                }
                Ok(acc)
            }
            _ => Err(()),
        }
    }
}

fn collect_mod(stmts: &[VStmt], out: &mut BTreeSet<String>) {
    for s in stmts {
        match s {
            VStmt::Assign { target, .. } => { out.insert(target.root_var().to_owned()); }
            VStmt::If { then_body, else_body, .. } => {
                collect_mod(then_body, out);
                collect_mod(else_body, out);
            }
            VStmt::While { body, .. } | VStmt::ForRange { body, .. } => collect_mod(body, out),
            _ => {}
        }
    }
}

fn and_s(a: &str, b: &str) -> String {
    match (a, b) {
        ("false", _) | (_, "false") => "false".to_owned(),
        ("true", x) | (x, "true") => x.to_owned(),
        _ => format!("(and {a} {b})"),
    }
}

fn or_s(a: &str, b: &str) -> String {
    match (a, b) {
        ("true", _) | (_, "true") => "true".to_owned(),
        ("false", x) | (x, "false") => x.to_owned(),
        _ => format!("(or {a} {b})"),
    }
}

fn imp(a: &str, b: &str) -> String {
    match (a, b) {
        ("false", _) | (_, "true") => "true".to_owned(),
        ("true", x) => x.to_owned(),
        _ => format!("(=> {a} {b})"),
    }
}

fn ite_s(c: &str, t: &Sym, e: &Sym) -> Result<Sym, ()> {
    if c == "true" { return Ok(t.clone()); }
    if c == "false" { return Ok(e.clone()); }
    match (t, e) {
        (Sym::Scalar(a), Sym::Scalar(b)) => Ok(Sym::Scalar(if a == b { a.clone() } else { format!("(ite {c} {a} {b})") })),
        (Sym::Slice { data: da, len: la }, Sym::Slice { data: db, len: lb }) => Ok(Sym::Slice {
            data: if da == db { da.clone() } else { format!("(ite {c} {da} {db})") },
            len: if la == lb { la.clone() } else { format!("(ite {c} {la} {lb})") },
        }),
        (Sym::Option { is_some: a, payload: pa }, Sym::Option { is_some: b, payload: pb }) => Ok(Sym::Option {
            is_some: format!("(ite {c} {a} {b})"),
            payload: Box::new(ite_s(c, pa, pb)?),
        }),
        (Sym::Result { is_ok: a, ok: oka, err: ea }, Sym::Result { is_ok: b, ok: okb, err: eb }) => Ok(Sym::Result {
            is_ok: format!("(ite {c} {a} {b})"),
            ok: Box::new(ite_s(c, oka, okb)?),
            err: Box::new(ite_s(c, ea, eb)?),
        }),
        (Sym::Struct { fields: fa }, Sym::Struct { fields: fb }) if fa.len() == fb.len() => {
            let mut fs = Vec::with_capacity(fa.len());
            for ((ka, va), (_, vb)) in fa.iter().zip(fb) {
                fs.push((ka.clone(), ite_s(c, va, vb)?));
            }
            Ok(Sym::Struct { fields: fs })
        }
        (Sym::Enum { tag: ta, payloads: pa }, Sym::Enum { tag: tb, payloads: pb }) if pa.len() == pb.len() => {
            let mut ps = Vec::with_capacity(pa.len());
            for (ra, rb) in pa.iter().zip(pb) {
                let mut row = Vec::with_capacity(ra.len());
                for (va, vb) in ra.iter().zip(rb) {
                    row.push(ite_s(c, va, vb)?);
                }
                ps.push(row);
            }
            Ok(Sym::Enum {
                tag: if ta == tb { ta.clone() } else { format!("(ite {c} {ta} {tb})") },
                payloads: ps,
            })
        }
        _ => Err(()),
    }
}

fn set_field_path(cur: Sym, target: &AssignTarget, val: Sym) -> Result<Sym, ()> {
    match target {
        AssignTarget::Var(_) => Ok(val),
        AssignTarget::Field { base, name } => {
            let parent = get_field_path(&cur, base)?;
            let Sym::Struct { mut fields } = parent else {
                return Err(());
            };
            let slot = fields.iter_mut().find(|(k, _)| k == name).ok_or(())?;
            slot.1 = val;
            set_field_path(cur, base, Sym::Struct { fields })
        }
        AssignTarget::Index { .. } => Err(()),
    }
}

fn get_field_path(cur: &Sym, target: &AssignTarget) -> Result<Sym, ()> {
    match target {
        AssignTarget::Var(_) => Ok(cur.clone()),
        AssignTarget::Field { base, name } => match get_field_path(cur, base)? {
            Sym::Struct { fields } => fields
                .into_iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v)
                .ok_or(()),
            _ => Err(()),
        },
        AssignTarget::Index { .. } => Err(()),
    }
}
