//! General inlining for synchronous same-package `for range` callback methods of the shape:
//! `func (r *T) Each(cb func(K, V) bool) *T { for k, v := range r.Items() { if !cb(k, v) { break } }; return r }`
//! Inlining at `Stmt::Expr` call sites preserves exact Go control flow and outer local mutations
//! without requiring shared-reference mutable closure capture.

use super::{map_go_type, safe_ident, Decl, Expr, FuncDecl, GoCtx, GoFile, GoType, Stmt};
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub(super) struct LoopCb {
    pub(super) recv_name: String,
    pub(super) range_expr: Expr,
    pub(super) elem_ty: String,
    pub(super) key_ty: String,
}

/// Scans a Go package for synchronous `for range` callback methods keyed by `(recv_type, method_name)`.
pub(super) fn collect_loop_cbs(file: &GoFile) -> BTreeMap<(String, String), LoopCb> {
    let mut out = BTreeMap::new();
    for d in &file.decls {
        let Decl::Func(f) = d else { continue };
        if let Some((rty, mname, cb)) = match_loop_cb(f) {
            out.insert((rty, mname), cb);
        }
    }
    out
}

fn match_loop_cb(f: &FuncDecl) -> Option<(String, String, LoopCb)> {
    let recv = f.receiver.as_ref()?;
    let [cb_param] = f.params.as_slice() else {
        return None;
    };
    let GoType::Func(cb_args, cb_res) = &cb_param.ty else {
        return None;
    };
    if cb_args.len() != 2 || !matches!(cb_res.as_slice(), [GoType::Named(n)] if n == "bool") {
        return None;
    }
    let body = f.body.as_deref()?;
    let loop_stmt = match body {
        [s @ Stmt::ForRange { .. }] => s,
        [s @ Stmt::ForRange { .. }, Stmt::Return(ret, _)]
            if ret.is_empty()
                || matches!(ret.as_slice(), [Expr::Ident(n, _)] if n == &recv.name) =>
        {
            s
        }
        _ => return None,
    };
    let Stmt::ForRange {
        key: Some(k),
        val: Some(v),
        expr,
        body: lbody,
        ..
    } = loop_stmt
    else {
        return None;
    };
    if !matches_cb_break_body(lbody, &cb_param.name, k, v) {
        return None;
    }
    let rty = safe_ident(&super::receiver_base_name(&recv.ty));
    let mname = safe_ident(&f.name);
    Some((
        rty,
        mname,
        LoopCb {
            recv_name: recv.name.clone(),
            range_expr: expr.clone(),
            key_ty: map_go_type(&cb_args[0]),
            elem_ty: map_go_type(&cb_args[1]),
        },
    ))
}

fn matches_cb_break_body(stmts: &[Stmt], cb: &str, k: &str, v: &str) -> bool {
    let is_cb_call = |e: &Expr| {
        matches!(e, Expr::Call(c, args, _)
            if matches!(c.as_ref(), Expr::Ident(n, _) if n == cb)
                && args.len() == 2
                && matches!(&args[0], Expr::Ident(a, _) if a == k)
                && matches!(&args[1], Expr::Ident(b, _) if b == v))
    };
    match stmts {
        [Stmt::ShortVar(names, rhs, _), Stmt::If {
            init: None,
            cond: Expr::Unary("!", inner, _),
            then_body,
            else_body,
            ..
        }] if names.len() == 1
            && rhs.len() == 1
            && is_cb_call(&rhs[0])
            && matches!(inner.as_ref(), Expr::Ident(n, _) if n == &names[0])
            && else_body.is_empty()
            && matches!(then_body.as_slice(), [Stmt::Break(_)]) =>
        {
            true
        }
        [Stmt::If {
            init: None,
            cond: Expr::Unary("!", inner, _),
            then_body,
            else_body,
            ..
        }] if is_cb_call(inner)
            && else_body.is_empty()
            && matches!(then_body.as_slice(), [Stmt::Break(_)]) =>
        {
            true
        }
        _ => false,
    }
}

fn subst_recv(e: &Expr, recv_name: &str, replacement: &Expr) -> Expr {
    match e {
        Expr::Ident(n, _) if n == recv_name => replacement.clone(),
        Expr::Selector(b, f, l) => Expr::Selector(Box::new(subst_recv(b, recv_name, replacement)), f.clone(), *l),
        Expr::Call(c, args, l) => Expr::Call(
            Box::new(subst_recv(c, recv_name, replacement)),
            args.iter().map(|a| subst_recv(a, recv_name, replacement)).collect(),
            *l,
        ),
        Expr::Index(b, i, l) => Expr::Index(
            Box::new(subst_recv(b, recv_name, replacement)),
            Box::new(subst_recv(i, recv_name, replacement)),
            *l,
        ),
        Expr::Slice(b, lo, hi, cap, l) => Expr::Slice(
            Box::new(subst_recv(b, recv_name, replacement)),
            lo.as_ref().map(|x| Box::new(subst_recv(x, recv_name, replacement))),
            hi.as_ref().map(|x| Box::new(subst_recv(x, recv_name, replacement))),
            *cap,
            *l,
        ),
        other => other.clone(),
    }
}

fn has_nested_loop_return(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|s| match s {
        Stmt::For { body, .. } | Stmt::ForRange { body, .. } => contains_return(body),
        Stmt::If { then_body, else_body, .. } => {
            has_nested_loop_return(then_body) || has_nested_loop_return(else_body)
        }
        Stmt::Block(b, _) => has_nested_loop_return(b),
        Stmt::Switch { cases, .. } => cases.iter().any(|c| has_nested_loop_return(&c.body)),
        _ => false,
    })
}

