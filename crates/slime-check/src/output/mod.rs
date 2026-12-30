//! Types accepted by the shared print, debug and interpolation formatter,
//! and inference of per-function semantic contracts from checked HIR.

use super::*;
use slime_mir::semantics::{Certainty, Fact, FactOrigin};

mod contracts;
mod scan;
mod transfer;

pub use contracts::{infer_hir_contract, infer_hir_contracts, infer_hir_contracts_with_check};
pub use transfer::{infer_type_transfer, transfer_obligations_for_hir_fn};

fn contract_span(span: slime_diagnostics::Span) -> slime_mir::Span {
    slime_mir::Span::new(span.file.0, span.start, span.end)
}

fn push_fact<T: PartialEq>(
    facts: &mut Vec<Fact<T>>,
    value: T,
    span: slime_diagnostics::Span,
    certainty: Certainty,
    origin: FactOrigin,
) {
    let span = contract_span(span);
    if let Some(existing) = facts.iter_mut().find(|candidate| {
        candidate.value == value
            && candidate.certainty == certainty
            && candidate.origin == origin
    }) {
        if span < existing.span {
            existing.span = span;
        }
        return;
    }
    facts.push(Fact {
        value,
        span,
        certainty,
        origin,
    });
}

impl Checker<'_> {
    pub(super) fn check_output(&mut self, got: &Ty, span: Span, verb: &str) {
        let ty = self.tctx.zonk(got, true);
        if self.reject_secret_output(&ty, span) {
            return;
        }
        if let Some(bad) = unprintable(self.hir, &ty, &mut HashSet::new()) {
            let label = if bad == ty {
                "select a printable field or convert the value to a string".to_owned()
            } else {
                format!(
                    "contains a value of type `{}` that cannot be printed",
                    bad.display(self.hir)
                )
            };
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "cannot {verb} value of type `{}`",
                    ty.display(self.hir)
                ))
                .with_code("E0302")
                .with_primary(span, label),
            );
        }
    }
}

// Follow the payloads emitted by slime-lower's emit_fmt_place. Tables, maps
// and sets print only their lengths. The secret check is stricter by design.
fn unprintable(hir: &HirModule, ty: &Ty, active: &mut HashSet<DefId>) -> Option<Ty> {
    let mut child = |t: &Ty| unprintable(hir, t, active);
    match ty {
        Ty::Unit
        | Ty::Bool
        | Ty::Int(_)
        | Ty::Float(_)
        | Ty::Char
        | Ty::Str
        | Ty::String
        | Ty::Vec(..)
        | Ty::StrSpan
        | Ty::ByteSpan
        | Ty::StrSpan64
        | Ty::Decimal
        | Ty::BigInt
        | Ty::IoError
        | Ty::DbError
        | Ty::FmtError
        | Ty::Table(_)
        | Ty::Columns(_)
        | Ty::Map(..)
        | Ty::Set(_) => None,
        // Deferred types are validated again when MIR specializes the formatter.
        Ty::TypeParam(..) | Ty::ComptimeProj | Ty::Infer(_) | Ty::Never | Ty::Error => None,
        Ty::View(t)
        | Ty::MutView(t)
        | Ty::Option(t)
        | Ty::Wrapping(t)
        | Ty::Saturating(t)
        | Ty::Array(t, _)
        | Ty::Slice(t)
        | Ty::VecList(t) => child(t),
        Ty::Result(t, e) => child(t).or_else(|| child(e)),
        Ty::Tuple(items) => items.iter().find_map(child),
        Ty::Named(id, args) => {
            if !active.insert(*id) {
                return args.iter().find_map(|t| unprintable(hir, t, active));
            }
            let mut field = |t: &HirType| {
                let field_ty = subst_ty(&resolve_hir_type(hir, t), args);
                unprintable(hir, &field_ty, active)
            };
            let bad = if let Some(s) = hir.structs.get(id) {
                s.fields.iter().find_map(|f| field(&f.ty))
            } else if let Some(e) = hir.enums.get(id) {
                e.variants.iter().find_map(|v| match &v.kind {
                    HirVariantKind::Unit => None,
                    HirVariantKind::Tuple(ts) => ts.iter().find_map(&mut field),
                    HirVariantKind::Struct(fs) => fs.iter().find_map(|f| field(&f.ty)),
                })
            } else {
                Some(ty.clone())
            };
            active.remove(id);
            bad
        }
        _ => Some(ty.clone()),
    }
}
