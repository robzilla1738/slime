//! Concrete evaluator, ladder rungs 1-3 (`Example`, `Random`, `BoundedExhaustive`),
//! deterministic counterexample minimizer, replay confirmation, and runnable `.slime` test emitter.

use std::collections::BTreeMap;

use crate::ir::{
    AssignTarget, VBinOp, VExpr, VExprKind, VFunction, VPattern, VProgram, VStmt, VUnaryOp,
};
use crate::types::{FailureKind, PointerBits, Ty, Value};

/// Failure produced while concretely evaluating a function or contract.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvalFailure {
    /// Failure category.
    pub kind: FailureKind,
    /// Diagnostic message.
    pub detail: String,
}

/// Outcome of evaluating a function on one concrete argument tuple.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EvalOutcome {
    /// Input failed a `requires` precondition (excluded from testing).
    PreconditionSkipped,
    /// Execution succeeded and every `ensures` clause returned `true`.
    Passed(Value),
    /// A trap, contract failure, or an exhausted evaluator step limit.
    Failed(EvalFailure),
}

fn contract_failure(clause: &str, failure: EvalFailure) -> EvalOutcome {
    if failure.kind == FailureKind::StepLimitExceeded {
        return EvalOutcome::Failed(failure);
    }
    EvalOutcome::Failed(EvalFailure {
        kind: FailureKind::ContractTrap,
        detail: format!("{clause} trapped: {}", failure.detail),
    })
}

/// Evaluates `program.target` on `args` with exact fixed-width overflow/trap semantics.
pub fn eval_call(program: &VProgram, args: &[Value], max_steps: usize) -> EvalOutcome {
    evaluate(program, args, max_steps, None)
}

// Only symbolic replay may observe a length without concrete storage.
// Capture operands at the first trapping instruction, after checking requires.
#[derive(Default)]
struct SymbolicTrace {
    operation: Option<(Value, VBinOp, Value)>,
}

fn evaluate(
    program: &VProgram,
    args: &[Value],
    max_steps: usize,
    trace: Option<&mut SymbolicTrace>,
) -> EvalOutcome {
    let f = &program.target;
    if args.len() != f.params.len() {
        return EvalOutcome::Failed(EvalFailure {
            kind: FailureKind::InternalSoundnessMismatch,
            detail: format!("arity mismatch: expected {}, got {}", f.params.len(), args.len()),
        });
    }

    let mut env = BTreeMap::new();
    for (p, v) in f.params.iter().zip(args) {
        env.insert(p.name.clone(), v.clone());
    }
    let old_env = env.clone();

    let mut ev = Evaluator {
        prog: program,
        old_env: &old_env,
        steps: 0,
        max_steps,
        trace,
    };

    // 1. Check `requires` before entering the body.
    for req in &f.contract.requires {
        match ev.eval_expr(req, &mut env) {
            Ok(Value::Bool(true)) => {}
            Ok(Value::Bool(false)) => return EvalOutcome::PreconditionSkipped,
            Ok(_) => {
                return EvalOutcome::Failed(EvalFailure {
                    kind: FailureKind::ContractTrap,
                    detail: "requires clause did not evaluate to bool".to_owned(),
                });
            }
            Err(Flow::Trap(fail)) => return contract_failure("requires", fail),
            Err(_) => {
                return EvalOutcome::Failed(EvalFailure {
                    kind: FailureKind::ContractTrap,
                    detail: "unexpected control flow in requires".to_owned(),
                });
            }
        }
    }

    // 2. Execute body.
    let ret_val = match ev.exec_body(&f.body, f.tail.as_ref(), &mut env) {
        Ok(v) => v,
        Err(Flow::Return(v)) => v,
        Err(Flow::Trap(fail)) => return EvalOutcome::Failed(fail),
        Err(Flow::Break) | Err(Flow::Continue) => {
            return EvalOutcome::Failed(EvalFailure {
                kind: FailureKind::AssertionFailed,
                detail: "break/continue outside loop".to_owned(),
            });
        }
    };

    // 3. Evaluate `ensures` postconditions against post-state `env`, `old_env`, and return value.
    for (idx, ens) in f.contract.ensures.iter().enumerate() {
        let binder = f
            .contract
            .ensures_binders
            .get(idx)
            .unwrap_or(&f.contract.ensures_binder);
        let mut post_env = env.clone();
        post_env.insert(binder.clone(), ret_val.clone());
        match ev.eval_expr(ens, &mut post_env) {
            Ok(Value::Bool(true)) => {}
            Ok(Value::Bool(false)) => {
                return EvalOutcome::Failed(EvalFailure {
                    kind: FailureKind::PostconditionViolated,
                    detail: format!(
                        "ensures failed for return value {}",
                        ret_val.display_short()
                    ),
                });
            }
            Ok(_) => {
                return EvalOutcome::Failed(EvalFailure {
                    kind: FailureKind::ContractTrap,
                    detail: "ensures clause did not evaluate to bool".to_owned(),
                });
            }
            Err(Flow::Trap(fail)) => return contract_failure("ensures", fail),
            Err(_) => {
                return EvalOutcome::Failed(EvalFailure {
                    kind: FailureKind::ContractTrap,
                    detail: "unexpected control flow in ensures".to_owned(),
                });
            }
        }
    }

    EvalOutcome::Passed(ret_val)
}

enum Flow {
    Return(Value),
    Break,
    Continue,
    Trap(EvalFailure),
}

struct Evaluator<'a> {
    prog: &'a VProgram,
    old_env: &'a BTreeMap<String, Value>,
    trace: Option<&'a mut SymbolicTrace>,
    steps: usize,
    max_steps: usize,
}

impl<'a> Evaluator<'a> {
    fn tick(&mut self) -> Result<(), Flow> {
        self.steps += 1;
        if self.steps > self.max_steps {
            return Err(Flow::Trap(EvalFailure {
                kind: FailureKind::StepLimitExceeded,
                detail: format!("exceeded {} evaluation steps", self.max_steps),
            }));
        }
        Ok(())
    }

