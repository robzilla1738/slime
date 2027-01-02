//! C arrays own storage unless they appear as function parameters. Preserve
//! the declared extent both in Slime fields and in LP64 layout queries.
use super::{
    default_value_for, eval_simple_int, map_c_type, parse_define_usize, safe_ident, BTreeMap,
    BTreeSet, CCtx, CType, Expr,
};

impl CCtx {
    pub(super) fn dimension(&self, dim: &str) -> Option<usize> {
        let key = dim.trim();
        parse_define_usize(key)
            .or_else(|| {
                self.local_constants
                    .iter()
                    .rev()
                    .find_map(|scope| scope.get(key).copied())
            })
            .or_else(|| self.define_ints.get(key).copied())
    }

    pub(super) fn array_dims_eval(&self, ty: &CType) -> Option<(CType, Vec<usize>)> {
        if ty.array_dims.is_empty() {
            return None;
        }
        let mut dims = Vec::with_capacity(ty.array_dims.len());
        for dim in &ty.array_dims {
            dims.push(self.dimension(dim.as_deref()?)?);
        }
        let mut elem = ty.clone();
        elem.array_dims.clear();
        Some((elem, dims))
    }

    pub(super) fn array(&self, ty: &CType) -> Option<(CType, usize)> {
        let (elem, dims) = self.array_dims_eval(ty)?;
        let [n] = dims.as_slice() else {
            return None;
        };
        Some((elem, *n))
    }

    pub(super) fn storage_type(&self, ty: &CType) -> String {
        if let Some((elem, dims)) = self.array_dims_eval(ty) {
            let mut out = if elem.is_struct && elem.ptr_depth == 0 {
                let id = super::ctype_base_ident(&elem);
                if self.shadowed_struct_tags.contains(&id) {
                    format!("c_struct_{id}")
                } else {
                    map_c_type(&elem)
                }
            } else {
                map_c_type(&elem)
            };
            for n in dims.iter().rev() {
                out = format!("[{out}; {n}]");
            }
            out
        } else if ty.is_struct && ty.ptr_depth == 0 {
            let id = super::ctype_base_ident(ty);
            if self.shadowed_struct_tags.contains(&id) {
                format!("c_struct_{id}")
            } else {
                map_c_type(ty)
            }
        } else {
            map_c_type(ty)
        }
    }

