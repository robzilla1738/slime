//! Rust lifetime -> Slime `from` clause inference and `view struct` detection.

use std::collections::BTreeSet;
use syn::visit::{self, Visit};
use syn::{FnArg, Generics, Lifetime, Pat, ReturnType, Signature, Type, TypeReference};

/// Result of analyzing a Rust function signature for Slime borrow provenance.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FnBorrowPlan {
    /// Ordered parameter names referenced by Slime's trailing `from a, b` clause.
    pub from_sources: Vec<String>,
    /// True if the return type carries a borrowed view (`str`, `[T]`, `&T`, or `Foo<'a>`).
    pub returns_view: bool,
    /// True if the signature contains non-static named lifetimes that Slime cannot express directly.
    pub has_complex_lifetime: bool,
    /// True if a borrowed return derives from a destructured parameter pattern (e.g. `(a, _b): (&'a str, &'a str)`).
    pub destructured_param: bool,
}

/// Returns `true` when `generics` contains at least one lifetime parameter (`struct Foo<'a>`).
pub fn has_lifetime_params(generics: &Generics) -> bool {
    generics.lifetimes().next().is_some()
}

/// Computes Slime's `from <sources>` clause from a Rust function signature using Rust's
/// named-lifetime and elision rules.
pub fn analyze_fn_borrows(sig: &Signature) -> FnBorrowPlan {
    let mut ret_lifetimes = BTreeSet::new();
    let mut ret_has_elided_ref = false;
    let mut ret_has_view_ty = false;

    if let ReturnType::Type(_, ret_ty) = &sig.output {
        collect_ret_borrows(ret_ty, &mut ret_lifetimes, &mut ret_has_elided_ref, &mut ret_has_view_ty);
    }

    if !ret_has_view_ty && ret_lifetimes.is_empty() && !ret_has_elided_ref {
        return FnBorrowPlan::default();
    }

    // `'static` borrows need no `from` clause (they outlive everything).
    ret_lifetimes.remove("static");
    if ret_lifetimes.is_empty() && !ret_has_elided_ref {
        return FnBorrowPlan {
            from_sources: Vec::new(),
            returns_view: ret_has_view_ty,
            has_complex_lifetime: false,
            destructured_param: false,
        };
    }

    struct ParamBorrowInfo {
        names: Vec<String>,
        lifetimes: BTreeSet<String>,
        has_ref: bool,
        is_view: bool,
        destructured: bool,
    }
    let mut params: Vec<ParamBorrowInfo> = Vec::new();
    let mut has_self_ref = false;
    for arg in &sig.inputs {
        match arg {
            FnArg::Receiver(r) => {
                if r.reference.is_some() {
                    has_self_ref = true;
                    let mut lifetimes = BTreeSet::new();
                    if let Some(lt) = &r.lifetime() {
                        lifetimes.insert(lt.ident.to_string());
                    }
                    params.push(ParamBorrowInfo {
                        names: vec!["self".to_owned()],
                        lifetimes,
                        has_ref: true,
                        is_view: true,
                        destructured: false,
                    });
                }
            }
            FnArg::Typed(pt) => {
                let (names, destructured) = param_binding_names(&pt.pat);
                let mut lifetimes = BTreeSet::new();
                let mut has_ref = false;
                let mut is_view = false;
                collect_input_borrows(&pt.ty, &mut lifetimes, &mut has_ref, &mut is_view);
                if !names.is_empty() {
                    params.push(ParamBorrowInfo {
                        names,
                        lifetimes,
                        has_ref,
                        is_view,
                        destructured,
                    });
                }
            }
        }
    }

    let mut sources: Vec<String> = Vec::new();
    let mut destructured_param = false;
    let push_unique = |out: &mut Vec<String>, name: &str| {
        if !out.iter().any(|s| s == name) {
            out.push(name.to_owned());
        }
    };

    if !ret_lifetimes.is_empty() {
        for p in &params {
            if p.lifetimes.iter().any(|lt| ret_lifetimes.contains(lt)) {
                if p.destructured {
                    destructured_param = true;
                }
                for n in &p.names {
                    push_unique(&mut sources, n);
                }
            }
        }
    }

    // Apply Rust's lifetime elision rules when return borrows are unnamed or unmatched.
    if sources.is_empty() && ret_has_elided_ref {
        if has_self_ref {
            push_unique(&mut sources, "self");
        } else {
            for p in params.iter().filter(|p| p.has_ref || p.is_view) {
                if p.destructured {
                    destructured_param = true;
                }
                for n in &p.names {
                    push_unique(&mut sources, n);
                }
            }
        }
    }

    let has_complex_lifetime = ret_lifetimes.len() > 1 || sources.len() > 3 || destructured_param;
    FnBorrowPlan {
        from_sources: sources,
        returns_view: ret_has_view_ty,
        has_complex_lifetime,
        destructured_param,
    }
}

