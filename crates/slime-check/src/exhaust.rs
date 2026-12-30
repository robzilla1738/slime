//! Pattern matrix exhaustiveness. Specializing one constructor turns its payload
//! into new columns. Keep columns in the same row so (true, true) and (false,
//! false) cannot accidentally cover the two missing cross-products.

use slime_diagnostics::{Diagnostic, Span};
use slime_hir::{
    BuiltinSym, DefId, HirEnumPatPayload as Payload, HirExprKind, HirField, HirMatchArm, HirModule,
    HirPattern, HirPatternKind as Pat, HirStructPatField, HirType, HirVariantKind, PointerWidth,
    Resolution,
};
use slime_syntax::ast::Literal;

use crate::ty::{subst_ty, Ty};

// None denotes a wildcard, including every implicit field of a wildcard product.
type Cell<'a> = Option<&'a HirPattern>;
type Row<'a> = Vec<Cell<'a>>;

#[derive(PartialEq)]
enum Tag {
    Bool(bool),
    Int(i128),
    Builtin(BuiltinSym),
    Variant(DefId, usize),
    Struct(DefId),
    Tuple,
    Array,
    Other,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Form {
    Unit,
    Tuple,
    Record,
}

type Fields<'a> = Vec<(Option<&'a str>, Ty)>;

struct Case<'a> {
    form: Form,
    tag: Tag,
    label: &'a str,
    fields: Fields<'a>,
}

impl<'a> Case<'a> {
    fn unit(tag: Tag, label: &'a str) -> Self {
        Self {
            tag,
            label,
            form: Form::Unit,
            fields: vec![],
        }
    }

    fn positional(tag: Tag, label: &'a str, types: impl IntoIterator<Item = Ty>) -> Self {
        Self {
            tag,
            label,
            form: Form::Tuple,
            fields: types.into_iter().map(|t| (None, t)).collect(),
        }
    }

    fn record(
        tag: Tag,
        label: &'a str,
        fields: &'a [HirField],
        lower: impl Fn(&HirType) -> Ty,
    ) -> Self {
        Self {
            tag,
            label,
            form: Form::Record,
            fields: fields
                .iter()
                .map(|f| (Some(f.name.as_str()), lower(&f.ty)))
                .collect(),
        }
    }

    fn description(&self) -> String {
        match self.tag {
            Tag::Variant(..) => format!(".{}", self.label),
            Tag::Builtin(_) if !self.fields.is_empty() => format!("{}(_)", self.label),
            _ => self.label.to_owned(),
        }
    }

    fn resolves(&self, res: &Resolution) -> bool {
        match res {
            Resolution::Variant(id, i) => self.tag == Tag::Variant(*id, *i),
            Resolution::Def(id) => self.tag == Tag::Struct(*id),
            Resolution::Builtin(b) => self.tag == Tag::Builtin(*b),
            _ => false,
        }
    }

    fn matches_constructor(&self, pattern: &Pat) -> bool {
        match pattern {
            Pat::Path(res, segs) | Pat::TupleStruct { res, segments: segs, .. } | Pat::Struct { res, segments: segs, .. } => {
                if let Resolution::Builtin(
                    b @ (BuiltinSym::RecvState
                    | BuiltinSym::SendOwnedResult
                    | BuiltinSym::RecvWaitResult
                    | BuiltinSym::SendWaitResult
                    | BuiltinSym::WaitEvent
                    | BuiltinSym::IoError
                    | BuiltinSym::DbError),
                ) = res
                {
                    return self.tag == Tag::Builtin(*b)
                        && segs.get(1).is_some_and(|v| v == self.label);
                }
                self.resolves(res)
            }
            Pat::EnumShorthand { name, .. } => {
                matches!(self.tag, Tag::Variant(..) | Tag::Builtin(_)) && name == self.label
            }
            _ => false,
        }
    }

    fn named_fields<'p>(&self, fields: &'p [HirStructPatField]) -> Row<'p> {
        self.fields
            .iter()
            .map(|(name, _)| {
                fields
                    .iter()
                    .find(|f| Some(f.name.as_str()) == *name)
                    .and_then(|f| f.pattern.as_ref())
            })
            .collect()
    }
}

struct Matrix<'a, 'f> {
    hir: &'a HirModule,
    lower: &'f dyn Fn(&HirType) -> Ty,
    width: PointerWidth,
}