    pub(super) fn zero(&self, ty: &CType, visiting: &mut BTreeSet<String>) -> String {
        if let Some((elem, dims)) = self.array_dims_eval(ty) {
            let mut out = self.zero(&elem, visiting);
            for n in dims.iter().rev() {
                out = format!("[{out}; {n}]");
            }
            return out;
        }
        if ty.ptr_depth == 0 {
            if let Some(record) = self.record(ty) {
                if visiting.insert(record.clone()) {
                    let values = self.struct_ctypes[&record]
                        .1
                        .iter()
                        .map(|(name, field)| {
                            format!("{}: {}", safe_ident(name), self.zero(field, visiting))
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    visiting.remove(&record);
                    return format!("{record} {{ {values} }}");
                }
            }
        }
        default_value_for(&map_c_type(ty))
    }

    /// Lower `&s.field`, `&p->field`, `&arr[i]`, or bounded `p->arr_field[+ offset]` borrows.
    pub(super) fn field_borrow(
        &mut self,
        arg: &Expr,
        param: &CType,
        record: &str,
        borrows: &mut BTreeMap<String, bool>,
    ) -> Option<String> {
        if let Expr::Unary("&", inner, _) = arg {
            if let Expr::Index(base, idx, _) = inner.as_ref() {
                let (root_name, root_const) = self.member_root(base)?;
                let target_ty = self.expr_ctype(inner)?;
                if target_ty.ptr_depth != 0
                    || !target_ty.array_dims.is_empty()
                    || self.record(&target_ty)? != record
                    || (!param.is_const && (root_const || target_ty.is_const))
                {
                    return None;
                }
                self.record_borrow(&root_name, param, arg.line(), borrows);
                let mode = if param.is_const { "" } else { "mut " };
                let b = self.render_expr(base, None);
                let i = self.render_expr(idx, Some("usize"));
                return Some(format!("{mode}{b}[{i}]"));
            }
            if let Expr::Member { base, field, is_arrow, .. } = inner.as_ref() {
                let (root_name, root_const) = self.member_root(base)?;
                let target_ty = self.expr_ctype(inner)?;
                if target_ty.ptr_depth != 0
                    || !target_ty.array_dims.is_empty()
                    || self.record(&target_ty)? != record
                    || (!param.is_const && (root_const || target_ty.is_const))
                {
                    return None;
                }
                let owner = self.local_ctype(&root_name)?;
                if *is_arrow != (owner.ptr_depth == 1) && !matches!(base.as_ref(), Expr::Member { .. } | Expr::Index(..)) {
                    return None;
                }
                self.record_borrow(&root_name, param, arg.line(), borrows);
                let mode = if param.is_const { "" } else { "mut " };
                let rendered_base = if *is_arrow {
                    self.render_place_base(base)?
                } else {
                    self.render_expr(base, None)
                };
                return Some(format!("{mode}{rendered_base}.{}", safe_ident(field)));
            }
        }
        let (field, offset) = match arg {
            Expr::Binary("+", lhs, rhs, _) => {
                (lhs.as_ref(), usize::try_from(eval_simple_int(rhs)?).ok()?)
            }
            _ => (arg, 0),
        };
        let Expr::Member {
            base,
            field,
            is_arrow,
            ..
        } = field
        else {
            return None;
        };
        let Expr::Ident(name, _) = base.as_ref() else {
            return None;
        };
        let owner = self.local_ctype(name)?;
        if *is_arrow != (owner.ptr_depth == 1) {
            return None;
        }
        let tag = self.record(owner)?;
        let (_, ty) = self.struct_ctypes[&tag]
            .1
            .iter()
            .find(|(id, _)| id == field)?;
        let (elem, n) = self.array(ty)?;
        if offset >= n
            || elem.ptr_depth != 0
            || self.record(&elem)? != record
            || (!param.is_const && (owner.is_const || elem.is_const))
        {
            return None;
        }
        self.record_borrow(name, param, arg.line(), borrows);
        let mode = if param.is_const { "" } else { "mut " };
        Some(format!(
            "{mode}{}.{}[{offset}usize]",
            safe_ident(name),
            safe_ident(field)
        ))
    }

    /// Lower `&x`, `&s.field`, `&p->field`, `&p->as.field`, or `&arr[i]` for a single-scalar `T *` param.
    pub(super) fn scalar_borrow_arg(
        &mut self,
        arg: &Expr,
        param: &CType,
        borrows: &mut BTreeMap<String, bool>,
    ) -> Option<String> {
        let want_ty = super::map_c_type(&CType {
            ptr_depth: 0,
            ..param.clone()
        });
        let (target_expr, is_addr_of) = match arg {
            Expr::Unary("&", inner, _) => (inner.as_ref(), true),
            other => (other, false),
        };
        if is_addr_of {
            let (root_name, root_const) = self.member_root(target_expr)?;
            let cty = self.expr_ctype(target_expr)?;
            if cty.ptr_depth != 0 || !cty.array_dims.is_empty() {
                return None;
            }
            if super::map_c_type(&cty) != want_ty {
                return None;
            }
            if !param.is_const && (root_const || cty.is_const) {
                return None;
            }
            let rendered = match target_expr {
                Expr::Ident(n, _) => self
                    .state
                    .globals
                    .get(n)
                    .map(|s| s.slot.clone())
                    .unwrap_or_else(|| safe_ident(n)),
                Expr::Member { base, field, .. } => {
                    let b = self.render_place_base(base)?;
                    format!("{b}.{}", safe_ident(field))
                }
                Expr::Index(base, idx, _) => {
                    let b = self.render_expr(base, None);
                    let i = self.render_expr(idx, Some("usize"));
                    format!("{b}[{i}]")
                }
                _ => return None,
            };
            self.record_borrow(&root_name, param, arg.line(), borrows);
            let mode = if param.is_const { "" } else { "mut " };
            return Some(format!("{mode}{rendered}"));
        }
        if let Expr::Ident(n, _) = target_expr {
            if self.scalar_borrow_params.contains(&safe_ident(n)) {
                let cty = self.local_ctype(n)?;
                if super::map_c_type(&CType { ptr_depth: 0, ..cty.clone() }) == want_ty
                    && (param.is_const || !cty.is_const)
                {
                    self.record_borrow(n, param, arg.line(), borrows);
                    let mode = if param.is_const { "" } else { "mut " };
                    return Some(format!("{mode}{}", safe_ident(n)));
                }
            }
        }
        None
    }

    pub(super) fn render_place_base(&mut self, expr: &Expr) -> Option<String> {
        match expr {
            Expr::Ident(n, _) => Some(safe_ident(n)),
            Expr::Member { base, field, .. } => {
                let b = self.render_place_base(base)?;
                Some(format!("{b}.{}", safe_ident(field)))
            }
            Expr::Index(base, idx, _) => {
                let b = self.render_place_base(base)?;
                let i = self.render_expr(idx, Some("usize"));
                Some(format!("{b}[{i}]"))
            }
            _ => None,
        }
    }

    fn member_root(&self, expr: &Expr) -> Option<(String, bool)> {
        match expr {
            Expr::Ident(name, _) => Some((name.clone(), self.local_ctype(name)?.is_const)),
            Expr::Member { base, .. } | Expr::Index(base, _, _) => self.member_root(base),
            _ => None,
        }
    }

    fn record_borrow(
        &mut self,
        owner: &str,
        param: &CType,
        line: usize,
        borrows: &mut BTreeMap<String, bool>,
    ) {
        // Conservative with multiple references to the same owning record.
        if let Some(previous) = borrows.insert(owner.to_owned(), !param.is_const) {
            if previous || !param.is_const {
                self.em.diag(
                    "M_C_ALIAS",
                    line,
                    format!("overlapping borrow of {owner}"),
                );
            }
        }
    }
}