    fn exec_body(
        &mut self,
        stmts: &[VStmt],
        tail: Option<&VExpr>,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<Value, Flow> {
        for s in stmts {
            self.exec_stmt(s, env)?;
        }
        match tail {
            Some(t) => self.eval_expr(t, env),
            None => Ok(Value::Unit),
        }
    }

    fn exec_scoped(
        &mut self,
        stmts: &[VStmt],
        env: &mut BTreeMap<String, Value>,
    ) -> Result<(), Flow> {
        let mut shadowed: BTreeMap<String, Option<Value>> = BTreeMap::new();
        let res = (|| -> Result<(), Flow> {
            for s in stmts {
                if let VStmt::Let { name, .. } = s {
                    shadowed
                        .entry(name.clone())
                        .or_insert_with(|| env.get(name).cloned());
                }
                self.exec_stmt(s, env)?;
            }
            Ok(())
        })();
        for (k, prev) in shadowed {
            match prev {
                Some(v) => {
                    env.insert(k, v);
                }
                None => {
                    env.remove(&k);
                }
            }
        }
        res
    }

    fn exec_stmt(&mut self, stmt: &VStmt, env: &mut BTreeMap<String, Value>) -> Result<(), Flow> {
        self.tick()?;
        match stmt {
            VStmt::Let { name, init, .. } => {
                let v = self.eval_expr(init, env)?;
                env.insert(name.clone(), v);
                Ok(())
            }
            VStmt::Assign { target, value } => {
                if let (
                    AssignTarget::Var(name),
                    VExprKind::VecPush { base, value: elem_expr },
                ) = (target, &value.kind)
                {
                    if matches!(&base.kind, VExprKind::Var(bname) if bname == name) {
                        let ev = self.eval_expr(elem_expr, env)?;
                        if let Some(Value::Slice(items)) = env.get_mut(name) {
                            items.push(ev);
                            return Ok(());
                        }
                    }
                }
                let v = self.eval_expr(value, env)?;
                self.assign_target(target, v, env)
            }
            VStmt::If {
                cond,
                then_body,
                else_body,
            } => {
                let cv = self.eval_expr(cond, env)?.as_bool().ok_or_else(|| {
                    Flow::Trap(EvalFailure {
                        kind: FailureKind::ContractTrap,
                        detail: "if condition is not bool".to_owned(),
                    })
                })?;
                let branch = if cv { then_body } else { else_body };
                self.exec_scoped(branch, env)
            }
            VStmt::While { cond, body, .. } => loop {
                self.tick()?;
                let cv = self.eval_expr(cond, env)?.as_bool().ok_or_else(|| {
                    Flow::Trap(EvalFailure {
                        kind: FailureKind::ContractTrap,
                        detail: "while condition is not bool".to_owned(),
                    })
                })?;
                if !cv {
                    break Ok(());
                }
                let mut shadowed: BTreeMap<String, Option<Value>> = BTreeMap::new();
                let mut broke = false;
                let mut flow_err = None;
                for s in body {
                    if let VStmt::Let { name, .. } = s {
                        shadowed
                            .entry(name.clone())
                            .or_insert_with(|| env.get(name).cloned());
                    }
                    match self.exec_stmt(s, env) {
                        Ok(()) => {}
                        Err(Flow::Break) => {
                            broke = true;
                            break;
                        }
                        Err(Flow::Continue) => break,
                        Err(other) => {
                            flow_err = Some(other);
                            break;
                        }
                    }
                }
                for (k, prev) in shadowed {
                    match prev {
                        Some(v) => {
                            env.insert(k, v);
                        }
                        None => {
                            env.remove(&k);
                        }
                    }
                }
                if let Some(other) = flow_err {
                    return Err(other);
                }
                if broke {
                    break Ok(());
                }
            },
            VStmt::ForRange {
                var,
                start,
                end,
                inclusive,
                body,
                ..
            } => {
                let start_v = self.eval_expr(start, env)?;
                let end_v = self.eval_expr(end, env)?;
                let (Value::Int { signed, bits, val: mut cur, is_size }, Value::Int { val: lim, .. }) =
                    (start_v, end_v)
                else {
                    return Err(Flow::Trap(EvalFailure {
                        kind: FailureKind::ContractTrap,
                        detail: "for-range bounds must be integers".to_owned(),
                    }));
                };
                let saved_var = env.get(var).cloned();
                let loop_res = (|| -> Result<(), Flow> {
                    while if *inclusive { cur <= lim } else { cur < lim } {
                        self.tick()?;
                        if let Some(iv) = Value::int(signed, bits, cur, is_size) {
                            env.insert(var.clone(), iv);
                        }
                        let mut shadowed: BTreeMap<String, Option<Value>> = BTreeMap::new();
                        let mut broke = false;
                        let mut flow_err = None;
                        for s in body {
                            if let VStmt::Let { name, .. } = s {
                                shadowed
                                    .entry(name.clone())
                                    .or_insert_with(|| env.get(name).cloned());
                            }
                            match self.exec_stmt(s, env) {
                                Ok(()) => {}
                                Err(Flow::Break) => {
                                    broke = true;
                                    break;
                                }
                                Err(Flow::Continue) => break,
                                Err(other) => {
                                    flow_err = Some(other);
                                    break;
                                }
                            }
                        }
                        for (k, prev) in shadowed {
                            match prev {
                                Some(v) => {
                                    env.insert(k, v);
                                }
                                None => {
                                    env.remove(&k);
                                }
                            }
                        }
                        if let Some(other) = flow_err {
                            return Err(other);
                        }
                        if broke || (*inclusive && cur == lim) {
                            break;
                        }
                        cur += 1;
                    }
                    Ok(())
                })();
                match saved_var {
                    Some(v) => {
                        env.insert(var.clone(), v);
                    }
                    None => {
                        env.remove(var);
                    }
                }
                loop_res
            }
            VStmt::Return(opt) => {
                let v = match opt {
                    Some(e) => self.eval_expr(e, env)?,
                    None => Value::Unit,
                };
                Err(Flow::Return(v))
            }
            VStmt::Assert(cond) => {
                let b = self.eval_expr(cond, env)?.as_bool().unwrap_or(false);
                if !b {
                    return Err(Flow::Trap(EvalFailure {
                        kind: FailureKind::AssertionFailed,
                        detail: "assert evaluated to false".to_owned(),
                    }));
                }
                Ok(())
            }
            VStmt::Break => Err(Flow::Break),
            VStmt::Continue => Err(Flow::Continue),
            VStmt::Expr(e) => {
                let _ = self.eval_expr(e, env)?;
                Ok(())
            }
        }
    }

    fn assign_target(
        &mut self,
        target: &AssignTarget,
        val: Value,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<(), Flow> {
        match target {
            AssignTarget::Var(name) => {
                env.insert(name.clone(), val);
                Ok(())
            }
            AssignTarget::Field { base, name } => {
                let cur = self.read_target(base, env)?;
                let updated = set_field(cur, name, val)?;
                self.assign_target(base, updated, env)
            }
            AssignTarget::Index { base, index } => {
                let idx_v = self.eval_expr(index, env)?;
                let cur = self.read_target(base, env)?;
                let updated = set_index(cur, &idx_v, val)?;
                self.assign_target(base, updated, env)
            }
        }
    }

    fn read_target(
        &mut self,
        target: &AssignTarget,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<Value, Flow> {
        match target {
            AssignTarget::Var(name) => env.get(name).cloned().ok_or_else(|| {
                Flow::Trap(EvalFailure {
                    kind: FailureKind::InternalSoundnessMismatch,
                    detail: format!("missing variable `{name}`"),
                })
            }),
            AssignTarget::Field { base, name } => {
                let bv = self.read_target(base, env)?;
                get_field(&bv, name)
            }
            AssignTarget::Index { base, index } => {
                let bv = self.read_target(base, env)?;
                let iv = self.eval_expr(index, env)?;
                get_index(&bv, &iv)
            }
        }
    }

    fn eval_expr(&mut self, expr: &VExpr, env: &mut BTreeMap<String, Value>) -> Result<Value, Flow> {
        self.tick()?;
        match &expr.kind {
            VExprKind::Lit(v) => Ok(v.clone()),
            VExprKind::Var(name) => env.get(name).cloned().ok_or_else(|| {
                Flow::Trap(EvalFailure {
                    kind: FailureKind::InternalSoundnessMismatch,
                    detail: format!("unbound variable `{name}`"),
                })
            }),
            VExprKind::Old(inner) => {
                let mut old_copy = self.old_env.clone();
                self.eval_expr(inner, &mut old_copy)
            }
            VExprKind::Binary { op, lhs, rhs } => {
                if *op == VBinOp::And {
                    let lv = self.eval_expr(lhs, env)?.as_bool().unwrap_or(false);
                    if !lv {
                        return Ok(Value::Bool(false));
                    }
                    return self.eval_expr(rhs, env);
                }
                if *op == VBinOp::Or {
                    let lv = self.eval_expr(lhs, env)?.as_bool().unwrap_or(false);
                    if lv {
                        return Ok(Value::Bool(true));
                    }
                    return self.eval_expr(rhs, env);
                }
                if *op == VBinOp::Implies {
                    let lv = self.eval_expr(lhs, env)?.as_bool().unwrap_or(false);
                    if !lv {
                        return Ok(Value::Bool(true));
                    }
                    return self.eval_expr(rhs, env);
                }
                let lv = self.eval_expr(lhs, env)?;
                let rv = self.eval_expr(rhs, env)?;
                if self.trace.is_some() && (value_has_symbolic(&lv) || value_has_symbolic(&rv)) {
                    return Err(Flow::Trap(EvalFailure {
                        kind: FailureKind::ContractTrap,
                        detail: "cannot compare unknown slice contents".to_owned(),
                    }));
                }
                let result = eval_binary(*op, &lv, &rv);
                if let (Err(Flow::Trap(_)), Some(trace)) = (&result, &mut self.trace) {
                    trace.operation = Some((lv, *op, rv));
                }
                result
            }
            VExprKind::Unary { op, expr: inner } => {
                let v = self.eval_expr(inner, env)?;
                eval_unary(*op, &v)
            }
            VExprKind::Cast {
                expr: inner,
                to_ty,
                to_is_size,
            } => {
                let v = self.eval_expr(inner, env)?;
                eval_cast(&v, to_ty, *to_is_size)
            }
            VExprKind::Field { base, name } => {
                let bv = self.eval_expr(base, env)?;
                get_field(&bv, name)
            }
            VExprKind::FieldSet { base, name, value } => {
                let bv = self.eval_expr(base, env)?;
                let vv = self.eval_expr(value, env)?;
                set_field(bv, name, vv)
            }
            VExprKind::Index { base, index } => {
                let iv = self.eval_expr(index, env)?;
                if let VExprKind::Var(name) = &base.kind {
                    let Some(bv) = env.get(name) else {
                        return Err(Flow::Trap(EvalFailure {
                            kind: FailureKind::InternalSoundnessMismatch,
                            detail: format!("unbound variable `{name}`"),
                        }));
                    };
                    return get_index(bv, &iv);
                }
                let bv = self.eval_expr(base, env)?;
                get_index(&bv, &iv)
            }
            VExprKind::IndexSet { base, index, value } => {
                let bv = self.eval_expr(base, env)?;
                let iv = self.eval_expr(index, env)?;
                let vv = self.eval_expr(value, env)?;
                set_index(bv, &iv, vv)
            }
            VExprKind::Len(base) | VExprKind::IsEmpty(base) => {
                let computed;
                let slice = if let VExprKind::Var(name) = &base.kind {
                    env.get(name)
                } else {
                    computed = self.eval_expr(base, env)?;
                    Some(&computed)
                };
                let bits = self.prog.ptr_bits.bits();
                let len = match slice {
                    Some(Value::Slice(items)) => items.len() as u128,
                    Some(Value::SymbolicSlice { len, .. })
                        if self.trace.is_some() && *len < (1u128 << bits) => *len,
                    _ => return Err(Flow::Trap(EvalFailure {
                        kind: FailureKind::ContractTrap,
                        detail: "invalid slice length".to_owned(),
                    })),
                };
                if matches!(expr.kind, VExprKind::IsEmpty(_)) {
                    return Ok(Value::Bool(len == 0));
                }
                Ok(Value::Int {
                    signed: false,
                    bits,
                    val: len as i128,
                    is_size: true,
                })
            }
            VExprKind::Sum(base) => {
                let Value::Slice(items) = self.eval_expr(base, env)? else {
                    return Err(Flow::Trap(EvalFailure {
                        kind: FailureKind::ContractTrap,
                        detail: "sum() on non-slice".to_owned(),
                    }));
                };
                let (signed, bits) = match &expr.ty {
                    Ty::Int { signed, bits } => (*signed, *bits),
                    _ => (false, 64),
                };
                let mut acc: i128 = 0;
                for it in items {
                    let v = it.as_i128().unwrap_or(0);
                    acc = acc.checked_add(v).ok_or_else(|| {
                        Flow::Trap(EvalFailure {
                            kind: FailureKind::Overflow,
                            detail: "sum overflow".to_owned(),
                        })
                    })?;
                }
                Value::int(signed, bits, acc, false).ok_or_else(|| {
                    Flow::Trap(EvalFailure {
                        kind: FailureKind::Overflow,
                        detail: format!("sum {acc} exceeds target integer range"),
                    })
                })
            }
            VExprKind::OptionSome(inner) => Ok(Value::Option(Some(Box::new(self.eval_expr(inner, env)?)))),
            VExprKind::OptionNone => Ok(Value::Option(None)),
            VExprKind::ResultOk(inner) => Ok(Value::Result(Ok(Box::new(self.eval_expr(inner, env)?)))),
            VExprKind::ResultErr(inner) => Ok(Value::Result(Err(Box::new(self.eval_expr(inner, env)?)))),
            VExprKind::IsSome(inner) => match self.eval_expr(inner, env)? {
                Value::Option(o) => Ok(Value::Bool(o.is_some())),
                _ => Ok(Value::Bool(false)),
            },
            VExprKind::IsNone(inner) => match self.eval_expr(inner, env)? {
                Value::Option(o) => Ok(Value::Bool(o.is_none())),
                _ => Ok(Value::Bool(false)),
            },
            VExprKind::IsOk(inner) => match self.eval_expr(inner, env)? {
                Value::Result(r) => Ok(Value::Bool(r.is_ok())),
                _ => Ok(Value::Bool(false)),
            },
            VExprKind::IsErr(inner) => match self.eval_expr(inner, env)? {
                Value::Result(r) => Ok(Value::Bool(r.is_err())),
                _ => Ok(Value::Bool(false)),
            },
            VExprKind::Unwrap(inner) => match self.eval_expr(inner, env)? {
                Value::Option(Some(v)) | Value::Result(Ok(v)) => Ok(*v),
                _ => Err(Flow::Trap(EvalFailure {
                    kind: FailureKind::UnwrapFailed,
                    detail: "unwrap on None/Err".to_owned(),
                })),
            },
            VExprKind::StructLit { name, fields } => {
                let mut out = Vec::with_capacity(fields.len());
                for (k, e) in fields {
                    out.push((k.clone(), self.eval_expr(e, env)?));
                }
                Ok(Value::Struct {
                    name: name.clone(),
                    fields: out,
                })
            }
            VExprKind::TupleLit(es) => {
                let mut out = Vec::with_capacity(es.len());
                for e in es {
                    out.push(self.eval_expr(e, env)?);
                }
                Ok(Value::Tuple(out))
            }
            VExprKind::SliceLit(es) => {
                let mut out = Vec::with_capacity(es.len());
                for e in es {
                    out.push(self.eval_expr(e, env)?);
                }
                Ok(Value::Slice(out))
            }
            VExprKind::VecNew => Ok(Value::Slice(Vec::new())),
            VExprKind::VecPush { base, value } => {
                let Value::Slice(mut items) = self.eval_expr(base, env)? else {
                    return Err(Flow::Trap(EvalFailure {
                        kind: FailureKind::ContractTrap,
                        detail: "push() on non-slice".to_owned(),
                    }));
                };
                items.push(self.eval_expr(value, env)?);
                Ok(Value::Slice(items))
            }
            VExprKind::ProbeDist0 { slots, pos, target } => {
                let Value::Slice(items) = self.eval_expr(slots, env)? else {
                    return Err(Flow::Trap(EvalFailure {
                        kind: FailureKind::ContractTrap,
                        detail: "probe_dist0() on non-slice".to_owned(),
                    }));
                };
                let len = items.len();
                let pos_v = self.eval_expr(pos, env)?.as_i128().unwrap_or(-1);
                let tgt = self.eval_expr(target, env)?.as_i128().unwrap_or(-1);
                if len == 0 || pos_v < 0 || (pos_v as usize) >= len {
                    return Err(Flow::Trap(EvalFailure {
                        kind: FailureKind::ContractTrap,
                        detail: "probe_dist0() start out of range".to_owned(),
                    }));
                }
                for k in 0..len {
                    let idx = ((pos_v as usize) + k) % len;
                    let f0 = match &items[idx] {
                        Value::Tuple(ts) => ts.first().and_then(Value::as_i128),
                        other => other.as_i128(),
                    };
                    if f0 == Some(tgt) {
                        return Ok(Value::Int {
                            signed: false,
                            bits: self.prog.ptr_bits.bits(),
                            val: k as i128,
                            is_size: true,
                        });
                    }
                }
                Err(Flow::Trap(EvalFailure {
                    kind: FailureKind::ContractTrap,
                    detail: "probe_dist0() target absent".to_owned(),
                }))
            }
            VExprKind::EnumLit {
                name,
                variant,
                payload,
            } => {
                let mut out = Vec::with_capacity(payload.len());
                for e in payload {
                    out.push(self.eval_expr(e, env)?);
                }
                Ok(Value::Enum {
                    name: name.clone(),
                    variant: variant.clone(),
                    payload: out,
                })
            }
            VExprKind::If {
                cond,
                then_expr,
                else_expr,
            } => {
                let cv = self.eval_expr(cond, env)?.as_bool().unwrap_or(false);
                if cv {
                    self.eval_expr(then_expr, env)
                } else {
                    self.eval_expr(else_expr, env)
                }
            }
            VExprKind::Match { scrutinee, arms } => {
                let sv = self.eval_expr(scrutinee, env)?;
                for arm in arms {
                    let mut aenv = env.clone();
                    if match_pattern(&arm.pattern, &sv, &mut aenv) {
                        if let Some(g) = &arm.guard {
                            if !self.eval_expr(g, &mut aenv)?.as_bool().unwrap_or(false) {
                                continue;
                            }
                        }
                        return self.eval_expr(&arm.body, &mut aenv);
                    }
                }
                Err(Flow::Trap(EvalFailure {
                    kind: FailureKind::AssertionFailed,
                    detail: "non-exhaustive match".to_owned(),
                }))
            }
            VExprKind::Call { name, args } => {
                let Some(callee) = self.prog.helpers.get(name) else {
                    return Err(Flow::Trap(EvalFailure {
                        kind: FailureKind::InternalSoundnessMismatch,
                        detail: format!("missing helper `{name}`"),
                    }));
                };
                let mut cenv = BTreeMap::new();
                for (p, a) in callee.params.iter().zip(args) {
                    cenv.insert(p.name.clone(), self.eval_expr(a, env)?);
                }
                match self.exec_body(&callee.body, callee.tail.as_ref(), &mut cenv) {
                    Ok(v) | Err(Flow::Return(v)) => Ok(v),
                    Err(Flow::Trap(t)) => Err(Flow::Trap(t)),
                    Err(_) => Err(Flow::Trap(EvalFailure {
                        kind: FailureKind::AssertionFailed,
                        detail: "unexpected break/continue in helper".to_owned(),
                    })),
                }
            }
            VExprKind::Forall { var, lo, hi, body } => {
                let lo_v = self.eval_expr(lo, env)?.as_i128().unwrap_or(0);
                let hi_v = self.eval_expr(hi, env)?.as_i128().unwrap_or(0);
                let saved = env.get(var).cloned();
                let mut res = Ok(Value::Bool(true));
                for i in lo_v..hi_v {
                    env.insert(
                        var.clone(),
                        Value::Int {
                            signed: false,
                            bits: self.prog.ptr_bits.bits(),
                            val: i,
                            is_size: true,
                        },
                    );
                    match self.eval_expr(body, env) {
                        Ok(v) if v.as_bool().unwrap_or(false) => {}
                        Ok(_) => {
                            res = Ok(Value::Bool(false));
                            break;
                        }
                        Err(e) => {
                            res = Err(e);
                            break;
                        }
                    }
                }
                match saved {
                    Some(v) => {
                        env.insert(var.clone(), v);
                    }
                    None => {
                        env.remove(var);
                    }
                }
                res
            }
            VExprKind::Exists { var, lo, hi, body } => {
                let lo_v = self.eval_expr(lo, env)?.as_i128().unwrap_or(0);
                let hi_v = self.eval_expr(hi, env)?.as_i128().unwrap_or(0);
                let saved = env.get(var).cloned();
                let mut res = Ok(Value::Bool(false));
                for i in lo_v..hi_v {
                    env.insert(
                        var.clone(),
                        Value::Int {
                            signed: false,
                            bits: self.prog.ptr_bits.bits(),
                            val: i,
                            is_size: true,
                        },
                    );
                    match self.eval_expr(body, env) {
                        Ok(v) if v.as_bool().unwrap_or(false) => {
                            res = Ok(Value::Bool(true));
                            break;
                        }
                        Ok(_) => {}
                        Err(e) => {
                            res = Err(e);
                            break;
                        }
                    }
                }
                match saved {
                    Some(v) => {
                        env.insert(var.clone(), v);
                    }
                    None => {
                        env.remove(var);
                    }
                }
                res
            }
            VExprKind::Sorted(slice) => {
                let Value::Slice(items) = self.eval_expr(slice, env)? else {
                    return Ok(Value::Bool(false));
                };
                for w in items.windows(2) {
                    if let (Some(a), Some(b)) = (w[0].as_i128(), w[1].as_i128()) {
                        if a > b {
                            return Ok(Value::Bool(false));
                        }
                    }
                }
                Ok(Value::Bool(true))
            }
            VExprKind::AllDigits { bytes, start, end } => {
                let Value::Slice(items) = self.eval_expr(bytes, env)? else {
                    return Ok(Value::Bool(false));
                };
                let st = self.eval_expr(start, env)?.as_i128().unwrap_or(0).max(0) as usize;
                let en = self.eval_expr(end, env)?.as_i128().unwrap_or(0).max(0) as usize;
                if en > items.len() || st > en {
                    return Ok(Value::Bool(false));
                }
                for b in &items[st..en] {
                    let v = b.as_i128().unwrap_or(-1);
                    if !(48..=57).contains(&v) {
                        return Ok(Value::Bool(false));
                    }
                }
                Ok(Value::Bool(true))
            }
            VExprKind::DecFitsU64 { bytes, start, end } => {
                let Some(val) = self.eval_dec_u128(bytes, start, end, env)? else {
                    return Ok(Value::Bool(false));
                };
                Ok(Value::Bool(val <= u64::MAX as u128))
            }
            VExprKind::DecEq {
                bytes,
                start,
                end,
                target,
            } => {
                let Some(val) = self.eval_dec_u128(bytes, start, end, env)? else {
                    return Ok(Value::Bool(false));
                };
                let tgt = self.eval_expr(target, env)?.as_i128().unwrap_or(-1);
                Ok(Value::Bool(tgt >= 0 && val == tgt as u128))
            }
            VExprKind::DecCmp {
                op,
                bytes,
                start,
                end,
                target,
            } => {
                let Some(val) = self.eval_dec_u128(bytes, start, end, env)? else {
                    return Ok(Value::Bool(false));
                };
                let tgt = self.eval_expr(target, env)?.as_i128().unwrap_or(-1);
                if tgt < 0 {
                    return Ok(Value::Bool(false));
                }
                let t = tgt as u128;
                Ok(Value::Bool(match op {
                    VBinOp::Lt => val < t,
                    VBinOp::Le => val <= t,
                    VBinOp::Gt => val > t,
                    VBinOp::Ge => val >= t,
                    VBinOp::Eq => val == t,
                    _ => false,
                }))
            }
            VExprKind::Block { stmts, tail } => {
                let mut local = env.clone();
                self.exec_body(stmts, tail.as_deref(), &mut local)
            }
        }
    }

    fn eval_dec_u128(
        &mut self,
        bytes: &VExpr,
        start: &VExpr,
        end: &VExpr,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<Option<u128>, Flow> {
        let Value::Slice(items) = self.eval_expr(bytes, env)? else {
            return Ok(None);
        };
        let st = self.eval_expr(start, env)?.as_i128().unwrap_or(0).max(0) as usize;
        let en = self.eval_expr(end, env)?.as_i128().unwrap_or(0).max(0) as usize;
        if st > en || en > items.len() {
            return Ok(None);
        }
        let mut acc: u128 = 0;
        let mut overflowed = false;
        for b in &items[st..en] {
            let v = b.as_i128().unwrap_or(-1);
            if !(48..=57).contains(&v) {
                return Ok(None);
            }
            let d = (v - 48) as u128;
            if let Some(next) = acc.checked_mul(10).and_then(|x| x.checked_add(d)) {
                acc = next;
            } else {
                overflowed = true;
            }
        }
        if overflowed {
            // Saturate strictly above u64::MAX so DecFitsU64 / DecCmp(<=, u64::MAX) remain exact.
            Ok(Some((u64::MAX as u128) + 1))
        } else {
            Ok(Some(acc))
        }
    }
}

fn eval_binary(op: VBinOp, lv: &Value, rv: &Value) -> Result<Value, Flow> {
    if op == VBinOp::Eq {
        return Ok(Value::Bool(values_eq(lv, rv)));
    }
    if op == VBinOp::Ne {
        return Ok(Value::Bool(!values_eq(lv, rv)));
    }
    let (
        Value::Int {
            signed,
            bits,
            val: a,
            is_size,
        },
        Value::Int { val: b, .. },
    ) = (lv, rv)
    else {
        return Err(Flow::Trap(EvalFailure {
            kind: FailureKind::ContractTrap,
            detail: "binary operator on non-integer values".to_owned(),
        }));
    };
    let signed = *signed;
    let bits = *bits;
    let is_size = *is_size;
    let a = *a;
    let b = *b;
    let ty = Ty::Int { signed, bits };
    let lo = ty.int_min().unwrap_or(0);
    let hi = ty.int_max().unwrap_or(0);

    let wrap_val = |x: i128| -> Value {
        let mask = if bits == 128 {
            u128::MAX
        } else {
            (1u128 << bits) - 1
        };
        let raw = (x as u128) & mask;
        let out = if signed {
            let sign_bit = 1u128 << (bits - 1);
            if (raw & sign_bit) != 0 {
                (raw as i128) - ((1u128 << bits) as i128)
            } else {
                raw as i128
            }
        } else {
            raw as i128
        };
        Value::Int {
            signed,
            bits,
            val: out,
            is_size,
        }
    };

    let checked = |res: Option<i128>, kind: FailureKind, msg: &str| -> Result<Value, Flow> {
        match res {
            Some(v) if v >= lo && v <= hi => Ok(Value::Int {
                signed,
                bits,
                val: v,
                is_size,
            }),
            _ => Err(Flow::Trap(EvalFailure {
                kind,
                detail: msg.to_owned(),
            })),
        }
    };

    match op {
        VBinOp::Add => checked(a.checked_add(b), FailureKind::Overflow, "integer addition overflow"),
        VBinOp::Sub => checked(a.checked_sub(b), FailureKind::Overflow, "integer subtraction overflow"),
        VBinOp::Mul => checked(a.checked_mul(b), FailureKind::Overflow, "integer multiplication overflow"),
        VBinOp::Div => {
            if b == 0 {
                return Err(Flow::Trap(EvalFailure {
                    kind: FailureKind::DivideByZero,
                    detail: "division by zero".to_owned(),
                }));
            }
            if signed && a == lo && b == -1 {
                return Err(Flow::Trap(EvalFailure {
                    kind: FailureKind::DivideByZero,
                    detail: "signed division MIN / -1 overflow".to_owned(),
                }));
            }
            checked(Some(a / b), FailureKind::Overflow, "division overflow")
        }
        VBinOp::Rem => {
            if b == 0 {
                return Err(Flow::Trap(EvalFailure {
                    kind: FailureKind::DivideByZero,
                    detail: "remainder by zero".to_owned(),
                }));
            }
            if signed && a == lo && b == -1 {
                return Err(Flow::Trap(EvalFailure {
                    kind: FailureKind::DivideByZero,
                    detail: "signed remainder MIN % -1 overflow".to_owned(),
                }));
            }
            checked(Some(a % b), FailureKind::Overflow, "remainder overflow")
        }
        VBinOp::WrappingAdd => Ok(wrap_val(a.wrapping_add(b))),
        VBinOp::WrappingSub => Ok(wrap_val(a.wrapping_sub(b))),
        VBinOp::WrappingMul => Ok(wrap_val(a.wrapping_mul(b))),
        VBinOp::SaturatingAdd => {
            let v = a.saturating_add(b).clamp(lo, hi);
            Ok(Value::Int {
                signed,
                bits,
                val: v,
                is_size,
            })
        }
        VBinOp::SaturatingSub => {
            let v = a.saturating_sub(b).clamp(lo, hi);
            Ok(Value::Int {
                signed,
                bits,
                val: v,
                is_size,
            })
        }
        VBinOp::BitAnd => Ok(wrap_val(a & b)),
        VBinOp::BitOr => Ok(wrap_val(a | b)),
        VBinOp::BitXor => Ok(wrap_val(a ^ b)),
        VBinOp::Shl => {
            if b < 0 || b >= bits as i128 {
                return Err(Flow::Trap(EvalFailure {
                    kind: FailureKind::ShiftOutOfRange,
                    detail: format!("shift left by {b} out of range for {bits}-bit int"),
                }));
            }
            Ok(wrap_val(a << (b as u32)))
        }
        VBinOp::Shr => {
            if b < 0 || b >= bits as i128 {
                return Err(Flow::Trap(EvalFailure {
                    kind: FailureKind::ShiftOutOfRange,
                    detail: format!("shift right by {b} out of range for {bits}-bit int"),
                }));
            }
            if signed {
                Ok(wrap_val(a >> (b as u32)))
            } else {
                Ok(wrap_val(((a as u128) >> (b as u32)) as i128))
            }
        }
        VBinOp::Lt => Ok(Value::Bool(a < b)),
        VBinOp::Le => Ok(Value::Bool(a <= b)),
        VBinOp::Gt => Ok(Value::Bool(a > b)),
        VBinOp::Ge => Ok(Value::Bool(a >= b)),
        VBinOp::Eq | VBinOp::Ne | VBinOp::And | VBinOp::Or | VBinOp::Implies => unreachable!(),
    }
}

fn eval_unary(op: VUnaryOp, v: &Value) -> Result<Value, Flow> {
    match (op, v) {
        (VUnaryOp::Not, Value::Bool(b)) => Ok(Value::Bool(!b)),
        (
            VUnaryOp::Neg,
            Value::Int {
                signed: true,
                bits,
                val,
                is_size,
            },
        ) => {
            let min = -(1i128 << (bits - 1));
            if *val == min {
                return Err(Flow::Trap(EvalFailure {
                    kind: FailureKind::Overflow,
                    detail: "signed negation overflow on MIN".to_owned(),
                }));
            }
            Ok(Value::Int {
                signed: true,
                bits: *bits,
                val: -*val,
                is_size: *is_size,
            })
        }
        (
            VUnaryOp::BitNot,
            Value::Int {
                signed,
                bits,
                val,
                is_size,
            },
        ) => {
            let mask = (1u128 << bits) - 1;
            let raw = (!(*val as u128)) & mask;
            let out = if *signed {
                let sign_bit = 1u128 << (bits - 1);
                if (raw & sign_bit) != 0 {
                    (raw as i128) - ((1u128 << bits) as i128)
                } else {
                    raw as i128
                }
            } else {
                raw as i128
            };
            Ok(Value::Int {
                signed: *signed,
                bits: *bits,
                val: out,
                is_size: *is_size,
            })
        }
        _ => Err(Flow::Trap(EvalFailure {
            kind: FailureKind::ContractTrap,
            detail: "unary operator type mismatch".to_owned(),
        })),
    }
}

fn eval_cast(v: &Value, to_ty: &Ty, to_is_size: bool) -> Result<Value, Flow> {
    let Value::Int { val, .. } = v else {
        return Err(Flow::Trap(EvalFailure {
            kind: FailureKind::CastOverflow,
            detail: "cast on non-integer value".to_owned(),
        }));
    };
    let Ty::Int { signed, bits } = *to_ty else {
        return Err(Flow::Trap(EvalFailure {
            kind: FailureKind::CastOverflow,
            detail: "cast to non-integer type".to_owned(),
        }));
    };
    Value::int(signed, bits, *val, to_is_size).ok_or_else(|| {
        Flow::Trap(EvalFailure {
            kind: FailureKind::CastOverflow,
            detail: format!("cast value {val} out of range for {}", to_ty.slime_name()),
        })
    })
}

fn get_field(base: &Value, name: &str) -> Result<Value, Flow> {
    match base {
        Value::Struct { fields, .. } => fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .ok_or_else(|| {
                Flow::Trap(EvalFailure {
                    kind: FailureKind::ContractTrap,
                    detail: format!("missing field `{name}`"),
                })
            }),
        Value::Tuple(elems) => {
            let idx = name.parse::<usize>().unwrap_or(usize::MAX);
            elems.get(idx).cloned().ok_or_else(|| {
                Flow::Trap(EvalFailure {
                    kind: FailureKind::IndexOutOfBounds,
                    detail: format!("tuple index `{name}` out of bounds"),
                })
            })
        }
        _ => Err(Flow::Trap(EvalFailure {
            kind: FailureKind::ContractTrap,
            detail: "field access on non-struct/tuple".to_owned(),
        })),
    }
}

fn set_field(base: Value, name: &str, val: Value) -> Result<Value, Flow> {
    match base {
        Value::Struct { name: sname, mut fields } => {
            if let Some((_, slot)) = fields.iter_mut().find(|(k, _)| k == name) {
                *slot = val;
                Ok(Value::Struct { name: sname, fields })
            } else {
                Err(Flow::Trap(EvalFailure {
                    kind: FailureKind::ContractTrap,
                    detail: format!("missing field `{name}`"),
                }))
            }
        }
        Value::Tuple(mut elems) => {
            let idx = name.parse::<usize>().unwrap_or(usize::MAX);
            if let Some(slot) = elems.get_mut(idx) {
                *slot = val;
                Ok(Value::Tuple(elems))
            } else {
                Err(Flow::Trap(EvalFailure {
                    kind: FailureKind::IndexOutOfBounds,
                    detail: format!("tuple index `{name}` out of bounds"),
                }))
            }
        }
        _ => Err(Flow::Trap(EvalFailure {
            kind: FailureKind::ContractTrap,
            detail: "field assignment on non-struct/tuple".to_owned(),
        })),
    }
}

fn get_index(base: &Value, idx: &Value) -> Result<Value, Flow> {
    let Value::Slice(items) = base else {
        return Err(Flow::Trap(EvalFailure {
            kind: FailureKind::IndexOutOfBounds,
            detail: "indexing non-slice".to_owned(),
        }));
    };
    let i = idx.as_i128().unwrap_or(-1);
    if i < 0 || (i as usize) >= items.len() {
        return Err(Flow::Trap(EvalFailure {
            kind: FailureKind::IndexOutOfBounds,
            detail: format!("index {i} out of bounds for length {}", items.len()),
        }));
    }
    Ok(items[i as usize].clone())
}

fn set_index(base: Value, idx: &Value, val: Value) -> Result<Value, Flow> {
    let Value::Slice(mut items) = base else {
        return Err(Flow::Trap(EvalFailure {
            kind: FailureKind::IndexOutOfBounds,
            detail: "index assign on non-slice".to_owned(),
        }));
    };
    let i = idx.as_i128().unwrap_or(-1);
    if i < 0 || (i as usize) >= items.len() {
        return Err(Flow::Trap(EvalFailure {
            kind: FailureKind::IndexOutOfBounds,
            detail: format!("index {i} out of bounds for length {}", items.len()),
        }));
    }
    items[i as usize] = val;
    Ok(Value::Slice(items))
}

fn values_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Int { val: x, .. }, Value::Int { val: y, .. }) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Unit, Value::Unit) => true,
        (Value::Slice(x), Value::Slice(y)) | (Value::Tuple(x), Value::Tuple(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| values_eq(p, q))
        }
        (Value::Option(x), Value::Option(y)) => match (x, y) {
            (None, None) => true,
            (Some(p), Some(q)) => values_eq(p, q),
            _ => false,
        },
        (Value::Result(x), Value::Result(y)) => match (x, y) {
            (Ok(p), Ok(q)) | (Err(p), Err(q)) => values_eq(p, q),
            _ => false,
        },
        (
            Value::Struct {
                name: nx,
                fields: fx,
            },
            Value::Struct {
                name: ny,
                fields: fy,
            },
        ) => nx == ny && fx.len() == fy.len() && fx.iter().zip(fy).all(|((kx, vx), (ky, vy))| kx == ky && values_eq(vx, vy)),
        (
            Value::Enum {
                name: nx,
                variant: vx,
                payload: px,
            },
            Value::Enum {
                name: ny,
                variant: vy,
                payload: py,
            },
        ) => nx == ny && vx == vy && px.len() == py.len() && px.iter().zip(py).all(|(p, q)| values_eq(p, q)),
        _ => false,
    }
}