fn contains_return(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|s| match s {
        Stmt::Return(..) => true,
        Stmt::If { then_body, else_body, .. } => contains_return(then_body) || contains_return(else_body),
        Stmt::For { body, .. } | Stmt::ForRange { body, .. } | Stmt::Block(body, _) => contains_return(body),
        Stmt::Switch { cases, .. } => cases.iter().any(|c| contains_return(&c.body)),
        _ => false,
    })
}

fn all_returns_literal_bool(stmts: &[Stmt]) -> bool {
    stmts.iter().all(|s| match s {
        Stmt::Return(vals, _) => {
            matches!(vals.as_slice(), [Expr::Ident(n, _)] if n == "true" || n == "false")
        }
        Stmt::If { then_body, else_body, .. } => {
            all_returns_literal_bool(then_body) && all_returns_literal_bool(else_body)
        }
        Stmt::Block(b, _) => all_returns_literal_bool(b),
        Stmt::Switch { cases, .. } => cases.iter().all(|c| all_returns_literal_bool(&c.body)),
        _ => true,
    })
}

fn rewrite_cb_returns(stmts: &[Stmt], is_tail: bool) -> Vec<Stmt> {
    let mut out = Vec::with_capacity(stmts.len());
    let len = stmts.len();
    for (idx, s) in stmts.iter().enumerate() {
        let last = is_tail && idx + 1 == len;
        match s {
            Stmt::Return(vals, ln) => {
                if matches!(vals.as_slice(), [Expr::Ident(n, _)] if n == "false") {
                    out.push(Stmt::Break(*ln));
                } else if !last {
                    out.push(Stmt::Continue(*ln));
                }
            }
            Stmt::If { init, cond, then_body, else_body, line } => {
                out.push(Stmt::If {
                    init: init.clone(),
                    cond: cond.clone(),
                    then_body: rewrite_cb_returns(then_body, last),
                    else_body: rewrite_cb_returns(else_body, last),
                    line: *line,
                });
            }
            Stmt::Block(b, line) => {
                out.push(Stmt::Block(rewrite_cb_returns(b, last), *line));
            }
            Stmt::Switch { init, tag, type_bind, is_type_switch, cases, line } => {
                let ncases = cases
                    .iter()
                    .map(|c| super::super::ast::SwitchCase {
                        exprs: c.exprs.clone(),
                        body: rewrite_cb_returns(&c.body, last),
                    })
                    .collect();
                out.push(Stmt::Switch {
                    init: init.clone(),
                    tag: tag.clone(),
                    type_bind: type_bind.clone(),
                    is_type_switch: *is_type_switch,
                    cases: ncases,
                    line: *line,
                });
            }
            other => out.push(other.clone()),
        }
    }
    out
}

impl GoCtx {
    pub(super) fn try_inline_loop_cb(&mut self, expr: &Expr, line: usize) -> bool {
        let Expr::Call(callee, args, _) = expr else {
            return false;
        };
        let (Expr::Selector(recv, meth, _), [Expr::FuncLit { params, results, body, .. }]) =
            (callee.as_ref(), args.as_slice())
        else {
            return false;
        };
        if params.len() != 2
            || !matches!(results.as_slice(), [r] if matches!(&r.ty, GoType::Named(n) if n == "bool"))
        {
            return false;
        }
        if has_nested_loop_return(body) || !all_returns_literal_bool(body) {
            return false;
        }
        let Some(rty) = self.resolve_receiver_type(recv) else {
            return false;
        };
        let Some(cb) = self.loop_cbs.get(&(rty, safe_ident(meth))).cloned() else {
            return false;
        };
        let range_src = subst_recv(&cb.range_expr, &cb.recv_name, recv);
        let src_tmp = self.next_tmp("cbs");
        let idx_tmp = self.next_tmp("cbi");
        let src_expr = self.render_expr(&range_src, None);
        let k_name = safe_ident(&params[0].name);
        let v_name = safe_ident(&params[1].name);
        let rewritten = rewrite_cb_returns(body, true);
        let mut scope = BTreeMap::new();
        self.em.writeln("{");
        self.em.indent += 1;
        self.em.writeln(&format!("let {src_tmp} = {src_expr}"));
        self.em.writeln(&format!("for {idx_tmp} in 0usize..{src_tmp}.len() {{"));
        self.em.indent += 1;
        if k_name != "_" {
            let k_val = if cb.key_ty == "i64" {
                format!("{idx_tmp}.to_i64()")
            } else {
                idx_tmp.clone()
            };
            self.em.writeln(&format!("let {k_name}: {} = {k_val}", cb.key_ty));
            scope.insert(k_name, cb.key_ty.clone());
        }
        if v_name != "_" {
            self.em.writeln(&format!("let {v_name}: {} = {src_tmp}[{idx_tmp}]", cb.elem_ty));
            scope.insert(v_name, cb.elem_ty.clone());
        }
        self.local_types.push(scope);
        self.closure_ret_types.push(BTreeMap::new());
        let saved_posts = std::mem::replace(&mut self.for_posts, vec![None]);
        self.emit_stmts(&rewritten);
        self.for_posts = saved_posts;
        self.closure_ret_types.pop();
        self.local_types.pop();
        self.em.indent -= 1;
        self.em.writeln("}");
        self.em.indent -= 1;
        self.em.writeln("}");
        let _ = line;
        true
    }
}
