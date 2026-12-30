//! Canonical normalization of bounded const-generic array length expressions.
//!
//! Reduces `+`, `-`, `*`, `/`, and `%` expressions over nonnegative integer
//! literals and const-generic parameters into a canonical sorted polynomial form
//! so algebraically equal lengths (`N + 1` vs `1 + N`, `N * 2` vs `N + N`,
//! `(N + 1) + 2` vs `N + 3`, `N + 0` vs `N`, `(N * 2) / 2` vs `N`) compare equal.

use std::collections::BTreeMap;

use crate::{ConstBinOp, ConstLenExpr};

/// Monomial represented as a sorted list of const-generic parameter indices.
/// The empty slice represents the constant term.
type Monomial = Vec<u32>;

/// Canonical form: either a normalized multivariate polynomial over `i128`
/// coefficients or a residual opaque expression (for non-constant-divisible `/` or `%`).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Poly {
    Terms(BTreeMap<Monomial, i128>),
    Opaque(Box<ConstLenExpr>),
}

impl Poly {
    fn constant(n: i128) -> Self {
        let mut terms = BTreeMap::new();
        if n != 0 {
            terms.insert(Vec::new(), n);
        }
        Self::Terms(terms)
    }

    fn param(idx: u32) -> Self {
        let mut terms = BTreeMap::new();
        terms.insert(vec![idx], 1);
        Self::Terms(terms)
    }

    fn as_const(&self) -> Option<i128> {
        match self {
            Self::Terms(terms) if terms.is_empty() => Some(0),
            Self::Terms(terms) if terms.len() == 1 => terms.get(&Vec::new()).copied(),
            _ => None,
        }
    }

    fn into_expr(self, names: &BTreeMap<u32, String>) -> ConstLenExpr {
        match self {
            Self::Opaque(expr) => *expr,
            Self::Terms(terms) => {
                if terms.is_empty() {
                    return ConstLenExpr::Lit(0);
                }
                let mut pos_parts: Vec<ConstLenExpr> = Vec::new();
                let mut neg_parts: Vec<ConstLenExpr> = Vec::new();
                for (mono, coeff) in terms {
                    let abs_coeff = coeff.unsigned_abs();
                    let term = build_term(&mono, abs_coeff, names);
                    if coeff >= 0 {
                        pos_parts.push(term);
                    } else {
                        neg_parts.push(term);
                    }
                }
                let mut acc = pos_parts
                    .into_iter()
                    .reduce(|a, b| ConstLenExpr::Binary {
                        op: ConstBinOp::Add,
                        lhs: Box::new(a),
                        rhs: Box::new(b),
                    })
                    .unwrap_or(ConstLenExpr::Lit(0));
                for neg in neg_parts {
                    acc = ConstLenExpr::Binary {
                        op: ConstBinOp::Sub,
                        lhs: Box::new(acc),
                        rhs: Box::new(neg),
                    };
                }
                acc
            }
        }
    }
}

fn build_term(mono: &[u32], abs_coeff: u128, names: &BTreeMap<u32, String>) -> ConstLenExpr {
    let mut factors: Vec<ConstLenExpr> = Vec::new();
    if mono.is_empty() || abs_coeff != 1 {
        factors.push(ConstLenExpr::Lit(abs_coeff as usize));
    }
    for &idx in mono {
        let name = names
            .get(&idx)
            .cloned()
            .unwrap_or_else(|| format!("__c{idx}"));
        factors.push(ConstLenExpr::Param(idx, name));
    }
    factors
        .into_iter()
        .reduce(|a, b| ConstLenExpr::Binary {
            op: ConstBinOp::Mul,
            lhs: Box::new(a),
            rhs: Box::new(b),
        })
        .unwrap_or(ConstLenExpr::Lit(0))
}

fn collect_param_names(expr: &ConstLenExpr, names: &mut BTreeMap<u32, String>) {
    match expr {
        ConstLenExpr::Lit(_) => {}
        ConstLenExpr::Param(idx, name) => {
            names.entry(*idx).or_insert_with(|| name.clone());
        }
        ConstLenExpr::Binary { lhs, rhs, .. } => {
            collect_param_names(lhs, names);
            collect_param_names(rhs, names);
        }
    }
}

fn validate_u32_nonneg(value: i128) -> Result<usize, &'static str> {
    if value < 0 {
        return Err("negative const array length");
    }
    u32::try_from(value)
        .map(|v| v as usize)
        .map_err(|_| "const array length must fit in u32")
}

fn add_terms(
    mut a: BTreeMap<Monomial, i128>,
    b: BTreeMap<Monomial, i128>,
    negate_b: bool,
) -> Result<Poly, &'static str> {
    for (mono, coeff) in b {
        let delta = if negate_b {
            coeff.checked_neg().ok_or("integer overflow in const array length")?
        } else {
            coeff
        };
        let entry = a.entry(mono).or_insert(0);
        let next = entry
            .checked_add(delta)
            .ok_or("integer overflow in const array length")?;
        *entry = next;
    }
    a.retain(|_, v| *v != 0);
    Ok(Poly::Terms(a))
}