fn match_pattern(pat: &VPattern, val: &Value, env: &mut BTreeMap<String, Value>) -> bool {
    match (pat, val) {
        (VPattern::Wildcard, _) => true,
        (VPattern::Bind(name), _) => {
            env.insert(name.clone(), val.clone());
            true
        }
        (VPattern::Lit(lit), _) => values_eq(lit, val),
        (VPattern::OptionNone, Value::Option(None)) => true,
        (VPattern::OptionSome(inner), Value::Option(Some(v))) => match_pattern(inner, v, env),
        (VPattern::ResultOk(inner), Value::Result(Ok(v))) => match_pattern(inner, v, env),
        (VPattern::ResultErr(inner), Value::Result(Err(v))) => match_pattern(inner, v, env),
        (
            VPattern::Enum {
                variant: pv,
                payload: pp,
                ..
            },
            Value::Enum {
                variant: vv,
                payload: vp,
                ..
            },
        ) => {
            pv == vv
                && pp.len() == vp.len()
                && pp.iter().zip(vp).all(|(p, v)| match_pattern(p, v, env))
        }
        (
            VPattern::Struct { fields: pf, .. },
            Value::Struct { fields: vf, .. },
        ) => pf.iter().all(|(k, p)| {
            vf.iter()
                .find(|(vk, _)| vk == k)
                .is_some_and(|(_, v)| match_pattern(p, v, env))
        }),
        (VPattern::Tuple(ps), Value::Tuple(vs)) => {
            ps.len() == vs.len() && ps.iter().zip(vs).all(|(p, v)| match_pattern(p, v, env))
        }
        _ => false,
    }
}

