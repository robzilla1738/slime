//! Zero-dependency SMT-LIB2 exporter for bounded model checking of finite-state
//! and integer-invariant protocols (`std.verify` backend, `T17`).

use std::fmt::Write as _;

/// SMT-LIB2 sort.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmtSort {
    Bool,
    Int,
    BitVec(u32),
}

impl SmtSort {
    pub fn render(self) -> String {
        match self {
            SmtSort::Bool => "Bool".to_owned(),
            SmtSort::Int => "Int".to_owned(),
            SmtSort::BitVec(w) => format!("(_ BitVec {w})"),
        }
    }
}

/// Typed SMT-LIB2 expression node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SmtExpr {
    Bool(bool),
    Int(i64),
    Var(String),
    Not(Box<SmtExpr>),
    And(Vec<SmtExpr>),
    Or(Vec<SmtExpr>),
    Implies(Box<SmtExpr>, Box<SmtExpr>),
    Eq(Box<SmtExpr>, Box<SmtExpr>),
    Le(Box<SmtExpr>, Box<SmtExpr>),
    Lt(Box<SmtExpr>, Box<SmtExpr>),
    Ge(Box<SmtExpr>, Box<SmtExpr>),
    Gt(Box<SmtExpr>, Box<SmtExpr>),
    Add(Box<SmtExpr>, Box<SmtExpr>),
}

impl SmtExpr {
    /// Renders this expression in canonical SMT-LIB2 s-expression syntax.
    pub fn render(&self) -> String {
        match self {
            SmtExpr::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
            SmtExpr::Int(v) if *v < 0 => format!("(- {})", v.unsigned_abs()),
            SmtExpr::Int(v) => v.to_string(),
            SmtExpr::Var(name) => name.clone(),
            SmtExpr::Not(x) => format!("(not {})", x.render()),
            SmtExpr::And(xs) if xs.is_empty() => "true".to_owned(),
            SmtExpr::And(xs) => format!(
                "(and {})",
                xs.iter().map(SmtExpr::render).collect::<Vec<_>>().join(" ")
            ),
            SmtExpr::Or(xs) if xs.is_empty() => "false".to_owned(),
            SmtExpr::Or(xs) => format!(
                "(or {})",
                xs.iter().map(SmtExpr::render).collect::<Vec<_>>().join(" ")
            ),
            SmtExpr::Implies(a, b) => format!("(=> {} {})", a.render(), b.render()),
            SmtExpr::Eq(a, b) => format!("(= {} {})", a.render(), b.render()),
            SmtExpr::Le(a, b) => format!("(<= {} {})", a.render(), b.render()),
            SmtExpr::Lt(a, b) => format!("(< {} {})", a.render(), b.render()),
            SmtExpr::Ge(a, b) => format!("(>= {} {})", a.render(), b.render()),
            SmtExpr::Gt(a, b) => format!("(> {} {})", a.render(), b.render()),
            SmtExpr::Add(a, b) => format!("(+ {} {})", a.render(), b.render()),
        }
    }
}

/// Complete SMT-LIB2 bounded model checking problem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmtProblem {
    pub logic: String,
    pub decls: Vec<(String, SmtSort)>,
    pub asserts: Vec<SmtExpr>,
    pub check_model: bool,
}

impl SmtProblem {
    pub fn new(logic: impl Into<String>) -> Self {
        Self {
            logic: logic.into(),
            decls: Vec::new(),
            asserts: Vec::new(),
            check_model: true,
        }
    }

    pub fn declare_const(&mut self, name: impl Into<String>, sort: SmtSort) {
        self.decls.push((name.into(), sort));
    }

    pub fn assert_expr(&mut self, expr: SmtExpr) {
        self.asserts.push(expr);
    }

    pub fn to_smtlib2(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "(set-logic {})", self.logic);
        for (name, sort) in &self.decls {
            let _ = writeln!(out, "(declare-const {name} {})", sort.render());
        }
        for a in &self.asserts {
            let _ = writeln!(out, "(assert {})", a.render());
        }
        out.push_str("(check-sat)\n");
        if self.check_model {
            out.push_str("(get-model)\n");
        }
        out
    }
}

/// Exports a bounded quorum-intersection safety query (`QF_LIA`) checking whether two
/// disjoint majorities can ever exist inside an `n`-node cluster (must be `unsat`).
pub fn export_quorum_intersection_bmc(nodes: i64) -> String {
    let mut p = SmtProblem::new("QF_LIA");
    p.declare_const("q1", SmtSort::Int);
    p.declare_const("q2", SmtSort::Int);
    p.declare_const("overlap", SmtSort::Int);
    p.assert_expr(SmtExpr::Gt(
        Box::new(SmtExpr::Var("q1".to_owned())),
        Box::new(SmtExpr::Int(nodes / 2)),
    ));
    p.assert_expr(SmtExpr::Gt(
        Box::new(SmtExpr::Var("q2".to_owned())),
        Box::new(SmtExpr::Int(nodes / 2)),
    ));
    p.assert_expr(SmtExpr::Le(
        Box::new(SmtExpr::Var("q1".to_owned())),
        Box::new(SmtExpr::Int(nodes)),
    ));
    p.assert_expr(SmtExpr::Le(
        Box::new(SmtExpr::Var("q2".to_owned())),
        Box::new(SmtExpr::Int(nodes)),
    ));
    p.assert_expr(SmtExpr::Le(
        Box::new(SmtExpr::Add(
            Box::new(SmtExpr::Var("q1".to_owned())),
            Box::new(SmtExpr::Var("q2".to_owned())),
        )),
        Box::new(SmtExpr::Add(
            Box::new(SmtExpr::Int(nodes)),
            Box::new(SmtExpr::Var("overlap".to_owned())),
        )),
    ));
    // Negated safety invariant: can overlap ever be <= 0?
    p.assert_expr(SmtExpr::Le(
        Box::new(SmtExpr::Var("overlap".to_owned())),
        Box::new(SmtExpr::Int(0)),
    ));
    p.to_smtlib2()
}
