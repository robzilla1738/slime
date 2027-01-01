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

    pub(super) fn array(&self, ty: &CType) -> Option<(CType, usize)> {
        let [Some(dim)] = ty.array_dims.as_slice() else {
            return None;
        };
        let mut elem = ty.clone();
        elem.array_dims.clear();
        Some((elem, self.dimension(dim)?))
    }

    pub(super) fn storage_type(&self, ty: &CType) -> String {
        if let Some((elem, n)) = self.array(ty) {
            format!("[{}; {n}]", map_c_type(&elem))
        } else {
            map_c_type(ty)
        }
    }

    pub(super) fn zero(&self, ty: &CType, visiting: &mut BTreeSet<String>) -> String {
        if let Some((elem, n)) = self.array(ty) {
            return format!("[{}; {n}]", self.zero(&elem, visiting));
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

    /// A fixed array field decays to its first element. Only lower an offset
    /// when we can prove the exact borrowed element is in bounds.
    pub(super) fn field_borrow(
        &mut self,
        arg: &Expr,
        param: &CType,
        record: &str,
        borrows: &mut BTreeMap<String, bool>,
    ) -> Option<String> {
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
        // Conservative with multiple references to the same owning record.
        if let Some(previous) = borrows.insert(name.clone(), !param.is_const) {
            if previous || !param.is_const {
                self.em.diag(
                    "M_C_ALIAS",
                    arg.line(),
                    format!("overlapping borrow of {name}"),
                );
            }
        }
        let mode = if param.is_const { "" } else { "mut " };
        Some(format!(
            "{mode}{}.{}[{offset}usize]",
            safe_ident(name),
            safe_ident(field)
        ))
    }
}