// ============================================================================
// Input generators for rungs 1-3 (`Example`, `Random`, `BoundedExhaustive`)
// ============================================================================

/// Generates deterministic canonical boundary example inputs (rung 1).
pub fn generate_examples(prog: &VProgram, max_examples: usize) -> Vec<Vec<Value>> {
    let f = &prog.target;
    if f.params.is_empty() {
        return vec![Vec::new()];
    }
    let mut out = Vec::new();
    let per_param: Vec<Vec<Value>> = f
        .params
        .iter()
        .map(|p| example_values_for_ty(prog, &p.ty, p.is_size))
        .collect();
    // Zip across boundary profiles first, then prepend single-axis variations.
    let max_len = per_param.iter().map(Vec::len).max().unwrap_or(0);
    for idx in 0..max_len {
        if out.len() >= max_examples {
            break;
        }
        out.push(
            per_param
                .iter()
                .map(|vs| vs[idx.min(vs.len().saturating_sub(1))].clone())
                .collect(),
        );
    }
    for (pidx, vals) in per_param.iter().enumerate() {
        for v in vals {
            if out.len() >= max_examples {
                return out;
            }
            let mut row: Vec<Value> = per_param.iter().map(|vs| vs[0].clone()).collect();
            row[pidx] = v.clone();
            if !out.contains(&row) {
                out.push(row);
            }
        }
    }
    out
}

fn example_values_for_ty(prog: &VProgram, ty: &Ty, is_size: bool) -> Vec<Value> {
    match ty {
        Ty::Unit => vec![Value::Unit],
        Ty::Bool => vec![Value::Bool(false), Value::Bool(true)],
        Ty::Int { signed, bits } => {
            let min = ty.int_min().unwrap_or(0);
            let max = ty.int_max().unwrap_or(0);
            let mut cands = vec![0, 1, 2, max, max.saturating_sub(1)];
            if *signed {
                cands.push(-1);
                cands.push(min);
                cands.push(min.saturating_add(1));
            }
            let mut out = Vec::new();
            for v in cands {
                if let Some(val) = Value::int(*signed, *bits, v, is_size) {
                    if !out.contains(&val) {
                        out.push(val);
                    }
                }
            }
            out
        }
        Ty::Slice(elem) => {
            let e0 = example_values_for_ty(prog, elem, false);
            let a = e0.first().cloned().unwrap_or(Value::Unit);
            let b = e0.get(1).cloned().unwrap_or_else(|| a.clone());
            let mut out = vec![
                Value::Slice(Vec::new()),
                Value::Slice(vec![a.clone()]),
                Value::Slice(vec![a.clone(), b.clone()]),
                Value::Slice(vec![b, a]),
            ];
            if matches!(**elem, Ty::Int { signed: false, bits: 8 }) {
                out.push(Value::Slice(b"0".iter().filter_map(|&c| Value::int(false, 8, c as i128, false)).collect()));
                out.push(Value::Slice(b"42".iter().filter_map(|&c| Value::int(false, 8, c as i128, false)).collect()));
                out.push(Value::Slice(b"18446744073709551615".iter().filter_map(|&c| Value::int(false, 8, c as i128, false)).collect()));
                out.push(Value::Slice(b"18446744073709551616".iter().filter_map(|&c| Value::int(false, 8, c as i128, false)).collect()));
            }
            out
        }
        Ty::Tuple(ts) => {
            let first: Vec<Value> = ts
                .iter()
                .map(|t| example_values_for_ty(prog, t, false).into_iter().next().unwrap_or(Value::Unit))
                .collect();
            vec![Value::Tuple(first)]
        }
        Ty::Option(inner) => {
            let mut out = vec![Value::Option(None)];
            if let Some(v) = example_values_for_ty(prog, inner, false).into_iter().next() {
                out.push(Value::Option(Some(Box::new(v))));
            }
            out
        }
        Ty::Result(ok, err) => {
            let mut out = Vec::new();
            if let Some(v) = example_values_for_ty(prog, ok, false).into_iter().next() {
                out.push(Value::Result(Ok(Box::new(v))));
            }
            if let Some(v) = example_values_for_ty(prog, err, false).into_iter().next() {
                out.push(Value::Result(Err(Box::new(v))));
            }
            out
        }
        Ty::Struct(name) => {
            let Some(def) = prog.structs.get(name) else {
                return Vec::new();
            };
            let fields = def
                .fields
                .iter()
                .map(|(k, ft)| {
                    (
                        k.clone(),
                        example_values_for_ty(prog, ft, false)
                            .into_iter()
                            .next()
                            .unwrap_or(Value::Unit),
                    )
                })
                .collect();
            vec![Value::Struct {
                name: name.clone(),
                fields,
            }]
        }
        Ty::Enum(name) => {
            let Some(def) = prog.enums.get(name) else {
                return Vec::new();
            };
            def.variants
                .iter()
                .map(|v| Value::Enum {
                    name: name.clone(),
                    variant: v.name.clone(),
                    payload: v
                        .payload
                        .iter()
                        .map(|t| {
                            example_values_for_ty(prog, t, false)
                                .into_iter()
                                .next()
                                .unwrap_or(Value::Unit)
                        })
                        .collect(),
                })
                .collect()
        }
    }
}

/// SplitMix64 deterministic PRNG for zero-dependency reproducible random testing (rung 2).
#[derive(Clone, Debug)]
pub struct Rng {
    state: u64,
}

impl Rng {
    /// Creates a seeded PRNG.
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Generates the next 64-bit pseudo-random word.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Generates one random typed value biased toward boundaries and ASCII digits for `u8` slices.
    pub fn next_value(&mut self, prog: &VProgram, ty: &Ty, is_size: bool, max_len: usize) -> Value {
        match ty {
            Ty::Unit => Value::Unit,
            Ty::Bool => Value::Bool((self.next_u64() & 1) != 0),
            Ty::Int { signed, bits } => {
                let min = ty.int_min().unwrap_or(0);
                let max = ty.int_max().unwrap_or(0);
                let pick = self.next_u64() % 10;
                let raw = match pick {
                    0 => 0,
                    1 => 1,
                    2 => max,
                    3 => max.saturating_sub(1),
                    4 if *signed => -1,
                    4 => 2,
                    5 if *signed => min,
                    6 => ((self.next_u64() % 32) as i128).clamp(min, max),
                    7 if *signed => -((self.next_u64() % 32) as i128).max(min),
                    _ => {
                        let mask = if *bits == 64 {
                            u64::MAX
                        } else {
                            (1u64 << bits) - 1
                        };
                        let r = self.next_u64() & mask;
                        if *signed {
                            let sb = 1u64 << (bits - 1);
                            if (r & sb) != 0 {
                                (r as i128) - (1i128 << bits)
                            } else {
                                r as i128
                            }
                        } else {
                            r as i128
                        }
                    }
                };
                Value::int(*signed, *bits, raw, is_size).unwrap_or(Value::Int {
                    signed: *signed,
                    bits: *bits,
                    val: 0,
                    is_size,
                })
            }
            Ty::Slice(elem) => {
                let len = (self.next_u64() as usize) % (max_len.saturating_add(1));
                let is_bytes = matches!(**elem, Ty::Int { signed: false, bits: 8 });
                let digit_mode = is_bytes && (self.next_u64() % 2 == 0);
                let mut items = Vec::with_capacity(len);
                for _ in 0..len {
                    if digit_mode {
                        let b = match self.next_u64() % 20 {
                            0 => b'/',
                            1 => b':',
                            2 => b'-',
                            3 => b' ',
                            4 => b'x',
                            _ => b'0' + (self.next_u64() % 10) as u8,
                        };
                        items.push(Value::Int {
                            signed: false,
                            bits: 8,
                            val: b as i128,
                            is_size: false,
                        });
                    } else {
                        items.push(self.next_value(prog, elem, false, max_len.min(4)));
                    }
                }
                Value::Slice(items)
            }
            Ty::Tuple(ts) => Value::Tuple(
                ts.iter()
                    .map(|t| self.next_value(prog, t, false, max_len))
                    .collect(),
            ),
            Ty::Option(inner) => {
                if self.next_u64() % 3 == 0 {
                    Value::Option(None)
                } else {
                    Value::Option(Some(Box::new(self.next_value(prog, inner, false, max_len))))
                }
            }
            Ty::Result(ok, err) => {
                if self.next_u64() % 2 == 0 {
                    Value::Result(Ok(Box::new(self.next_value(prog, ok, false, max_len))))
                } else {
                    Value::Result(Err(Box::new(self.next_value(prog, err, false, max_len))))
                }
            }
            Ty::Struct(name) => {
                let fields = prog
                    .structs
                    .get(name)
                    .map(|def| {
                        def.fields
                            .iter()
                            .map(|(k, ft)| (k.clone(), self.next_value(prog, ft, false, max_len)))
                            .collect()
                    })
                    .unwrap_or_default();
                Value::Struct {
                    name: name.clone(),
                    fields,
                }
            }
            Ty::Enum(name) => {
                if let Some(def) = prog.enums.get(name) {
                    if !def.variants.is_empty() {
                        let v = &def.variants[(self.next_u64() as usize) % def.variants.len()];
                        return Value::Enum {
                            name: name.clone(),
                            variant: v.name.clone(),
                            payload: v
                                .payload
                                .iter()
                                .map(|t| self.next_value(prog, t, false, max_len))
                                .collect(),
                        };
                    }
                }
                Value::Unit
            }
        }
    }
}

/// Enumerates all small inputs up to `bound` (and `max_cases`), returning `(inputs, full_domain)`.
pub fn enumerate_bounded(
    prog: &VProgram,
    bound: usize,
    max_cases: usize,
) -> (Vec<Vec<Value>>, bool) {
    let f = &prog.target;
    let mut domains = Vec::with_capacity(f.params.len());
    let mut full_domain = true;
    for p in &f.params {
        let (dom, exact) = small_domain(prog, &p.ty, p.is_size, bound, 32);
        full_domain &= exact;
        domains.push(dom);
    }
    let mut out = Vec::new();
    let mut cur = Vec::with_capacity(f.params.len());
    let mut truncated = false;
    cartesian(&domains, 0, &mut cur, max_cases, &mut out, &mut truncated);
    (out, full_domain && !truncated)
}