/// Binding and coverage must agree on the constructor's identity and substituted field types.
pub(crate) fn constructor_fields<'a>(
    hir: &'a HirModule,
    ty: &Ty,
    pattern: &Pat,
    width: PointerWidth,
    lower: &dyn Fn(&HirType) -> Ty,
) -> Option<(Form, Fields<'a>)> {
    let matrix = Matrix { hir, lower, width };
    let case = matrix.cases(ty, &[]).into_iter()
        .find(|case| case.matches_constructor(pattern))?;
    Some((case.form, case.fields))
}

pub(crate) fn is_irrefutable(
    hir: &HirModule,
    ty: &Ty,
    pattern: &HirPattern,
    width: PointerWidth,
    lower: &dyn Fn(&HirType) -> Ty,
) -> bool {
    let matrix = Matrix { hir, lower, width };
    let rows = expand_heads(vec![vec![Some(pattern)]]);
    matrix.cases(ty, &rows).iter().all(|case| matrix.covered(case, &rows, &[]))
}

#[derive(Clone, Copy)]
enum ArmCell<'p> {
    Discard,
    Capture,
    Pat(&'p HirPattern),
}

/// Returns a human-readable type name if `arm_pat` discards any `@linear` value
/// not already covered by `prior_unguarded` match arms.
pub(crate) fn arm_discards_linear(
    hir: &HirModule,
    ty: &Ty,
    arm_pat: &HirPattern,
    prior_unguarded: &[&HirPattern],
    width: PointerWidth,
    lower: &dyn Fn(&HirType) -> Ty,
) -> Option<String> {
    let matrix = Matrix { hir, lower, width };
    let arm_row = vec![ArmCell::Pat(arm_pat)];
    let tys = vec![ty.clone()];
    let prior_rows: Vec<Row<'_>> = prior_unguarded.iter().map(|p| vec![Some(*p)]).collect();
    matrix.row_discards_linear(arm_row, tys, prior_rows, 0)
}

/// Returns a human-readable type name if the `else` complement of `let pat = ... else { ... }`
/// silently discards an uncovered `@linear` variant of `ty`.
pub(crate) fn complement_discards_linear(
    hir: &HirModule,
    ty: &Ty,
    pattern: &HirPattern,
    width: PointerWidth,
    lower: &dyn Fn(&HirType) -> Ty,
) -> Option<String> {
    let matrix = Matrix { hir, lower, width };
    let prior_rows = vec![vec![Some(pattern)]];
    matrix.row_discards_linear(vec![ArmCell::Discard], vec![ty.clone()], prior_rows, 0)
}

/// Guards can reject a matching input, so they never contribute coverage.
pub(crate) fn check_match_exhaustiveness(
    hir: &HirModule,
    ty: &Ty,
    arms: &[HirMatchArm],
    span: Span,
    width: PointerWidth,
    lower: &dyn Fn(&HirType) -> Ty,
) -> Option<Diagnostic> {
    if matches!(ty, Ty::Error | Ty::Never | Ty::Infer(_)) {
        return None;
    }
    let rows = arms
        .iter()
        .filter(|arm| arm.guard.is_none())
        .map(|arm| vec![Some(&arm.pattern)])
        .collect();
    let matrix = Matrix { hir, lower, width };
    let rows = expand_heads(rows);
    if rows.iter().any(|row| row[0].is_none()) {
        return None;
    }
    let missing = matrix
        .cases(ty, &rows)
        .into_iter()
        .filter(|case| !matrix.covered(case, &rows, &[]))
        .map(|case| case.description())
        .collect::<Vec<_>>();
    if missing.is_empty() {
        return None;
    }
    let missing = if missing[0] == "_" {
        "_".to_owned()
    } else {
        missing.join(", ")
    };
    Some(
        Diagnostic::error(format!(
            "non-exhaustive `match`: missing pattern(s) {missing}"
        ))
        .with_code("E0312")
        .with_primary(span, format!("uncovered case(s): {missing}"))
        .with_help("add the missing arms or a wildcard `_ => ...` arm"),
    )
}