fn param_binding_names(pat: &Pat) -> (Vec<String>, bool) {
    match pat {
        Pat::Ident(pi) if pi.ident != "_" => {
            (vec![crate::keywords::escape_ident(&pi.ident.to_string())], false)
        }
        Pat::Reference(pr) => param_binding_names(&pr.pat),
        Pat::Type(pt) => param_binding_names(&pt.pat),
        Pat::Tuple(pt) => {
            let mut out = Vec::new();
            for elem in &pt.elems {
                out.extend(param_binding_names(elem).0);
            }
            (out, true)
        }
        Pat::TupleStruct(pts) => {
            let mut out = Vec::new();
            for elem in &pts.elems {
                out.extend(param_binding_names(elem).0);
            }
            (out, true)
        }
        Pat::Struct(ps) => {
            let mut out = Vec::new();
            for fp in &ps.fields {
                out.extend(param_binding_names(&fp.pat).0);
            }
            (out, true)
        }
        Pat::Slice(ps) => {
            let mut out = Vec::new();
            for elem in &ps.elems {
                out.extend(param_binding_names(elem).0);
            }
            (out, true)
        }
        _ => (Vec::new(), false),
    }
}

fn collect_ret_borrows(ty: &Type, lts: &mut BTreeSet<String>, elided: &mut bool, has_view: &mut bool) {
    struct RetVisitor<'a> {
        lts: &'a mut BTreeSet<String>,
        elided: &'a mut bool,
        has_view: &'a mut bool,
    }
    impl<'ast> Visit<'ast> for RetVisitor<'_> {
        fn visit_type_reference(&mut self, node: &'ast TypeReference) {
            *self.has_view = true;
            if let Some(lt) = &node.lifetime {
                self.lts.insert(lt.ident.to_string());
            } else {
                *self.elided = true;
            }
            visit::visit_type_reference(self, node);
        }
        fn visit_lifetime(&mut self, node: &'ast Lifetime) {
            let name = node.ident.to_string();
            if name == "_" {
                *self.elided = true;
            } else {
                self.lts.insert(name);
            }
            *self.has_view = true;
        }
        fn visit_type_slice(&mut self, node: &'ast syn::TypeSlice) {
            *self.has_view = true;
            visit::visit_type_slice(self, node);
        }
        fn visit_type_bare_fn(&mut self, _node: &'ast syn::TypeBareFn) {
            // Do not treat lifetimes inside a returned function pointer as output loans.
        }
    }
    let mut v = RetVisitor {
        lts,
        elided,
        has_view,
    };
    v.visit_type(ty);
}

fn collect_input_borrows(ty: &Type, lts: &mut BTreeSet<String>, has_ref: &mut bool, is_view: &mut bool) {
    struct InVisitor<'a> {
        lts: &'a mut BTreeSet<String>,
        has_ref: &'a mut bool,
        is_view: &'a mut bool,
    }
    impl<'ast> Visit<'ast> for InVisitor<'_> {
        fn visit_type_reference(&mut self, node: &'ast TypeReference) {
            *self.has_ref = true;
            *self.is_view = true;
            if let Some(lt) = &node.lifetime {
                self.lts.insert(lt.ident.to_string());
            }
            visit::visit_type_reference(self, node);
        }
        fn visit_lifetime(&mut self, node: &'ast Lifetime) {
            let name = node.ident.to_string();
            if name != "_" && name != "static" {
                self.lts.insert(name);
                *self.is_view = true;
            }
        }
        fn visit_type_path(&mut self, node: &'ast syn::TypePath) {
            if let Some(seg) = node.path.segments.last() {
                if seg.ident == "str" {
                    *self.is_view = true;
                }
            }
            visit::visit_type_path(self, node);
        }
    }
    let mut v = InVisitor { lts, has_ref, is_view };
    v.visit_type(ty);
}

/// Returns `true` when a Rust type is definitely borrowed (`&str`, `&[T]`, `&T`).
pub fn is_borrowed_type(ty: &Type) -> bool {
    match ty {
        Type::Reference(r) => r.lifetime.as_ref().map_or(true, |lt| lt.ident != "static") || is_str_or_slice(&r.elem),
        Type::Slice(_) => true,
        Type::Group(g) => is_borrowed_type(&g.elem),
        Type::Paren(p) => is_borrowed_type(&p.elem),
        _ => false,
    }
}

fn is_str_or_slice(ty: &Type) -> bool {
    match ty {
        Type::Slice(_) => true,
        Type::Path(tp) => tp.path.segments.last().is_some_and(|s| s.ident == "str"),
        _ => false,
    }
}

/// Returns `true` when a Rust type is trivially `@copy` in Slime so unborrowed params needn't be `take`.
pub fn is_known_copy_type(ty: &Type) -> bool {
    match ty {
        Type::Path(tp) => {
            if tp.qself.is_some() || tp.path.segments.is_empty() {
                return false;
            }
            let last = &tp.path.segments[tp.path.segments.len() - 1];
            matches!(
                last.ident.to_string().as_str(),
                "bool"
                    | "char"
                    | "i8"
                    | "i16"
                    | "i32"
                    | "i64"
                    | "i128"
                    | "isize"
                    | "u8"
                    | "u16"
                    | "u32"
                    | "u64"
                    | "u128"
                    | "usize"
                    | "f16"
                    | "bf16"
                    | "f32"
                    | "f64"
            )
        }
        Type::Tuple(t) => t.elems.iter().all(is_known_copy_type),
        Type::Reference(_) => true,
        Type::Paren(p) => is_known_copy_type(&p.elem),
        Type::Group(g) => is_known_copy_type(&g.elem),
        _ => false,
    }
}