fn small_domain(
    prog: &VProgram,
    ty: &Ty,
    is_size: bool,
    bound: usize,
    cap: usize,
) -> (Vec<Value>, bool) {
    match ty {
        Ty::Unit => (vec![Value::Unit], true),
        Ty::Bool => (vec![Value::Bool(false), Value::Bool(true)], true),
        Ty::Int { signed, bits } => {
            let min = ty.int_min().unwrap_or(0);
            let max = ty.int_max().unwrap_or(0);
            let full_size = max.checked_sub(min).and_then(|d| d.checked_add(1));
            if matches!(full_size, Some(n) if n <= cap as i128) {
                let vals = (min..=max)
                    .filter_map(|v| Value::int(*signed, *bits, v, is_size))
                    .collect();
                return (vals, true);
            }
            let b = bound as i128;
            let mut vals = Vec::new();
            let lo = if *signed { (-b).max(min) } else { 0 };
            let hi = b.min(max);
            for v in lo..=hi {
                if let Some(iv) = Value::int(*signed, *bits, v, is_size) {
                    vals.push(iv);
                }
            }
            for extra in [max, max.saturating_sub(1), min] {
                if let Some(iv) = Value::int(*signed, *bits, extra, is_size) {
                    if !vals.contains(&iv) {
                        vals.push(iv);
                    }
                }
            }
            (vals, false)
        }
        Ty::Slice(elem) => {
            let (elems, _) = small_domain(prog, elem, false, bound.min(2), 4);
            let alphabet: Vec<Value> = if matches!(**elem, Ty::Int { signed: false, bits: 8 }) {
                b"09/:".iter().copied()
                    .filter_map(|c| Value::int(false, 8, c as i128, false))
                    .collect()
            } else {
                elems.into_iter().take(3).collect()
            };
            let max_len = bound.min(3);
            let mut out = vec![Value::Slice(Vec::new())];
            let mut layer: Vec<Vec<Value>> = vec![Vec::new()];
            for _ in 0..max_len {
                let mut next = Vec::new();
                for seq in &layer {
                    for a in &alphabet {
                        if out.len() >= cap {
                            return (out, false);
                        }
                        let mut s = seq.clone();
                        s.push(a.clone());
                        out.push(Value::Slice(s.clone()));
                        next.push(s);
                    }
                }
                layer = next;
            }
            (out, false)
        }
        Ty::Tuple(ts) => {
            let mut per = Vec::new();
            let mut full = true;
            for t in ts {
                let (d, f) = small_domain(prog, t, false, bound.min(2), 4);
                full &= f;
                per.push(d);
            }
            let mut out = Vec::new();
            let mut cur = Vec::new();
            let mut trunc = false;
            cartesian(&per, 0, &mut cur, cap, &mut out, &mut trunc);
            (out.into_iter().map(Value::Tuple).collect(), full && !trunc)
        }
        Ty::Option(inner) => {
            let (mut vals, full) = small_domain(prog, inner, false, bound.min(2), cap.saturating_sub(1));
            let mut out = vec![Value::Option(None)];
            for v in vals.drain(..) {
                out.push(Value::Option(Some(Box::new(v))));
            }
            (out, full)
        }
        Ty::Result(ok, err) => {
            let (oks, f1) = small_domain(prog, ok, false, bound.min(2), (cap / 2).max(1));
            let (errs, f2) = small_domain(prog, err, false, bound.min(2), (cap / 2).max(1));
            let mut out = Vec::new();
            for v in oks {
                out.push(Value::Result(Ok(Box::new(v))));
            }
            for v in errs {
                out.push(Value::Result(Err(Box::new(v))));
            }
            (out, f1 && f2)
        }
        Ty::Struct(name) => {
            let Some(def) = prog.structs.get(name) else {
                return (Vec::new(), false);
            };
            let mut per = Vec::new();
            let mut full = true;
            for (_, ft) in &def.fields {
                let (d, f) = small_domain(prog, ft, false, bound.min(2), 3);
                full &= f;
                per.push(d);
            }
            let mut tuples = Vec::new();
            let mut cur = Vec::new();
            let mut trunc = false;
            cartesian(&per, 0, &mut cur, cap, &mut tuples, &mut trunc);
            let out = tuples
                .into_iter()
                .map(|vs| Value::Struct {
                    name: name.clone(),
                    fields: def
                        .fields
                        .iter()
                        .map(|(k, _)| k.clone())
                        .zip(vs)
                        .collect(),
                })
                .collect();
            (out, full && !trunc)
        }
        Ty::Enum(name) => {
            let Some(def) = prog.enums.get(name) else {
                return (Vec::new(), false);
            };
            let mut out = Vec::new();
            let mut full = true;
            for v in &def.variants {
                if v.payload.is_empty() {
                    out.push(Value::Enum {
                        name: name.clone(),
                        variant: v.name.clone(),
                        payload: Vec::new(),
                    });
                } else {
                    let mut per = Vec::new();
                    for t in &v.payload {
                        let (d, f) = small_domain(prog, t, false, bound.min(2), 3);
                        full &= f;
                        per.push(d);
                    }
                    let mut tuples = Vec::new();
                    let mut cur = Vec::new();
                    let mut trunc = false;
                    cartesian(&per, 0, &mut cur, cap, &mut tuples, &mut trunc);
                    full &= !trunc;
                    for p in tuples {
                        out.push(Value::Enum {
                            name: name.clone(),
                            variant: v.name.clone(),
                            payload: p,
                        });
                    }
                }
            }
            (out, full)
        }
    }
}

fn cartesian(
    domains: &[Vec<Value>],
    depth: usize,
    cur: &mut Vec<Value>,
    limit: usize,
    out: &mut Vec<Vec<Value>>,
    truncated: &mut bool,
) {
    if out.len() >= limit {
        *truncated = true;
        return;
    }
    if depth == domains.len() {
        out.push(cur.clone());
        return;
    }
    for val in &domains[depth] {
        cur.push(val.clone());
        cartesian(domains, depth + 1, cur, limit, out, truncated);
        cur.pop();
        if *truncated {
            return;
        }
    }
}

// ============================================================================
// Deterministic counterexample minimization & runnable `.slime` test emitter
// ============================================================================

/// Shrinks a failing argument vector while preserving `requires == true` and the exact `FailureKind`.
pub fn minimize_witness(
    prog: &VProgram,
    initial: &[Value],
    target_kind: FailureKind,
    max_steps: usize,
) -> Vec<Value> {
    let mut best = initial.to_vec();
    let still_fails = |cand: &[Value]| -> bool {
        matches!(
            eval_call(prog, cand, max_steps),
            EvalOutcome::Failed(ref f) if f.kind == target_kind
        )
    };
    for idx in 0..best.len() {
        let mut improved = true;
        let mut rounds = 0usize;
        while improved && rounds < 32 {
            improved = false;
            rounds += 1;
            let cands = shrink_value(&best[idx]);
            for c in cands {
                let mut trial = best.clone();
                trial[idx] = c;
                if still_fails(&trial) {
                    best = trial;
                    improved = true;
                    break;
                }
            }
        }
    }
    best
}