fn to_poly(expr: &ConstLenExpr, names: &BTreeMap<u32, String>) -> Result<Poly, &'static str> {
    match expr {
        ConstLenExpr::Lit(n) => Ok(Poly::constant(*n as i128)),
        ConstLenExpr::Param(idx, _) => Ok(Poly::param(*idx)),
        ConstLenExpr::Binary { op, lhs, rhs } => {
            let l = to_poly(lhs, names)?;
            let r = to_poly(rhs, names)?;
            match op {
                ConstBinOp::Add | ConstBinOp::Sub => {
                    let negate = *op == ConstBinOp::Sub;
                    if let (Some(a), Some(b)) = (l.as_const(), r.as_const()) {
                        let out = if negate {
                            a.checked_sub(b)
                        } else {
                            a.checked_add(b)
                        }
                        .ok_or("integer overflow in const array length")?;
                        let _ = validate_u32_nonneg(out)?;
                        return Ok(Poly::constant(out));
                    }
                    match (l, r) {
                        (Poly::Terms(a), Poly::Terms(b)) => add_terms(a, b, negate),
                        (l, r) => Ok(Poly::Opaque(Box::new(ConstLenExpr::Binary {
                            op: *op,
                            lhs: Box::new(l.into_expr(names)),
                            rhs: Box::new(r.into_expr(names)),
                        }))),
                    }
                }
                ConstBinOp::Mul => {
                    if let (Some(a), Some(b)) = (l.as_const(), r.as_const()) {
                        let out = a
                            .checked_mul(b)
                            .ok_or("integer overflow in const array length")?;
                        let _ = validate_u32_nonneg(out)?;
                        return Ok(Poly::constant(out));
                    }
                    if l.as_const() == Some(0) || r.as_const() == Some(0) {
                        return Ok(Poly::constant(0));
                    }
                    match (l, r) {
                        (Poly::Terms(a), Poly::Terms(b)) => {
                            let mut out = BTreeMap::new();
                            for (ma, ca) in &a {
                                for (mb, cb) in &b {
                                    let mut prod = Vec::with_capacity(ma.len() + mb.len());
                                    prod.extend_from_slice(ma);
                                    prod.extend_from_slice(mb);
                                    prod.sort_unstable();
                                    let term = ca
                                        .checked_mul(*cb)
                                        .ok_or("integer overflow in const array length")?;
                                    let entry = out.entry(prod).or_insert(0i128);
                                    *entry = entry
                                        .checked_add(term)
                                        .ok_or("integer overflow in const array length")?;
                                }
                            }
                            out.retain(|_, v| *v != 0);
                            Ok(Poly::Terms(out))
                        }
                        (l, r) => Ok(Poly::Opaque(Box::new(ConstLenExpr::Binary {
                            op: ConstBinOp::Mul,
                            lhs: Box::new(l.into_expr(names)),
                            rhs: Box::new(r.into_expr(names)),
                        }))),
                    }
                }
                ConstBinOp::Div => {
                    if r.as_const() == Some(0) {
                        return Err("division by zero in const array length");
                    }
                    if let (Some(a), Some(b)) = (l.as_const(), r.as_const()) {
                        let out = a
                            .checked_div(b)
                            .ok_or("integer overflow in const array length")?;
                        let _ = validate_u32_nonneg(out)?;
                        return Ok(Poly::constant(out));
                    }
                    if let (Poly::Terms(mut a), Some(k)) = (l.clone(), r.as_const()) {
                        if k != 0 && a.values().all(|c| c % k == 0) {
                            for c in a.values_mut() {
                                *c /= k;
                            }
                            a.retain(|_, v| *v != 0);
                            return Ok(Poly::Terms(a));
                        }
                    }
                    Ok(Poly::Opaque(Box::new(ConstLenExpr::Binary {
                        op: ConstBinOp::Div,
                        lhs: Box::new(l.into_expr(names)),
                        rhs: Box::new(r.into_expr(names)),
                    })))
                }
                ConstBinOp::Rem => {
                    if r.as_const() == Some(0) {
                        return Err("remainder by zero in const array length");
                    }
                    if let (Some(a), Some(b)) = (l.as_const(), r.as_const()) {
                        let out = a
                            .checked_rem(b)
                            .ok_or("integer overflow in const array length")?;
                        let _ = validate_u32_nonneg(out)?;
                        return Ok(Poly::constant(out));
                    }
                    Ok(Poly::Opaque(Box::new(ConstLenExpr::Binary {
                        op: ConstBinOp::Rem,
                        lhs: Box::new(l.into_expr(names)),
                        rhs: Box::new(r.into_expr(names)),
                    })))
                }
            }
        }
    }
}

