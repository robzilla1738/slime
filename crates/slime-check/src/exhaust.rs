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

fn positional(fields: &[HirPattern]) -> Row<'_> {
    fields.iter().map(Some).collect()
}