fn shrink_value(val: &Value) -> Vec<Value> {
    match val {
        Value::Unit => Vec::new(),
        Value::Bool(true) => vec![Value::Bool(false)],
        Value::Bool(false) => Vec::new(),
        Value::Int {
            signed,
            bits,
            val: n,
            is_size,
        } => {
            if *n == 0 {
                return Vec::new();
            }
            let mut out = vec![0];
            if *n > 0 {
                out.push(1);
                if *n > 2 {
                    out.push(*n / 2);
                }
                out.push(*n - 1);
            } else {
                out.push(-*n);
                out.push(*n / 2);
                out.push(*n + 1);
            }
            out.into_iter()
                .filter(|&cand| cand != *n)
                .filter_map(|cand| Value::int(*signed, *bits, cand, *is_size))
                .collect()
        }
        Value::Slice(items) => {
            let mut out = Vec::new();
            if !items.is_empty() {
                out.push(Value::Slice(Vec::new()));
                if items.len() > 1 {
                    let mid = items.len() / 2;
                    out.push(Value::Slice(items[..mid].to_vec()));
                    out.push(Value::Slice(items[mid..].to_vec()));
                }
                for i in 0..items.len() {
                    let mut dropped = items.clone();
                    dropped.remove(i);
                    out.push(Value::Slice(dropped));
                }
                for i in 0..items.len() {
                    for s in shrink_value(&items[i]) {
                        let mut changed = items.clone();
                        changed[i] = s;
                        out.push(Value::Slice(changed));
                    }
                }
            }
            out
        }
        Value::Option(Some(inner)) => {
            let mut out = vec![Value::Option(None)];
            for s in shrink_value(inner) {
                out.push(Value::Option(Some(Box::new(s))));
            }
            out
        }
        Value::Struct { name, fields } => {
            let mut out = Vec::new();
            for i in 0..fields.len() {
                for s in shrink_value(&fields[i].1) {
                    let mut nf = fields.clone();
                    nf[i].1 = s;
                    out.push(Value::Struct {
                        name: name.clone(),
                        fields: nf,
                    });
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

fn symbolic_overflow(prog: &VProgram, witness: &[(String, Value)]) -> Option<String> {
    let args: Vec<_> = witness.iter().map(|(_, v)| v.clone()).collect();
    let mut trace = SymbolicTrace::default();
    let steps = crate::ladder::LadderConfig::default().max_eval_steps;
    let EvalOutcome::Failed(EvalFailure {
        kind: FailureKind::Overflow,
        ..
    }) = evaluate(prog, &args, steps, Some(&mut trace))
    else {
        return None;
    };
    let (lhs, op, rhs) = trace.operation?;
    let symbol = match op {
        VBinOp::Add => "+",
        VBinOp::Sub => "-",
        VBinOp::Mul => "*",
        VBinOp::Div => "/",
        VBinOp::Rem => "%",
        _ => return None,
    };
    Some(format!(
        "    let lhs = {}\n    let rhs = {}\n    let _out = lhs {symbol} rhs\n",
        lhs.to_slime_literal(),
        rhs.to_slime_literal(),
    ))
}

// A successful Result may carry a linear token. Consume scalar-field records
// structurally in the no-trap branch without invoking application code.
fn consume_result(prog: &VProgram, out: &mut String) {
    let Ty::Result(ok, _) = &prog.target.ret_ty else {
        return;
    };
    let Ty::Struct(name) = ok.as_ref() else {
        return;
    };
    let Some(def) = prog.structs.get(name) else {
        return;
    };
    if def.fields.is_empty()
        || !def
            .fields
            .iter()
            .all(|(_, ty)| matches!(ty, Ty::Bool | Ty::Int { .. }))
    {
        return;
    }
    let fields = def
        .fields
        .iter()
        .map(|(field, _)| format!("{field}: _"))
        .collect::<Vec<_>>()
        .join(", ");
    out.push_str(&format!(
        "    match _out {{\n        Ok(token) => {{ let {name} {{ {fields} }} = token }},\n        Err(_) => {{}},\n    }}\n"
    ));
}

/// Emits a `.slime` regression test. Symbolic storage permits at most a
/// checked arithmetic projection. Unsupported symbolic paths emit comments only.
pub fn render_slime_test(
    prog: &VProgram,
    witness: &[(String, Value)],
    kind: FailureKind,
    detail: &str,
    ptr_bits: PointerBits,
) -> String {
    let f: &VFunction = &prog.target;
    let short_name = f.name.replace("::", "_");
    let safe_detail = detail.replace('\r', " ").replace('\n', "\\n");
    let mut out = format!(
        "// Auto-generated by slime-verify (C05) — {} ({}-bit model)\n// Failure: {} — {safe_detail}\n",
        f.name,
        ptr_bits.bits(),
        kind.as_str()
    );
    let mut setup = String::new();
    let mut call_args = Vec::new();
    let mut param_exprs = BTreeMap::new();
    if witness.iter().any(|(_, v)| value_has_symbolic(v)) {
        out.push_str("// Symbolic storage exceeds concrete RAM. Full input replay unavailable.\n");
        if kind == FailureKind::Overflow {
            if let Some(operation) = symbolic_overflow(prog, witness) {
                out.push_str("// Checked arithmetic only, traced using the symbolic length.\n");
                out.push_str(&format!("test \"{short_name}_counterexample_overflow\" {{\n{operation}}}\n"));
            }
        }
        return out;
    }
    let is_method = f.name.contains("::");
    for (idx, (p, (_, v))) in f.params.iter().zip(witness).enumerate() {
        let is_receiver = is_method && idx == 0;
        let var_name = format!("arg_{}", p.name);
        if p.is_vec {
            let vec_ty = match &p.ty {
                Ty::Slice(elem) => format!("Vec<{}>", elem.slime_name()),
                other => other.slime_name(),
            };
            setup.push_str(&format!("    let mut {var_name}: {vec_ty} = Vec.new()\n"));
            if let Value::Slice(items) = v {
                for item in items {
                    setup.push_str(&format!("    {var_name}.push({})\n", item.to_slime_literal()));
                }
            }
            let prefix = if p.is_mut {
                "mut "
            } else if p.is_take {
                "take "
            } else {
                ""
            };
            call_args.push(format!("{prefix}{var_name}"));
            param_exprs.insert(p.name.clone(), var_name);
        } else if p.is_mut || p.is_take || matches!(p.ty, Ty::Slice(_)) || is_receiver {
            let lit = v.to_slime_literal();
            if p.is_mut {
                setup.push_str(&format!("    let mut {var_name} = {lit}\n"));
            } else {
                setup.push_str(&format!("    let {var_name} = {lit}\n"));
            }
            let prefix = if p.is_mut {
                "mut "
            } else if p.is_take {
                "take "
            } else {
                ""
            };
            let slice_ref = if matches!(p.ty, Ty::Slice(_)) {
                format!("{var_name}[..]")
            } else {
                var_name.clone()
            };
            call_args.push(format!("{prefix}{slice_ref}"));
            param_exprs.insert(p.name.clone(), slice_ref);
        } else {
            let lit = v.to_slime_literal();
            if kind == FailureKind::PostconditionViolated {
                setup.push_str(&format!("    let {var_name} = {lit}\n"));
                call_args.push(var_name.clone());
                param_exprs.insert(p.name.clone(), var_name);
            } else {
                call_args.push(lit);
            }
        }
    }

    let mut pre_old = String::new();
    let mut post_checks = String::new();
    let mut param_snapshots: BTreeMap<String, ParamSnapshot> = BTreeMap::new();
    if kind == FailureKind::PostconditionViolated && !f.contract.ensures.is_empty() {
        for (p, (_, v)) in f.params.iter().zip(witness) {
            if p.is_vec {
                let elem_ty = match &p.ty {
                    Ty::Slice(elem) => elem.slime_name(),
                    other => other.slime_name(),
                };
                let items = match v {
                    Value::Slice(xs) => xs.iter().map(Value::to_slime_literal).collect(),
                    _ => Vec::new(),
                };
                param_snapshots.insert(p.name.clone(), ParamSnapshot::Vec { elem_ty, items });
            } else if matches!(p.ty, Ty::Slice(_)) {
                param_snapshots.insert(
                    p.name.clone(),
                    ParamSnapshot::Slice {
                        lit: v.to_slime_literal(),
                    },
                );
            }
        }
        let mut old_param_vars: BTreeMap<String, String> = BTreeMap::new();
        let mut next_id = 0usize;
        let mut all_rendered = true;
        let mut rendered_pre = String::new();
        let mut rendered_post = String::new();
        for (idx, ens) in f.contract.ensures.iter().enumerate() {
            let binder = f
                .contract
                .ensures_binders
                .get(idx)
                .unwrap_or(&f.contract.ensures_binder);
            let mut ctx = ContractRenderCtx {
                param_exprs: &param_exprs,
                param_snapshots: &param_snapshots,
                old_param_vars: &mut old_param_vars,
                binder,
                locals: Vec::new(),
                pre_stmts: &mut rendered_pre,
                post_stmts: &mut rendered_post,
                next_id: &mut next_id,
                ptr_bits,
            };
            match ctx.render_expr(ens, false) {
                Ok(cond) => rendered_post.push_str(&format!("    assert {cond}\n")),
                Err(()) => {
                    all_rendered = false;
                    break;
                }
            }
        }
        if all_rendered {
            pre_old = rendered_pre;
            post_checks = rendered_post;
        }
    }

    if kind == FailureKind::PostconditionViolated
        && !f.contract.ensures.is_empty()
        && post_checks.is_empty()
    {
        out.push_str("// Postcondition violated on this witness; contract expression cannot be rendered as a runnable Slime assertion.\n");
        return out;
    }

    out.push_str(&format!(
        "test \"{short_name}_counterexample_{}\" {{\n{setup}{pre_old}",
        kind.as_str()
    ));
    let args_joined = call_args.join(", ");
    if f.name.contains("::") {
        let mut parts = f.name.split("::");
        let _ = parts.next();
        let method = parts.next().unwrap_or(&short_name);
        if let Some((first_name, _)) = witness.first() {
            let rest = call_args.iter().skip(1).cloned().collect::<Vec<_>>().join(", ");
            out.push_str(&format!("    let _out = arg_{first_name}.{method}({rest})\n"));
        } else {
            out.push_str(&format!("    let _out = {}({args_joined})\n", f.name));
        }
    } else {
        out.push_str(&format!("    let _out = {}({args_joined})\n", f.name));
    }
    if kind == FailureKind::PostconditionViolated {
        out.push_str(&post_checks);
    }
    consume_result(prog, &mut out);
    out.push_str("}\n");
    out
}

fn value_has_symbolic(v: &Value) -> bool {
    match v {
        Value::SymbolicSlice { .. } => true,
        Value::Slice(xs) | Value::Tuple(xs) => xs.iter().any(value_has_symbolic),
        Value::Option(Some(x)) => value_has_symbolic(x),
        Value::Result(Ok(x)) | Value::Result(Err(x)) => value_has_symbolic(x),
        Value::Struct { fields, .. } => fields.iter().any(|(_, x)| value_has_symbolic(x)),
        Value::Enum { payload, .. } => payload.iter().any(value_has_symbolic),
        _ => false,
    }
}

enum ParamSnapshot {
    Slice { lit: String },
    Vec { elem_ty: String, items: Vec<String> },
}

fn expr_uses_any_local(expr: &VExpr, locals: &[String]) -> bool {
    if locals.is_empty() {
        return false;
    }
    match &expr.kind {
        VExprKind::Lit(_) | VExprKind::OptionNone | VExprKind::VecNew => false,
        VExprKind::Var(name) => locals.iter().any(|l| l == name),
        VExprKind::Old(inner)
        | VExprKind::Unary { expr: inner, .. }
        | VExprKind::Cast { expr: inner, .. }
        | VExprKind::Field { base: inner, .. }
        | VExprKind::Len(inner)
        | VExprKind::IsEmpty(inner)
        | VExprKind::Sum(inner)
        | VExprKind::OptionSome(inner)
        | VExprKind::ResultOk(inner)
        | VExprKind::ResultErr(inner)
        | VExprKind::IsSome(inner)
        | VExprKind::IsNone(inner)
        | VExprKind::IsOk(inner)
        | VExprKind::IsErr(inner)
        | VExprKind::Unwrap(inner)
        | VExprKind::Sorted(inner) => expr_uses_any_local(inner, locals),
        VExprKind::Binary { lhs, rhs, .. }
        | VExprKind::Index { base: lhs, index: rhs }
        | VExprKind::FieldSet { base: lhs, value: rhs, .. }
        | VExprKind::VecPush { base: lhs, value: rhs } => {
            expr_uses_any_local(lhs, locals) || expr_uses_any_local(rhs, locals)
        }
        VExprKind::IndexSet { base, index, value }
        | VExprKind::If { cond: base, then_expr: index, else_expr: value }
        | VExprKind::ProbeDist0 { slots: base, pos: index, target: value }
        | VExprKind::AllDigits { bytes: base, start: index, end: value }
        | VExprKind::DecFitsU64 { bytes: base, start: index, end: value } => {
            expr_uses_any_local(base, locals)
                || expr_uses_any_local(index, locals)
                || expr_uses_any_local(value, locals)
        }
        VExprKind::DecEq { bytes, start, end, target }
        | VExprKind::DecCmp { bytes, start, end, target, .. } => {
            expr_uses_any_local(bytes, locals)
                || expr_uses_any_local(start, locals)
                || expr_uses_any_local(end, locals)
                || expr_uses_any_local(target, locals)
        }
        VExprKind::StructLit { fields, .. } => {
            fields.iter().any(|(_, e)| expr_uses_any_local(e, locals))
        }
        VExprKind::TupleLit(es)
        | VExprKind::EnumLit { payload: es, .. }
        | VExprKind::SliceLit(es)
        | VExprKind::Call { args: es, .. } => es.iter().any(|e| expr_uses_any_local(e, locals)),
        VExprKind::Forall { var, lo, hi, body } | VExprKind::Exists { var, lo, hi, body } => {
            if expr_uses_any_local(lo, locals) || expr_uses_any_local(hi, locals) {
                return true;
            }
            let inner: Vec<String> = locals.iter().filter(|l| *l != var).cloned().collect();
            expr_uses_any_local(body, &inner)
        }
        VExprKind::Match { scrutinee, arms } => {
            if expr_uses_any_local(scrutinee, locals) {
                return true;
            }
            arms.iter().any(|arm| {
                let mut bound = Vec::new();
                collect_pattern_binds(&arm.pattern, &mut bound);
                let inner: Vec<String> = locals
                    .iter()
                    .filter(|l| !bound.contains(l))
                    .cloned()
                    .collect();
                arm.guard.as_ref().is_some_and(|g| expr_uses_any_local(g, &inner))
                    || expr_uses_any_local(&arm.body, &inner)
            })
        }
        VExprKind::Block { .. } => true,
    }
}

fn collect_pattern_binds(pat: &crate::ir::VPattern, out: &mut Vec<String>) {
    use crate::ir::VPattern;
    match pat {
        VPattern::Wildcard | VPattern::Lit(_) | VPattern::OptionNone => {}
        VPattern::Bind(name) => out.push(name.clone()),
        VPattern::OptionSome(p) | VPattern::ResultOk(p) | VPattern::ResultErr(p) => {
            collect_pattern_binds(p, out);
        }
        VPattern::Enum { payload, .. } | VPattern::Tuple(payload) => {
            for p in payload {
                collect_pattern_binds(p, out);
            }
        }
        VPattern::Struct { fields, .. } => {
            for (_, p) in fields {
                collect_pattern_binds(p, out);
            }
        }
    }
}

struct ContractRenderCtx<'a> {
    param_exprs: &'a BTreeMap<String, String>,
    param_snapshots: &'a BTreeMap<String, ParamSnapshot>,
    old_param_vars: &'a mut BTreeMap<String, String>,
    binder: &'a str,
    locals: Vec<String>,
    pre_stmts: &'a mut String,
    post_stmts: &'a mut String,
    next_id: &'a mut usize,
    ptr_bits: PointerBits,
}

impl<'a> ContractRenderCtx<'a> {
    fn fresh(&mut self, prefix: &str) -> String {
        let id = *self.next_id;
        *self.next_id += 1;
        format!("{prefix}_{id}")
    }

    fn snapshot_param(&mut self, name: &str) -> Option<String> {
        if let Some(existing) = self.old_param_vars.get(name) {
            return Some(existing.clone());
        }
        let snap_spec = self.param_snapshots.get(name)?;
        let snap = self.fresh("__old");
        match snap_spec {
            ParamSnapshot::Slice { lit } => {
                self.pre_stmts.push_str(&format!("    let {snap} = {lit}\n"));
            }
            ParamSnapshot::Vec { elem_ty, items } => {
                self.pre_stmts
                    .push_str(&format!("    let mut {snap}: Vec<{elem_ty}> = Vec.new()\n"));
                for item in items {
                    self.pre_stmts.push_str(&format!("    {snap}.push({item})\n"));
                }
            }
        }
        self.old_param_vars.insert(name.to_owned(), snap.clone());
        Some(snap)
    }

    fn hoist_old(&mut self, expr: &VExpr) -> Result<String, ()> {
        if let VExprKind::Var(name) = &expr.kind {
            if let Some(snap) = self.snapshot_param(name) {
                return Ok(snap);
            }
        }
        let mut pre_body = String::new();
        let val_expr = {
            let mut sub = ContractRenderCtx {
                param_exprs: self.param_exprs,
                param_snapshots: self.param_snapshots,
                old_param_vars: self.old_param_vars,
                binder: self.binder,
                locals: Vec::new(),
                pre_stmts: self.pre_stmts,
                post_stmts: &mut pre_body,
                next_id: self.next_id,
                ptr_bits: self.ptr_bits,
            };
            sub.render_expr(expr, true)?
        };
        let snap = self.fresh("__old");
        self.pre_stmts.push_str(&pre_body);
        self.pre_stmts.push_str(&format!("    let {snap} = {val_expr}\n"));
        Ok(snap)
    }

    fn render_guarded(&mut self, expr: &VExpr, in_old: bool) -> Result<(String, String), ()> {
        let mut inner_stmts = String::new();
        let val = {
            let mut sub = ContractRenderCtx {
                param_exprs: self.param_exprs,
                param_snapshots: self.param_snapshots,
                old_param_vars: self.old_param_vars,
                binder: self.binder,
                locals: self.locals.clone(),
                pre_stmts: self.pre_stmts,
                post_stmts: &mut inner_stmts,
                next_id: self.next_id,
                ptr_bits: self.ptr_bits,
            };
            sub.render_expr(expr, in_old)?
        };
        Ok((inner_stmts, val))
    }

    fn render_expr(&mut self, expr: &VExpr, in_old: bool) -> Result<String, ()> {
        match &expr.kind {
            VExprKind::Lit(v) => Ok(v.to_slime_literal()),
            VExprKind::Var(name) => {
                if self.locals.iter().any(|l| l == name) {
                    Ok(name.clone())
                } else if !in_old && name == self.binder {
                    Ok("_out".to_owned())
                } else if in_old {
                    if let Some(snap) = self.snapshot_param(name) {
                        Ok(snap)
                    } else if let Some(mapped) = self.param_exprs.get(name) {
                        Ok(mapped.clone())
                    } else {
                        Err(())
                    }
                } else if let Some(mapped) = self.param_exprs.get(name) {
                    Ok(mapped.clone())
                } else {
                    Err(())
                }
            }
            VExprKind::Old(inner) => {
                if in_old || expr_uses_any_local(inner, &self.locals) {
                    self.render_expr(inner, true)
                } else {
                    self.hoist_old(inner)
                }
            }
            VExprKind::Field { base, name } => {
                if !in_old
                    && matches!(base.kind, VExprKind::Old(_))
                    && !expr_uses_any_local(base, &self.locals)
                {
                    let VExprKind::Old(inner) = &base.kind else { unreachable!() };
                    return self.hoist_old(&VExpr::new(
                        VExprKind::Field {
                            base: inner.clone(),
                            name: name.clone(),
                        },
                        expr.ty.clone(),
                    ));
                }
                Ok(format!("({}).{name}", self.render_expr(base, in_old)?))
            }
            VExprKind::Len(base) => {
                if !in_old
                    && matches!(base.kind, VExprKind::Old(_))
                    && !expr_uses_any_local(base, &self.locals)
                {
                    let VExprKind::Old(inner) = &base.kind else { unreachable!() };
                    return self.hoist_old(&VExpr::new(VExprKind::Len(inner.clone()), expr.ty.clone()));
                }
                Ok(format!("({}).len()", self.render_expr(base, in_old)?))
            }
            VExprKind::IsEmpty(base) => {
                if !in_old
                    && matches!(base.kind, VExprKind::Old(_))
                    && !expr_uses_any_local(base, &self.locals)
                {
                    let VExprKind::Old(inner) = &base.kind else { unreachable!() };
                    return self.hoist_old(&VExpr::new(VExprKind::IsEmpty(inner.clone()), expr.ty.clone()));
                }
                Ok(format!("({}).is_empty()", self.render_expr(base, in_old)?))
            }
            VExprKind::Index { base, index } => {
                if !in_old
                    && matches!(base.kind, VExprKind::Old(_))
                    && !expr_uses_any_local(base, &self.locals)
                    && !expr_uses_any_local(index, &self.locals)
                {
                    let VExprKind::Old(inner) = &base.kind else { unreachable!() };
                    return self.hoist_old(&VExpr::new(
                        VExprKind::Index {
                            base: inner.clone(),
                            index: index.clone(),
                        },
                        expr.ty.clone(),
                    ));
                }
                let b = self.render_expr(base, in_old)?;
                let i = self.render_expr(index, in_old)?;
                Ok(format!("({b})[{i}]"))
            }
            VExprKind::Binary { op, lhs, rhs } => {
                if matches!(op, VBinOp::Implies | VBinOp::And | VBinOp::Or) {
                    let l = self.render_expr(lhs, in_old)?;
                    let (rstmts, r) = self.render_guarded(rhs, in_old)?;
                    if !rstmts.is_empty() {
                        let res = self.fresh("__sc");
                        let (init, guard) = match op {
                            VBinOp::Implies => ("true", format!("({l})")),
                            VBinOp::And => ("false", format!("({l})")),
                            _ => ("true", format!("!({l})")),
                        };
                        let stmts = if in_old { &mut *self.pre_stmts } else { &mut *self.post_stmts };
                        stmts.push_str(&format!("    let mut {res} = {init}\n    if {guard} {{\n"));
                        for line in rstmts.lines() {
                            stmts.push_str(&format!("    {line}\n"));
                        }
                        stmts.push_str(&format!("        {res} = ({r})\n    }}\n"));
                        return Ok(res);
                    }
                    return Ok(match op {
                        VBinOp::Implies => format!("(!({l}) || ({r}))"),
                        VBinOp::And => format!("(({l}) && ({r}))"),
                        _ => format!("(({l}) || ({r}))"),
                    });
                }
                let l = self.render_expr(lhs, in_old)?;
                let r = self.render_expr(rhs, in_old)?;
                Ok(match op {
                    VBinOp::Implies | VBinOp::And | VBinOp::Or => unreachable!(),
                    VBinOp::Add => format!("(({l}) + ({r}))"),
                    VBinOp::Sub => format!("(({l}) - ({r}))"),
                    VBinOp::Mul => format!("(({l}) * ({r}))"),
                    VBinOp::WrappingAdd => format!("({l}).wrapping_add({r})"),
                    VBinOp::WrappingSub => format!("({l}).wrapping_sub({r})"),
                    VBinOp::WrappingMul => format!("({l}).wrapping_mul({r})"),
                    VBinOp::Div => format!("(({l}) / ({r}))"),
                    VBinOp::Rem => format!("(({l}) % ({r}))"),
                    VBinOp::BitAnd => format!("(({l}) & ({r}))"),
                    VBinOp::BitOr => format!("(({l}) | ({r}))"),
                    VBinOp::BitXor => format!("(({l}) ^ ({r}))"),
                    VBinOp::Shl => format!("(({l}) << ({r}))"),
                    VBinOp::Shr => format!("(({l}) >> ({r}))"),
                    VBinOp::Eq => format!("(({l}) == ({r}))"),
                    VBinOp::Ne => format!("(({l}) != ({r}))"),
                    VBinOp::Lt => format!("(({l}) < ({r}))"),
                    VBinOp::Le => format!("(({l}) <= ({r}))"),
                    VBinOp::Gt => format!("(({l}) > ({r}))"),
                    VBinOp::Ge => format!("(({l}) >= ({r}))"),
                    VBinOp::SaturatingAdd => format!("({l}).saturating_add({r})"),
                    VBinOp::SaturatingSub => format!("({l}).saturating_sub({r})"),
                })
            }
            VExprKind::Unary { op, expr: inner } => {
                let v = self.render_expr(inner, in_old)?;
                Ok(match op {
                    VUnaryOp::Neg => format!("(-({v}))"),
                    VUnaryOp::Not => format!("(!({v}))"),
                    VUnaryOp::BitNot => format!("(~({v}))"),
                })
            }
            VExprKind::Cast {
                expr: inner,
                to_ty,
                to_is_size,
            } => {
                let v = self.render_expr(inner, in_old)?;
                let m = match (to_ty, *to_is_size) {
                    (Ty::Int { signed: false, .. }, true) => "to_usize".to_owned(),
                    (Ty::Int { signed: true, .. }, true) => "to_isize".to_owned(),
                    other => format!("to_{}", other.0.slime_name()),
                };
                Ok(format!("({v}).{m}()"))
            }
            VExprKind::OptionSome(inner) => Ok(format!("Some({})", self.render_expr(inner, in_old)?)),
            VExprKind::OptionNone => Ok("None".to_owned()),
            VExprKind::ResultOk(inner) => Ok(format!("Ok({})", self.render_expr(inner, in_old)?)),
            VExprKind::ResultErr(inner) => Ok(format!("Err({})", self.render_expr(inner, in_old)?)),
            VExprKind::IsSome(inner) => Ok(format!("({}).is_some()", self.render_expr(inner, in_old)?)),
            VExprKind::IsNone(inner) => Ok(format!("({}).is_none()", self.render_expr(inner, in_old)?)),
            VExprKind::IsOk(inner) => Ok(format!("({}).is_ok()", self.render_expr(inner, in_old)?)),
            VExprKind::IsErr(inner) => Ok(format!("({}).is_err()", self.render_expr(inner, in_old)?)),
            VExprKind::Unwrap(inner) => Ok(format!("({}).unwrap()", self.render_expr(inner, in_old)?)),
            VExprKind::StructLit { name, fields } => {
                let mut fs = Vec::with_capacity(fields.len());
                for (k, fe) in fields {
                    fs.push(format!("{k}: {}", self.render_expr(fe, in_old)?));
                }
                Ok(format!("{name} {{ {} }}", fs.join(", ")))
            }
            VExprKind::TupleLit(es) => {
                let mut parts = Vec::with_capacity(es.len());
                for e in es {
                    parts.push(self.render_expr(e, in_old)?);
                }
                Ok(format!("({})", parts.join(", ")))
            }
            VExprKind::EnumLit {
                name,
                variant,
                payload,
            } => {
                if payload.is_empty() {
                    Ok(format!("{name}.{variant}"))
                } else {
                    let mut parts = Vec::with_capacity(payload.len());
                    for e in payload {
                        parts.push(self.render_expr(e, in_old)?);
                    }
                    Ok(format!("{name}.{variant}({})", parts.join(", ")))
                }
            }
            VExprKind::If {
                cond,
                then_expr,
                else_expr,
            } => {
                let c = self.render_expr(cond, in_old)?;
                let (ts, t) = self.render_guarded(then_expr, in_old)?;
                let (es, e) = self.render_guarded(else_expr, in_old)?;
                let t_block = if ts.is_empty() {
                    t
                } else {
                    format!("\n{ts}    {t}\n    ")
                };
                let e_block = if es.is_empty() {
                    e
                } else {
                    format!("\n{es}    {e}\n    ")
                };
                Ok(format!("if {c} {{ {t_block} }} else {{ {e_block} }}"))
            }
            VExprKind::Sum(base) => {
                let s = self.render_expr(base, in_old)?;
                let acc = self.fresh("__sum");
                let idx = self.fresh("__si");
                let zero = Value::int(
                    matches!(expr.ty, Ty::Int { signed: true, .. }),
                    match expr.ty {
                        Ty::Int { bits, .. } => bits,
                        _ => 64,
                    },
                    0,
                    false,
                )
                .ok_or(())?
                .to_slime_literal();
                let stmts = if in_old { &mut *self.pre_stmts } else { &mut *self.post_stmts };
                stmts.push_str(&format!(
                    "    let mut {acc} = {zero}\n    for {idx} in 0usize..({s}).len() {{ {acc} = {acc} + ({s})[{idx}] }}\n"
                ));
                Ok(acc)
            }
            // If `old(...)` is pushed inside a local-bearing expression (e.g. `forall`),
            // keep the pre-state snapshot in `self.pre_stmts` and emit the predicate into
            // the enclosing `self.post_stmts` so loop locals stay in scope.
            VExprKind::Forall { var, lo, hi, body } => {
                let lo_s = self.render_expr(lo, in_old)?;
                let hi_s = self.render_expr(hi, in_old)?;
                let flag = self.fresh("__forall");
                let mut inner_stmts = String::new();
                let body_s = {
                    let mut sub_locals = self.locals.clone();
                    sub_locals.push(var.clone());
                    let mut sub = ContractRenderCtx {
                        param_exprs: self.param_exprs,
                        param_snapshots: self.param_snapshots,
                        old_param_vars: self.old_param_vars,
                        binder: self.binder,
                        locals: sub_locals,
                        pre_stmts: self.pre_stmts,
                        post_stmts: &mut inner_stmts,
                        next_id: self.next_id,
                        ptr_bits: self.ptr_bits,
                    };
                    sub.render_expr(body, in_old)?
                };
                self.post_stmts.push_str(&format!("    let mut {flag} = true\n"));
                self.post_stmts.push_str(&format!("    for {var} in {lo_s}..{hi_s} {{\n"));
                for line in inner_stmts.lines() {
                    self.post_stmts.push_str(&format!("    {line}\n"));
                }
                self.post_stmts.push_str(&format!("        if !({body_s}) {{ {flag} = false }}\n    }}\n"));
                Ok(flag)
            }
            VExprKind::Exists { var, lo, hi, body } => {
                let lo_s = self.render_expr(lo, in_old)?;
                let hi_s = self.render_expr(hi, in_old)?;
                let flag = self.fresh("__exists");
                let mut inner_stmts = String::new();
                let body_s = {
                    let mut sub_locals = self.locals.clone();
                    sub_locals.push(var.clone());
                    let mut sub = ContractRenderCtx {
                        param_exprs: self.param_exprs,
                        param_snapshots: self.param_snapshots,
                        old_param_vars: self.old_param_vars,
                        binder: self.binder,
                        locals: sub_locals,
                        pre_stmts: self.pre_stmts,
                        post_stmts: &mut inner_stmts,
                        next_id: self.next_id,
                        ptr_bits: self.ptr_bits,
                    };
                    sub.render_expr(body, in_old)?
                };
                self.post_stmts.push_str(&format!("    let mut {flag} = false\n"));
                self.post_stmts.push_str(&format!("    for {var} in {lo_s}..{hi_s} {{\n"));
                for line in inner_stmts.lines() {
                    self.post_stmts.push_str(&format!("    {line}\n"));
                }
                self.post_stmts.push_str(&format!("        if {body_s} {{ {flag} = true }}\n    }}\n"));
                Ok(flag)
            }
            VExprKind::Sorted(slice) => {
                let s = self.render_expr(slice, in_old)?;
                let flag = self.fresh("__sorted");
                let idx = self.fresh("__sr");
                let stmts = if in_old { &mut *self.pre_stmts } else { &mut *self.post_stmts };
                stmts.push_str(&format!(
                    "    let mut {flag} = true\n    if ({s}).len() > 1usize {{ for {idx} in 0usize..({s}).len() - 1usize {{ if ({s})[{idx}] > ({s})[{idx} + 1usize] {{ {flag} = false }} }} }}\n"
                ));
                Ok(flag)
            }
            VExprKind::AllDigits { bytes, start, end } => {
                let b = self.render_expr(bytes, in_old)?;
                let st = self.render_expr(start, in_old)?;
                let en = self.render_expr(end, in_old)?;
                let flag = self.fresh("__digits");
                let idx = self.fresh("__di");
                let stmts = if in_old { &mut *self.pre_stmts } else { &mut *self.post_stmts };
                stmts.push_str(&format!(
                    "    let mut {flag} = ({st}) <= ({en}) && ({en}) <= ({b}).len()\n    if {flag} {{ for {idx} in ({st})..({en}) {{ let __db = ({b})[{idx}]\n if __db < 48u8 || __db > 57u8 {{ {flag} = false }} }} }}\n"
                ));
                Ok(flag)
            }
            VExprKind::DecFitsU64 { bytes, start, end } => {
                let (ok, _) = self.emit_dec_loop(bytes, start, end, in_old)?;
                Ok(ok)
            }
            VExprKind::DecEq {
                bytes,
                start,
                end,
                target,
            } => {
                let (ok, val) = self.emit_dec_loop(bytes, start, end, in_old)?;
                let tgt = self.render_expr(target, in_old)?;
                Ok(format!("({ok} && {val} == ({tgt}))"))
            }
            VExprKind::DecCmp {
                op,
                bytes,
                start,
                end,
                target,
            } => {
                let (ok, val) = self.emit_dec_loop(bytes, start, end, in_old)?;
                let tgt = self.render_expr(target, in_old)?;
                let sym = match op {
                    VBinOp::Lt => "<",
                    VBinOp::Le => "<=",
                    VBinOp::Gt => ">",
                    VBinOp::Ge => ">=",
                    VBinOp::Eq => "==",
                    _ => return Err(()),
                };
                Ok(format!("({ok} && {val} {sym} ({tgt}))"))
            }
            VExprKind::SliceLit(es) => {
                let mut parts = Vec::with_capacity(es.len());
                for e in es {
                    parts.push(self.render_expr(e, in_old)?);
                }
                Ok(format!("[{}]", parts.join(", ")))
            }
            VExprKind::VecNew => Ok("Vec.new()".to_owned()),
            VExprKind::ProbeDist0 { slots, pos, target } => {
                let s = self.render_expr(slots, in_old)?;
                let p = self.render_expr(pos, in_old)?;
                let t = self.render_expr(target, in_old)?;
                let is_tuple = matches!(
                    &slots.ty,
                    Ty::Slice(elem) if matches!(elem.as_ref(), Ty::Tuple(_))
                );
                let field = if is_tuple { ".0" } else { "" };
                let res = self.fresh("__pd");
                let found = self.fresh("__pd_found");
                let len = self.fresh("__pd_len");
                let idx = self.fresh("__pd_k");
                let stmts = if in_old { &mut *self.pre_stmts } else { &mut *self.post_stmts };
                stmts.push_str(&format!(
                    "    let mut {res} = 0usize\n    let mut {found} = false\n    let {len} = ({s}).len()\n    for {idx} in 0usize..{len} {{ if !{found} && ({s})[(({p}) + {idx}) % {len}]{field} == ({t}) {{ {res} = {idx}\n {found} = true }} }}\n    assert {found}\n"
                ));
                Ok(res)
            }
            VExprKind::Match { scrutinee, arms } => {
                let s = self.render_expr(scrutinee, in_old)?;
                let mut rendered_arms = Vec::with_capacity(arms.len());
                for arm in arms {
                    let mut arm_locals = self.locals.clone();
                    let pat = render_pattern(&arm.pattern, &mut arm_locals)?;
                    let mut guard_s = String::new();
                    if let Some(g) = &arm.guard {
                        let mut guard_stmts = String::new();
                        let mut gsub = ContractRenderCtx {
                            param_exprs: self.param_exprs,
                            param_snapshots: self.param_snapshots,
                            old_param_vars: self.old_param_vars,
                            binder: self.binder,
                            locals: arm_locals.clone(),
                            pre_stmts: self.pre_stmts,
                            post_stmts: &mut guard_stmts,
                            next_id: self.next_id,
                            ptr_bits: self.ptr_bits,
                        };
                        let gs = gsub.render_expr(g, in_old)?;
                        if !guard_stmts.is_empty() {
                            return Err(());
                        }
                        guard_s = format!(" if {gs}");
                    }
                    let mut body_stmts = String::new();
                    let body = {
                        let mut bsub = ContractRenderCtx {
                            param_exprs: self.param_exprs,
                            param_snapshots: self.param_snapshots,
                            old_param_vars: self.old_param_vars,
                            binder: self.binder,
                            locals: arm_locals,
                            pre_stmts: self.pre_stmts,
                            post_stmts: &mut body_stmts,
                            next_id: self.next_id,
                            ptr_bits: self.ptr_bits,
                        };
                        bsub.render_expr(&arm.body, in_old)?
                    };
                    if body_stmts.is_empty() {
                        rendered_arms.push(format!("{pat}{guard_s} => {body}"));
                    } else {
                        rendered_arms.push(format!("{pat}{guard_s} => {{\n{body_stmts}    {body}\n    }}"));
                    }
                }
                Ok(format!("match {s} {{ {} }}", rendered_arms.join(", ")))
            }
            VExprKind::FieldSet { base, name, value } => {
                if name.chars().all(|c| c.is_ascii_digit()) {
                    let (Ok(idx), Ty::Tuple(elems)) = (name.parse::<usize>(), &base.ty) else {
                        return Err(());
                    };
                    if elems.len() < 2 || idx >= elems.len() {
                        return Err(());
                    }
                    let b = self.render_expr(base, in_old)?;
                    let v = self.render_expr(value, in_old)?;
                    let src_tmp = self.fresh("__ft");
                    let dst_tmp = self.fresh("__fs");
                    let parts: Vec<String> = (0..elems.len())
                        .map(|k| {
                            if k == idx {
                                v.clone()
                            } else {
                                format!("{src_tmp}.{k}")
                            }
                        })
                        .collect();
                    let stmts = if in_old {
                        &mut *self.pre_stmts
                    } else {
                        &mut *self.post_stmts
                    };
                    stmts.push_str(&format!(
                        "    let {src_tmp} = {b}\n    let {dst_tmp} = ({})\n",
                        parts.join(", ")
                    ));
                    return Ok(dst_tmp);
                }
                let b = self.render_expr(base, in_old)?;
                let v = self.render_expr(value, in_old)?;
                let tmp = self.fresh("__fs");
                let stmts = if in_old {
                    &mut *self.pre_stmts
                } else {
                    &mut *self.post_stmts
                };
                stmts.push_str(&format!("    let mut {tmp} = {b}\n    {tmp}.{name} = {v}\n"));
                Ok(tmp)
            }
            VExprKind::IndexSet { base, index, value } => {
                let b = self.render_expr(base, in_old)?;
                let i = self.render_expr(index, in_old)?;
                let v = self.render_expr(value, in_old)?;
                let tmp = self.fresh("__is");
                self.post_stmts.push_str(&format!("    let mut {tmp} = {b}\n    {tmp}[{i}] = {v}\n"));
                Ok(tmp)
            }
            VExprKind::VecPush { base, value } => {
                let b = self.render_expr(base, in_old)?;
                let v = self.render_expr(value, in_old)?;
                let tmp = self.fresh("__vp");
                self.post_stmts.push_str(&format!("    let mut {tmp} = {b}\n    {tmp}.push({v})\n"));
                Ok(tmp)
            }
            VExprKind::Call { name, args } => {
                let mut rendered = Vec::with_capacity(args.len());
                for a in args {
                    rendered.push(self.render_expr(a, in_old)?);
                }
                if let Some((_, method)) = name.split_once("::") {
                    if let Some((recv, rest)) = rendered.split_first() {
                        return Ok(format!("({recv}).{method}({})", rest.join(", ")));
                    }
                }
                Ok(format!("{name}({})", rendered.join(", ")))
            }
            VExprKind::Block { stmts, tail } => {
                let mut inner = String::new();
                let mut sub_locals = self.locals.clone();
                let tail_s = {
                    let mut sub = ContractRenderCtx {
                        param_exprs: self.param_exprs,
                        param_snapshots: self.param_snapshots,
                        old_param_vars: self.old_param_vars,
                        binder: self.binder,
                        locals: sub_locals.clone(),
                        pre_stmts: self.pre_stmts,
                        post_stmts: &mut inner,
                        next_id: self.next_id,
                        ptr_bits: self.ptr_bits,
                    };
                    for st in stmts {
                        sub.render_stmt(st, in_old, &mut sub_locals)?;
                    }
                    match tail {
                        Some(t) => Some(sub.render_expr(t, in_old)?),
                        None => None,
                    }
                };
                let Some(val) = tail_s else {
                    self.post_stmts.push_str(&inner);
                    return Ok("()".to_owned());
                };
                let tmp = self.fresh("__blk");
                self.post_stmts.push_str(&format!("    let {tmp} = {{\n"));
                for line in inner.lines() {
                    self.post_stmts.push_str(&format!("    {line}\n"));
                }
                self.post_stmts.push_str(&format!("        {val}\n    }}\n"));
                Ok(tmp)
            }
        }
    }

    fn render_stmt(
        &mut self,
        stmt: &crate::ir::VStmt,
        in_old: bool,
        locals: &mut Vec<String>,
    ) -> Result<(), ()> {
        use crate::ir::VStmt;
        match stmt {
            VStmt::Let { name, init, .. } => {
                let v = self.render_expr(init, in_old)?;
                self.post_stmts.push_str(&format!("    let mut {name} = {v}\n"));
                locals.push(name.clone());
                self.locals.push(name.clone());
                Ok(())
            }
            VStmt::Assign { target, value } => {
                let lhs = self.render_assign_target(target, in_old)?;
                let rhs = self.render_expr(value, in_old)?;
                self.post_stmts.push_str(&format!("    {lhs} = {rhs}\n"));
                Ok(())
            }
            VStmt::If { cond, then_body, else_body } => {
                let c = self.render_expr(cond, in_old)?;
                let mut t_s = String::new();
                self.render_nested_stmts(then_body, in_old, &mut t_s)?;
                let mut e_s = String::new();
                self.render_nested_stmts(else_body, in_old, &mut e_s)?;
                self.post_stmts.push_str(&format!("    if {c} {{\n{t_s}    }}"));
                if !else_body.is_empty() {
                    self.post_stmts.push_str(&format!(" else {{\n{e_s}    }}"));
                }
                self.post_stmts.push('\n');
                Ok(())
            }
            VStmt::While { cond, body, .. } => {
                let (cs, c) = self.render_guarded(cond, in_old)?;
                let mut b_s = String::new();
                self.render_nested_stmts(body, in_old, &mut b_s)?;
                if cs.is_empty() {
                    self.post_stmts
                        .push_str(&format!("    while {c} {{\n{b_s}    }}\n"));
                } else {
                    self.post_stmts.push_str(&format!(
                        "    while true {{\n{cs}    if !({c}) {{ break }}\n{b_s}    }}\n"
                    ));
                }
                Ok(())
            }
            VStmt::ForRange { var, start, end, inclusive, body, .. } => {
                let st = self.render_expr(start, in_old)?;
                let en = self.render_expr(end, in_old)?;
                let sep = if *inclusive { "..=" } else { ".." };
                let mut b_s = String::new();
                let mut inner_locals = self.locals.clone();
                inner_locals.push(var.clone());
                let mut sub = ContractRenderCtx {
                    param_exprs: self.param_exprs,
                    param_snapshots: self.param_snapshots,
                    old_param_vars: self.old_param_vars,
                    binder: self.binder,
                    locals: inner_locals.clone(),
                    pre_stmts: self.pre_stmts,
                    post_stmts: &mut b_s,
                    next_id: self.next_id,
                    ptr_bits: self.ptr_bits,
                };
                for bs in body {
                    sub.render_stmt(bs, in_old, &mut inner_locals)?;
                }
                self.post_stmts.push_str(&format!("    for {var} in {st}{sep}{en} {{\n{b_s}    }}\n"));
                Ok(())
            }
            VStmt::Assert(e) => {
                let c = self.render_expr(e, in_old)?;
                self.post_stmts.push_str(&format!("    assert {c}\n"));
                Ok(())
            }
            VStmt::Expr(e) => {
                let v = self.render_expr(e, in_old)?;
                self.post_stmts.push_str(&format!("    {v}\n"));
                Ok(())
            }
            VStmt::Break => {
                self.post_stmts.push_str("    break\n");
                Ok(())
            }
            VStmt::Continue => {
                self.post_stmts.push_str("    continue\n");
                Ok(())
            }
            VStmt::Return(_) => Err(()),
        }
    }

    fn render_nested_stmts(
        &mut self,
        stmts: &[crate::ir::VStmt],
        in_old: bool,
        out: &mut String,
    ) -> Result<(), ()> {
        let mut inner_locals = self.locals.clone();
        let mut sub = ContractRenderCtx {
            param_exprs: self.param_exprs,
            param_snapshots: self.param_snapshots,
            old_param_vars: self.old_param_vars,
            binder: self.binder,
            locals: inner_locals.clone(),
            pre_stmts: self.pre_stmts,
            post_stmts: out,
            next_id: self.next_id,
            ptr_bits: self.ptr_bits,
        };
        for st in stmts {
            sub.render_stmt(st, in_old, &mut inner_locals)?;
        }
        Ok(())
    }

    fn render_assign_target(
        &mut self,
        target: &crate::ir::AssignTarget,
        in_old: bool,
    ) -> Result<String, ()> {
        use crate::ir::AssignTarget;
        match target {
            AssignTarget::Var(name) => Ok(name.clone()),
            AssignTarget::Field { base, name } => {
                Ok(format!("{}.{name}", self.render_assign_target(base, in_old)?))
            }
            AssignTarget::Index { base, index } => {
                let b = self.render_assign_target(base, in_old)?;
                let i = self.render_expr(index, in_old)?;
                Ok(format!("{b}[{i}]"))
            }
        }
    }

    fn emit_dec_loop(
        &mut self,
        bytes: &VExpr,
        start: &VExpr,
        end: &VExpr,
        in_old: bool,
    ) -> Result<(String, String), ()> {
        let b = self.render_expr(bytes, in_old)?;
        let st = self.render_expr(start, in_old)?;
        let en = self.render_expr(end, in_old)?;
        let ok = self.fresh("__dec_ok");
        let val = self.fresh("__dec_val");
        let idx = self.fresh("__dc");
        let stmts = if in_old { &mut *self.pre_stmts } else { &mut *self.post_stmts };
        stmts.push_str(&format!(
            "    let mut {ok} = ({st}) <= ({en}) && ({en}) <= ({b}).len()\n    let mut {val} = 0u64\n    if {ok} {{ for {idx} in ({st})..({en}) {{ let __db = ({b})[{idx}]\n if __db < 48u8 || __db > 57u8 {{ {ok} = false }} else {{ let __dd = (__db - 48u8).to_u64()\n if {val} > (18446744073709551615u64 - __dd) / 10u64 {{ {ok} = false }} else {{ {val} = {val} * 10u64 + __dd }} }} }} }}\n"
        ));
        Ok((ok, val))
    }
}

fn render_pattern(pat: &crate::ir::VPattern, locals: &mut Vec<String>) -> Result<String, ()> {
    use crate::ir::VPattern;
    match pat {
        VPattern::Wildcard => Ok("_".to_owned()),
        VPattern::Bind(name) => {
            locals.push(name.clone());
            Ok(name.clone())
        }
        VPattern::Lit(v) => Ok(v.to_slime_literal()),
        VPattern::OptionSome(inner) => Ok(format!("Some({})", render_pattern(inner, locals)?)),
        VPattern::OptionNone => Ok("None".to_owned()),
        VPattern::ResultOk(inner) => Ok(format!("Ok({})", render_pattern(inner, locals)?)),
        VPattern::ResultErr(inner) => Ok(format!("Err({})", render_pattern(inner, locals)?)),
        VPattern::Enum {
            enum_name,
            variant,
            payload,
        } => {
            let head = if enum_name.is_empty() {
                format!(".{variant}")
            } else {
                format!("{enum_name}.{variant}")
            };
            if payload.is_empty() {
                Ok(head)
            } else {
                let mut parts = Vec::with_capacity(payload.len());
                for p in payload {
                    parts.push(render_pattern(p, locals)?);
                }
                Ok(format!("{head}({})", parts.join(", ")))
            }
        }
        VPattern::Struct { name, fields } => {
            let mut parts = Vec::with_capacity(fields.len());
            for (k, p) in fields {
                parts.push(format!("{k}: {}", render_pattern(p, locals)?));
            }
            Ok(format!("{name} {{ {} }}", parts.join(", ")))
        }
        VPattern::Tuple(ps) => {
            let mut parts = Vec::with_capacity(ps.len());
            for p in ps {
                parts.push(render_pattern(p, locals)?);
            }
            Ok(format!("({})", parts.join(", ")))
        }
    }
}