// Expand alternatives only when their column is selected. In particular, avoid
// precomputing the Cartesian product of or-patterns inside tuple fields.
fn expand_heads(rows: Vec<Row<'_>>) -> Vec<Row<'_>> {
    fn expand<'p>(head: Cell<'p>, tail: &[Cell<'p>], out: &mut Vec<Row<'p>>) {
        match head.map(|p| &p.kind) {
            Some(Pat::Or(alts)) => {
                for alt in alts {
                    expand(Some(alt), tail, out);
                }
            }
            Some(Pat::Binding { subpattern, .. }) => expand(subpattern.as_deref(), tail, out),
            _ => {
                let cell = head.filter(|p| !matches!(p.kind, Pat::Wildcard | Pat::Error));
                out.push(std::iter::once(cell).chain(tail.iter().copied()).collect());
            }
        }
    }
    let mut out = Vec::new();
    for row in rows {
        expand(row[0], &row[1..], &mut out);
    }
    out
}

impl<'a> Matrix<'a, '_> {
    fn cases(&self, ty: &Ty, rows: &[Row<'_>]) -> Vec<Case<'a>> {
        use BuiltinSym as B;
        match ty {
            Ty::View(inner) | Ty::MutView(inner) => {
                let is_mut = matches!(ty, Ty::MutView(_));
                let mut cases = self.cases(inner, rows);
                for case in &mut cases {
                    for (_, fty) in &mut case.fields {
                        if !fty.is_copy(self.hir) {
                            let inner_f = std::mem::replace(fty, Ty::Error);
                            *fty = if is_mut {
                                Ty::MutView(Box::new(inner_f))
                            } else {
                                Ty::View(Box::new(inner_f))
                            };
                        }
                    }
                }
                cases
            }
            Ty::Bool => vec![
                Case::unit(Tag::Bool(true), "true"),
                Case::unit(Tag::Bool(false), "false"),
            ],
            Ty::Option(t) => vec![
                Case::positional(Tag::Builtin(B::Some), "Some", [*t.clone()]),
                Case::unit(Tag::Builtin(B::None), "None"),
            ],
            Ty::Result(t, e) => vec![
                Case::positional(Tag::Builtin(B::Ok), "Ok", [*t.clone()]),
                Case::positional(Tag::Builtin(B::Err), "Err", [*e.clone()]),
            ],
            Ty::FmtError => vec![Case::unit(Tag::Builtin(B::FmtError), "BufferTooSmall")],
            Ty::RecvState(t) => vec![
                Case::positional(Tag::Builtin(B::RecvState), "Item", [*t.clone()]),
                Case::unit(Tag::Builtin(B::RecvState), "Empty"),
                Case::unit(Tag::Builtin(B::RecvState), "Closed"),
            ],
            Ty::SendOwnedResult(t) => vec![
                Case::unit(Tag::Builtin(B::SendOwnedResult), "Ok"),
                Case::positional(Tag::Builtin(B::SendOwnedResult), "Full", [*t.clone()]),
                Case::positional(Tag::Builtin(B::SendOwnedResult), "Closed", [*t.clone()]),
            ],
            Ty::RecvWaitResult(t) => vec![
                Case::positional(Tag::Builtin(B::RecvWaitResult), "Item", [*t.clone()]),
                Case::unit(Tag::Builtin(B::RecvWaitResult), "Closed"),
                Case::unit(Tag::Builtin(B::RecvWaitResult), "TimedOut"),
                Case::unit(Tag::Builtin(B::RecvWaitResult), "Cancelled"),
            ],
            Ty::SendWaitResult(t) => vec![
                Case::unit(Tag::Builtin(B::SendWaitResult), "Ok"),
                Case::positional(Tag::Builtin(B::SendWaitResult), "Closed", [*t.clone()]),
                Case::positional(Tag::Builtin(B::SendWaitResult), "TimedOut", [*t.clone()]),
                Case::positional(Tag::Builtin(B::SendWaitResult), "Cancelled", [*t.clone()]),
            ],
            Ty::WaitEvent(t) => vec![
                Case::positional(Tag::Builtin(B::WaitEvent), "Visitor", [Ty::BuiltinHandle(crate::ty::HandleKind::TcpStream)]),
                Case::positional(Tag::Builtin(B::WaitEvent), "Ready", [Ty::VecList(Box::new(Ty::Int(crate::ty::IntTy::Usize)))]),
                Case::positional(Tag::Builtin(B::WaitEvent), "Message", [*t.clone()]),
                Case::unit(Tag::Builtin(B::WaitEvent), "TimeUp"),
            ],
            Ty::IoError => [
                "NotFound", "AlreadyExists", "PermissionDenied", "WouldBlock",
                "ConnectionRefused", "ConnectionReset", "NoSpace", "Io",
                "InvalidInput", "NotSupported", "TimedOut", "Cancelled",
                "Eof", "LimitExceeded", "Closed", "StaleHandle", "PathEscape", "Other",
            ]
            .into_iter()
            .map(|n| Case::unit(Tag::Builtin(B::IoError), n))
            .collect(),
            Ty::DbError => [
                "Busy", "Locked", "Constraint", "UniqueConflict", "NullViolation",
                "RangeError", "NoSpace", "Io", "CommitUncertain", "SchemaMismatch",
                "InvalidSql", "ActiveStatements", "FinalizedHandle", "StaleHandle",
                "TxAlreadyClosed", "Cancelled", "TimedOut", "PermissionDenied", "Other",
            ]
            .into_iter()
            .map(|n| Case::unit(Tag::Builtin(B::DbError), n))
            .collect(),
            Ty::Named(id, args) => {
                let lower = |t: &HirType| subst_ty(&(self.lower)(t), args);
                if let Some(e) = self.hir.enums.get(id) {
                    return e
                        .variants
                        .iter()
                        .enumerate()
                        .map(|(i, v)| {
                            let tag = Tag::Variant(*id, i);
                            match &v.kind {
                                HirVariantKind::Unit => Case::unit(tag, &v.name),
                                HirVariantKind::Tuple(ts) => {
                                    Case::positional(tag, &v.name, ts.iter().map(lower))
                                }
                                HirVariantKind::Struct(fs) => Case::record(tag, &v.name, fs, lower),
                            }
                        })
                        .collect();
                }
                if let Some(s) = self.hir.structs.get(id) {
                    return vec![Case::record(Tag::Struct(*id), "_", &s.fields, lower)];
                }
                vec![Case::unit(Tag::Other, "_")]
            }
            Ty::Tuple(ts) => vec![Case::positional(Tag::Tuple, "_", ts.clone())],
            Ty::Unit => vec![Case::unit(Tag::Tuple, "_")],
            // Never allocate columns based on an untrusted dimension alone.
            Ty::Array(t, Some(crate::ty::ConstLen::Value(n)))
                if rows.iter().any(
                    |r| matches!(r[0].map(|p|&p.kind),Some(Pat::Slice(ps)) if ps.len()==*n),
                ) =>
            {
                vec![Case::positional(Tag::Array, "_", vec![*t.clone(); *n])]
            }
            Ty::Int(t) => {
                // Coverage is constant between adjacent pattern endpoints. Test
                // one representative per interval, even for a full u64 domain.
                let bits = t.bits(self.width);
                let limit = 1i128 << (bits - u32::from(t.is_signed()));
                let min = if t.is_signed() { -limit } else { 0 };
                let mut starts = vec![min];
                for p in rows.iter().filter_map(|r| r[0]) {
                    if let Some((start, end)) = self.interval(p) {
                        starts.extend([start, end].into_iter().filter(|x| *x >= min && *x < limit));
                    }
                }
                starts.sort_unstable();
                starts.dedup();
                starts
                    .into_iter()
                    .map(|n| Case::unit(Tag::Int(n), "_"))
                    .collect()
            }
            Ty::Never => vec![],
            _ => vec![Case::unit(Tag::Other, "_")],
        }
    }

    fn integer(&self, pat: &HirPattern) -> Option<i128> {
        match &pat.kind {
            Pat::Literal {
                lit: Literal::Int { text, base, .. },
                negated,
            } => {
                let n = u64::from_str_radix(&text.replace('_', ""), base.radix()).ok()? as i128;
                Some(if *negated { -n } else { n })
            }
            Pat::Path(Resolution::Def(did), _) => self.hir.consts.get(did)?.integer,
            _ => None,
        }
    }

    fn interval(&self, pat: &HirPattern) -> Option<(i128, i128)> {
        if let Pat::Range { start, end, inclusive } = &pat.kind {
            let lo = match start { Some(p) => self.integer(p)?, None => i128::MIN };
            let hi = match end {
                Some(p) => self.integer(p)? + i128::from(*inclusive),
                None => i128::MAX,
            };
            return Some((lo, hi));
        }
        self.integer(pat).map(|n| (n, n + 1))
    }

    fn specialize<'p>(&self, case: &Case<'_>, head: Cell<'p>) -> Option<Row<'p>> {
        let Some(p) = head else {
            return Some(vec![None; case.fields.len()]);
        };
        if let Tag::Int(n) = case.tag {
            let (start, end) = self.interval(p)?;
            return (start <= n && n < end).then(Vec::new);
        }
        let args = match &p.kind {
            Pat::Literal {
                lit: Literal::Bool(b),
                ..
            } if case.tag == Tag::Bool(*b) => vec![],
            Pat::Path(Resolution::Def(did), _) if matches!(case.tag, Tag::Bool(_)) => {
                let value = self.hir.consts.get(did)?.value.as_ref()?;
                let HirExprKind::Literal(Literal::Bool(b)) = value.kind else {
                    return None;
                };
                if case.tag != Tag::Bool(b) {
                    return None;
                }
                vec![]
            }
            Pat::Path(..) if case.matches_constructor(&p.kind) => vec![],
            Pat::Tuple(fields) if case.tag == Tag::Tuple => positional(fields),
            Pat::Slice(fields) if case.tag == Tag::Array => positional(fields),
            Pat::TupleStruct { fields, .. } if case.matches_constructor(&p.kind) => positional(fields),
            Pat::Struct { fields, .. } if case.matches_constructor(&p.kind) => case.named_fields(fields),
            Pat::EnumShorthand { payload, .. } if case.matches_constructor(&p.kind) => {
                match payload {
                    Payload::Unit => vec![],
                    Payload::Tuple(fields) => positional(fields),
                    Payload::Struct { fields, .. } => case.named_fields(fields),
                }
            }
            _ => return None,
        };
        (args.len() == case.fields.len()).then_some(args)
    }

    fn row_discards_linear(
        &self,
        arm_row: Vec<ArmCell<'_>>,
        tys: Vec<Ty>,
        prior_rows: Vec<Row<'_>>,
        depth: usize,
    ) -> Option<String> {
        if depth > 32 {
            return arm_row
                .iter()
                .zip(tys)
                .find(|(cell, t)| !matches!(cell, ArmCell::Capture) && t.is_linear(self.hir))
                .map(|(_, t)| t.display(self.hir));
        }
        // Expand `Or` and `@` subpatterns in arm columns first.
        for (i, cell) in arm_row.iter().enumerate() {
            if let ArmCell::Pat(p) = cell {
                match &p.kind {
                    Pat::Wildcard | Pat::Error => {
                        let mut next = arm_row;
                        next[i] = ArmCell::Discard;
                        return self.row_discards_linear(next, tys, prior_rows, depth);
                    }
                    Pat::Binding { subpattern: None, .. } => {
                        let mut next = arm_row;
                        next[i] = ArmCell::Capture;
                        return self.row_discards_linear(next, tys, prior_rows, depth);
                    }
                    Pat::Binding { subpattern: Some(sub), .. } => {
                        let mut next = arm_row;
                        next[i] = ArmCell::Pat(sub);
                        return self.row_discards_linear(next, tys, prior_rows, depth);
                    }
                    Pat::Or(alts) => {
                        for alt in alts {
                            let mut next = arm_row.clone();
                            next[i] = ArmCell::Pat(alt);
                            if let Some(hit) = self.row_discards_linear(
                                next,
                                tys.clone(),
                                prior_rows.clone(),
                                depth + 1,
                            ) {
                                return Some(hit);
                            }
                        }
                        return None;
                    }
                    _ => {}
                }
            }
        }
        // Specialize any remaining constructor/literal/range column in `arm_row`.
        if let Some(i) = arm_row.iter().position(|c| matches!(c, ArmCell::Pat(_))) {
            let ArmCell::Pat(pat) = arm_row[i] else {
                unreachable!()
            };
            let single_row = [vec![Some(pat)]];
            let cases = self.cases(&tys[i], &single_row);
            for case in cases {
                let Some(arm_sub) = self.specialize_arm_case(&case, pat) else {
                    continue;
                };
                let mut next_prior = Vec::new();
                let mut expanded_prior = Vec::new();
                for row in &prior_rows {
                    expand_col(row, i, &mut expanded_prior);
                }
                for row in expanded_prior {
                    if let Some(mut psub) = self.specialize(&case, row[i]) {
                        let mut new_row = Vec::with_capacity(row.len() - 1 + psub.len());
                        new_row.extend_from_slice(&row[..i]);
                        new_row.append(&mut psub);
                        new_row.extend_from_slice(&row[i + 1..]);
                        next_prior.push(new_row);
                    }
                }
                let mut next_arm = Vec::with_capacity(arm_row.len() - 1 + arm_sub.len());
                next_arm.extend_from_slice(&arm_row[..i]);
                next_arm.extend(arm_sub);
                next_arm.extend_from_slice(&arm_row[i + 1..]);

                let mut next_tys = Vec::with_capacity(tys.len() - 1 + case.fields.len());
                next_tys.extend_from_slice(&tys[..i]);
                next_tys.extend(case.fields.iter().map(|(_, t)| t.clone()));
                next_tys.extend_from_slice(&tys[i + 1..]);

                if let Some(hit) = self.row_discards_linear(next_arm, next_tys, next_prior, depth + 1)
                {
                    return Some(hit);
                }
            }
            return None;
        }
        // Only `Discard` / `Capture` columns remain.
        let discard_mask: Vec<bool> = arm_row
            .iter()
            .map(|c| matches!(c, ArmCell::Discard))
            .collect();
        self.uncovered_linear(&tys, &discard_mask, prior_rows, None, depth)
    }

    fn specialize_arm_case<'p>(&self, case: &Case<'_>, pat: &'p HirPattern) -> Option<Vec<ArmCell<'p>>> {
        if let Tag::Int(n) = case.tag {
            let (start, end) = self.interval(pat)?;
            return (start <= n && n < end).then(Vec::new);
        }
        let args = match &pat.kind {
            Pat::Literal { lit: Literal::Bool(b), .. } if case.tag == Tag::Bool(*b) => vec![],
            Pat::Path(Resolution::Def(did), _) if matches!(case.tag, Tag::Bool(_)) => {
                let value = self.hir.consts.get(did)?.value.as_ref()?;
                let HirExprKind::Literal(Literal::Bool(b)) = value.kind else {
                    return None;
                };
                if case.tag != Tag::Bool(b) {
                    return None;
                }
                vec![]
            }
            Pat::Path(..) if case.matches_constructor(&pat.kind) => vec![],
            Pat::Tuple(fields) if case.tag == Tag::Tuple => {
                fields.iter().map(ArmCell::Pat).collect()
            }
            Pat::Slice(fields) if case.tag == Tag::Array => {
                fields.iter().map(ArmCell::Pat).collect()
            }
            Pat::TupleStruct { fields, .. } if case.matches_constructor(&pat.kind) => {
                fields.iter().map(ArmCell::Pat).collect()
            }
            Pat::Struct { fields, .. } if case.matches_constructor(&pat.kind) => {
                self.arm_named_fields(case, fields)
            }
            Pat::EnumShorthand { payload, .. } if case.matches_constructor(&pat.kind) => {
                match payload {
                    Payload::Unit => vec![],
                    Payload::Tuple(fields) => fields.iter().map(ArmCell::Pat).collect(),
                    Payload::Struct { fields, .. } => self.arm_named_fields(case, fields),
                }
            }
            _ => return None,
        };
        (args.len() == case.fields.len()).then_some(args)
    }

    fn arm_named_fields<'p>(
        &self,
        case: &Case<'_>,
        fields: &'p [HirStructPatField],
    ) -> Vec<ArmCell<'p>> {
        case.fields
            .iter()
            .map(|(name, _)| match fields.iter().find(|f| Some(f.name.as_str()) == *name) {
                Some(f) if f.shorthand_local.is_some() => ArmCell::Capture,
                Some(f) => f.pattern.as_ref().map_or(ArmCell::Discard, ArmCell::Pat),
                None => ArmCell::Discard,
            })
            .collect()
    }

    fn is_direct_linear(&self, ty: &Ty) -> bool {
        match ty {
            Ty::BuiltinHandle(_) | Ty::WaitEvent(_) => true,
            Ty::Named(id, _) => self.hir.def(*id).is_some_and(|d| d.attrs.is_linear),
            _ => false,
        }
    }

    fn uncovered_linear(
        &self,
        tys: &[Ty],
        discard_mask: &[bool],
        prior_rows: Vec<Row<'_>>,
        forced: Option<String>,
        depth: usize,
    ) -> Option<String> {
        let candidate = forced.clone().or_else(|| {
            tys.iter()
                .zip(discard_mask)
                .find(|(t, d)| **d && t.is_linear(self.hir))
                .map(|(t, _)| t.display(self.hir))
        });
        let candidate = candidate?;
        if prior_rows.is_empty() {
            return Some(candidate);
        }
        if depth > 32 {
            return Some(candidate);
        }
        if prior_rows.iter().any(|r| r.iter().all(Option::is_none)) {
            return None;
        }
        let c = (0..tys.len()).find(|&col| prior_rows.iter().any(|r| r[col].is_some()))?;
        let mut expanded_prior = Vec::new();
        for row in &prior_rows {
            expand_col(row, c, &mut expanded_prior);
        }
        if expanded_prior.iter().any(|r| r.iter().all(Option::is_none)) {
            return None;
        }
        let next_forced = if forced.is_some() {
            forced
        } else if discard_mask[c] && self.is_direct_linear(&tys[c]) {
            Some(tys[c].display(self.hir))
        } else {
            None
        };
        let col_rows: Vec<Row<'_>> = expanded_prior.iter().map(|r| vec![r[c]]).collect();
        for case in self.cases(&tys[c], &col_rows) {
            let mut next_prior = Vec::new();
            for row in &expanded_prior {
                if let Some(mut psub) = self.specialize(&case, row[c]) {
                    let mut new_row = Vec::with_capacity(row.len() - 1 + psub.len());
                    new_row.extend_from_slice(&row[..c]);
                    new_row.append(&mut psub);
                    new_row.extend_from_slice(&row[c + 1..]);
                    next_prior.push(new_row);
                }
            }
            let mut next_tys = Vec::with_capacity(tys.len() - 1 + case.fields.len());
            next_tys.extend_from_slice(&tys[..c]);
            next_tys.extend(case.fields.iter().map(|(_, t)| t.clone()));
            next_tys.extend_from_slice(&tys[c + 1..]);

            let mut next_discard = Vec::with_capacity(discard_mask.len() - 1 + case.fields.len());
            next_discard.extend_from_slice(&discard_mask[..c]);
            next_discard.extend(std::iter::repeat(discard_mask[c]).take(case.fields.len()));
            next_discard.extend_from_slice(&discard_mask[c + 1..]);

            if let Some(hit) = self.uncovered_linear(
                &next_tys,
                &next_discard,
                next_prior,
                next_forced.clone(),
                depth + 1,
            ) {
                return Some(hit);
            }
        }
        None
    }

    fn covered(&self, case: &Case<'_>, rows: &[Row<'_>], tail: &[Ty]) -> bool {
        let mut next = Vec::new();
        for row in rows {
            if let Some(mut fields) = self.specialize(case, row[0]) {
                fields.extend_from_slice(&row[1..]);
                if fields.iter().all(Option::is_none) {
                    return true;
                }
                next.push(fields);
            }
        }
        if next.is_empty() {
            return false;
        }
        let types: Vec<_> = case
            .fields
            .iter()
            .map(|(_, t)| t.clone())
            .chain(tail.iter().cloned())
            .collect();
        // Drop unconstrained columns before branching. A product of N ignored
        // booleans takes one pass, not 2^N recursive checks.
        let mut remaining = &types[..];
        loop {
            next = expand_heads(next);
            if next.iter().any(|r| r.iter().all(Option::is_none)) {
                return true;
            }
            if next.iter().any(|r| r[0].is_some()) {
                break;
            }
            for r in &mut next {
                r.remove(0);
            }
            remaining = &remaining[1..];
        }
        self.cases(&remaining[0], &next)
            .iter()
            .all(|c| self.covered(c, &next, &remaining[1..]))
    }
}

fn expand_col<'p>(row: &Row<'p>, col: usize, out: &mut Vec<Row<'p>>) {
    match row[col].map(|p| &p.kind) {
        Some(Pat::Or(alts)) => {
            for alt in alts {
                let mut next = row.clone();
                next[col] = Some(alt);
                expand_col(&next, col, out);
            }
        }
        Some(Pat::Binding { subpattern, .. }) => {
            let mut next = row.clone();
            next[col] = subpattern.as_deref();
            expand_col(&next, col, out);
        }
        _ => {
            let mut next = row.clone();
            next[col] = row[col].filter(|p| !matches!(p.kind, Pat::Wildcard | Pat::Error));
            out.push(next);
        }
    }
}

fn positional(fields: &[HirPattern]) -> Row<'_> {
    fields.iter().map(Some).collect()
}