/// Normalizes `expr` into a canonical polynomial [`ConstLenExpr`], validating
/// division/remainder by zero, overflow, negative constants, and `u32` range.
pub fn normalize_const_len(expr: &ConstLenExpr) -> Result<ConstLenExpr, &'static str> {
    let mut names = BTreeMap::new();
    collect_param_names(expr, &mut names);
    let poly = to_poly(expr, &names)?;
    if let Some(n) = poly.as_const() {
        return Ok(ConstLenExpr::Lit(validate_u32_nonneg(n)?));
    }
    // Check that all coefficients fit within i128->usize safely (negative symbolic terms
    // are allowed as long as they are valid linear combinations like `2 * N - N` or `N - 1`).
    if let Poly::Terms(ref terms) = poly {
        for &coeff in terms.values() {
            if usize::try_from(coeff.unsigned_abs()).is_err() {
                return Err("const array length must fit in u32");
            }
        }
    }
    Ok(poly.into_expr(&names))
}

/// Returns `true` if `a` and `b` normalize to the exact same canonical const-length expression.
/// Parameter names are ignored during equality comparison; only parameter indices matter.
pub fn const_len_equiv(a: &ConstLenExpr, b: &ConstLenExpr) -> bool {
    match (normalize_const_len(a), normalize_const_len(b)) {
        (Ok(na), Ok(nb)) => const_len_eq_structural(&na, &nb),
        _ => false,
    }
}

/// Solves a single-variable linear const-length equation `expr == target` for `(param_idx, value)`.
pub fn solve_linear_const(expr: &ConstLenExpr, target: usize) -> Option<(u32, usize)> {
    let mut names = BTreeMap::new();
    collect_param_names(expr, &mut names);
    let Poly::Terms(terms) = to_poly(expr, &names).ok()? else {
        return None;
    };
    let mut param: Option<(u32, i128)> = None;
    let mut constant = 0i128;
    for (mono, coeff) in terms {
        match mono.as_slice() {
            [] => constant = coeff,
            [idx] if param.is_none() => param = Some((*idx, coeff)),
            _ => return None,
        }
    }
    let (idx, a) = param?;
    if a == 0 {
        return None;
    }
    let rhs = (target as i128).checked_sub(constant)?;
    if rhs % a != 0 {
        return None;
    }
    let val = validate_u32_nonneg(rhs / a).ok()?;
    Some((idx, val))
}

fn const_len_eq_structural(a: &ConstLenExpr, b: &ConstLenExpr) -> bool {
    match (a, b) {
        (ConstLenExpr::Lit(x), ConstLenExpr::Lit(y)) => x == y,
        (ConstLenExpr::Param(ix, _), ConstLenExpr::Param(iy, _)) => ix == iy,
        (
            ConstLenExpr::Binary { op: oa, lhs: la, rhs: ra },
            ConstLenExpr::Binary { op: ob, lhs: lb, rhs: rb },
        ) => oa == ob && const_len_eq_structural(la, lb) && const_len_eq_structural(ra, rb),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(i: u32, n: &str) -> ConstLenExpr {
        ConstLenExpr::Param(i, n.to_owned())
    }

    fn bin(op: ConstBinOp, l: ConstLenExpr, r: ConstLenExpr) -> ConstLenExpr {
        ConstLenExpr::Binary { op, lhs: Box::new(l), rhs: Box::new(r) }
    }

    #[test]
    fn normalizes_algebraic_identities_and_rejects_invalid_math() {
        let lit = ConstLenExpr::Lit;
        assert!(const_len_equiv(&bin(ConstBinOp::Add, p(0, "N"), lit(1)), &bin(ConstBinOp::Add, lit(1), p(0, "M"))));
        assert!(const_len_equiv(&bin(ConstBinOp::Mul, p(0, "N"), lit(2)), &bin(ConstBinOp::Add, p(0, "N"), p(0, "N"))));
        assert!(const_len_equiv(
            &bin(ConstBinOp::Add, bin(ConstBinOp::Add, p(0, "N"), lit(1)), lit(2)),
            &bin(ConstBinOp::Add, p(0, "N"), lit(3)),
        ));
        assert!(const_len_equiv(&bin(ConstBinOp::Add, p(0, "N"), lit(0)), &p(0, "N")));
        assert!(const_len_equiv(&bin(ConstBinOp::Sub, p(0, "N"), p(0, "N")), &lit(0)));
        assert!(const_len_equiv(
            &bin(ConstBinOp::Div, bin(ConstBinOp::Mul, p(0, "N"), lit(2)), lit(2)),
            &p(0, "N"),
        ));
        assert_eq!(normalize_const_len(&bin(ConstBinOp::Div, p(0, "N"), lit(0))), Err("division by zero in const array length"));
        assert_eq!(normalize_const_len(&bin(ConstBinOp::Sub, lit(1), lit(2))), Err("negative const array length"));
    }
}
