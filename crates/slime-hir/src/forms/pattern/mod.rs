//! Pattern lowering.

use crate::forms::prelude::*;

impl<'a> LowerCtx<'a> {
    pub(crate) fn lower_pattern(&mut self, pat: &Pattern, default_mut: bool) -> HirPattern {
        self.lower_pattern_inner(pat, default_mut, false)
    }

    pub(crate) fn lower_pattern_inner(&mut self, pat: &Pattern, default_mut: bool, refutable: bool) -> HirPattern {
        let id = self.alloc_hir_id();
        let kind = match &pat.kind {
            PatternKind::Wildcard => HirPatternKind::Wildcard,
            PatternKind::Ident {
                is_mut,
                name,
                subpattern,
            } => {
                // Recognize built-in unit enum constructors (`None`) in pattern position.
                if subpattern.is_none() && !*is_mut && !default_mut {
                    if refutable {
                        if let Some(did) = self.pattern_def(name.span, &name.name) {
                            if matches!(self.defs[did.0 as usize].kind, DefKind::Const) {
                                return HirPattern {
                                    id,
                                    kind: HirPatternKind::Path(Resolution::Def(did), vec![name.name.clone()]),
                                    span: pat.span,
                                };
                            }
                        }
                    }
                    if let Some(BuiltinSym::None) = BuiltinSym::from_name(&name.name) {
                        return HirPattern {
                            id,
                            kind: HirPatternKind::Path(
                                Resolution::Builtin(BuiltinSym::None),
                                vec![name.name.clone()],
                            ),
                            span: pat.span,
                        };
                    }
                }
                let eff_mut = *is_mut || default_mut;
                let local = self.alloc_local(
                    name.name.clone(),
                    eff_mut,
                    if eff_mut {
                        ParamMode::Mut
                    } else {
                        ParamMode::Read
                    },
                    name.span,
                );
                let sub = subpattern
                    .as_ref()
                    .map(|s| Box::new(self.lower_pattern_inner(s, eff_mut, refutable)));
                HirPatternKind::Binding {
                    local,
                    name: name.name.clone(),
                    is_mut: eff_mut,
                    subpattern: sub,
                }
            }
            PatternKind::Literal { lit, negated } => HirPatternKind::Literal {
                lit: lit.clone(),
                negated: *negated,
            },
            PatternKind::Range {
                start,
                end,
                inclusive,
            } => HirPatternKind::Range {
                start: start
                    .as_ref()
                    .map(|s| Box::new(self.lower_pattern_inner(s, default_mut, refutable))),
                end: end
                    .as_ref()
                    .map(|e| Box::new(self.lower_pattern_inner(e, default_mut, refutable))),
                inclusive: *inclusive,
            },
            PatternKind::Path(p) => {
                let segs: Vec<String> = p.segments.iter().map(|s| s.ident.name.clone()).collect();
                let res = self.constructor_path(&segs, pat.span);
                HirPatternKind::Path(res, segs)
            }
            PatternKind::EnumShorthand { name, payload } => {
                let h_payload = match payload {
                    slime_syntax::ast::EnumPatPayload::Unit => HirEnumPatPayload::Unit,
                    slime_syntax::ast::EnumPatPayload::Tuple(fs) => HirEnumPatPayload::Tuple(
                        fs.iter()
                            .map(|f| self.lower_pattern_inner(f, default_mut, refutable))
                            .collect(),
                    ),
                    slime_syntax::ast::EnumPatPayload::Struct { fields, has_rest } => {
                        let hf = self.lower_struct_pat_fields(fields, default_mut, refutable);
                        HirEnumPatPayload::Struct {
                            fields: hf,
                            has_rest: *has_rest,
                        }
                    }
                };
                HirPatternKind::EnumShorthand {
                    name: name.name.clone(),
                    payload: h_payload,
                }
            }
            PatternKind::TupleStruct { path, fields } => {
                let segs: Vec<String> =
                    path.segments.iter().map(|s| s.ident.name.clone()).collect();
                let res = self.constructor_path(&segs, pat.span);
                let h_fields = fields
                    .iter()
                    .map(|f| self.lower_pattern_inner(f, default_mut, refutable))
                    .collect();
                HirPatternKind::TupleStruct {
                    res,
                    segments: segs,
                    fields: h_fields,
                }
            }
            PatternKind::Struct {
                path,
                fields,
                has_rest,
            } => {
                let segs: Vec<String> =
                    path.segments.iter().map(|s| s.ident.name.clone()).collect();
                let res = self.constructor_path(&segs, pat.span);
                let hf = self.lower_struct_pat_fields(fields, default_mut, refutable);
                HirPatternKind::Struct {
                    res,
                    segments: segs,
                    fields: hf,
                    has_rest: *has_rest,
                }
            }
            PatternKind::Tuple(elems) => HirPatternKind::Tuple(
                elems
                    .iter()
                    .map(|e| self.lower_pattern_inner(e, default_mut, refutable))
                    .collect(),
            ),
            PatternKind::Slice(elems) => HirPatternKind::Slice(
                elems
                    .iter()
                    .map(|e| self.lower_pattern_inner(e, default_mut, refutable))
                    .collect(),
            ),
            PatternKind::Or(alts) => HirPatternKind::Or(
                alts.iter()
                    .map(|a| self.lower_pattern_inner(a, default_mut, refutable))
                    .collect(),
            ),
            PatternKind::Error => HirPatternKind::Error,
        };
        HirPattern {
            id,
            kind,
            span: pat.span,
        }
    }

    pub(crate) fn lower_struct_pat_fields(
        &mut self,
        fields: &[slime_syntax::ast::StructPatField],
        default_mut: bool,
        refutable: bool,
    ) -> Vec<HirStructPatField> {
        fields
            .iter()
            .map(|f| {
                let eff_mut = f.is_mut || default_mut;
                let (shorthand_local, pattern) = if let Some(sub) = &f.pattern {
                    (None, Some(self.lower_pattern_inner(sub, eff_mut, refutable)))
                } else {
                    let lid = self.alloc_local(
                        f.name.name.clone(),
                        eff_mut,
                        if eff_mut {
                            ParamMode::Mut
                        } else {
                            ParamMode::Read
                        },
                        f.name.span,
                    );
                    (Some(lid), None)
                };
                HirStructPatField {
                    name: f.name.name.clone(),
                    is_mut: eff_mut,
                    shorthand_local,
                    pattern,
                    span: f.span,
                }
            })
            .collect()
    }
}
