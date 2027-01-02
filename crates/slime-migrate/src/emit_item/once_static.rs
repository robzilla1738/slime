//! Lowering of pure Rust `OnceLock<T>`, `LazyLock<T>`, and non-const immutable
//! `static` declarations to Slime `@once const` storage.
//! Fails closed (retaining `M_STATIC`) for views, locks, atomics, raw pointers,
//! closures, `self`/local-capturing initializers, or mutable `OnceLock` operations.

use crate::index::CrateIndex;
use crate::keywords::escape_ident;
use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet};
use syn::visit::{self, Visit};
use syn::{Expr, GenericArgument, Item, ItemStatic, PathArguments, Stmt, Type};

/// Classification of an immutable `Item::Static` eligible for `@once const` lowering.
pub(crate) enum OnceStaticPlan<'a> {
    /// `static NAME: LazyLock<T> = LazyLock::new(|| init);`
    LazyLock { inner_ty: &'a Type, init: &'a Expr },
    /// `static NAME: OnceLock<T> = OnceLock::new();` with a unique pure `get_or_init(|| init)`.
    OnceLock { inner_ty: &'a Type, init: &'a Expr },
    /// Non-const immutable `static NAME: T = expr;` where `T` is `@once`-eligible.
    PlainNonConst { ty: &'a Type, init: &'a Expr },
}

pub(crate) fn plan_static_item<'a>(
    ist: &'a ItemStatic,
    once_lock_inits: &BTreeMap<String, &'a Expr>,
    local_names: &BTreeSet<String>,
    forbidden_locals: &BTreeSet<String>,
    index: &CrateIndex,
) -> Option<OnceStaticPlan<'a>> {
    if matches!(ist.mutability, syn::StaticMutability::Mut(_)) {
        return None;
    }
    let name = escape_ident(&ist.ident.to_string());
    if let Some(inner_ty) = extract_lazy_lock_ty(&ist.ty, local_names) {
        let init = extract_lazy_lock_init(&ist.expr, local_names)?;
        if is_once_eligible_type(inner_ty, index)
            && is_pure_static_init(init, forbidden_locals)
        {
            return Some(OnceStaticPlan::LazyLock { inner_ty, init });
        }
        return None;
    }
    if let Some(inner_ty) = extract_once_lock_ty(&ist.ty, local_names) {
        if !is_once_lock_new(&ist.expr, local_names) {
            return None;
        }
        let init = once_lock_inits.get(&name).copied()?;
        if is_once_eligible_type(inner_ty, index)
            && is_pure_static_init(init, forbidden_locals)
        {
            return Some(OnceStaticPlan::OnceLock { inner_ty, init });
        }
        return None;
    }
    if !is_simple_const_expr(&ist.expr)
        && is_once_eligible_type(&ist.ty, index)
        && is_pure_static_init(&ist.expr, forbidden_locals)
    {
        return Some(OnceStaticPlan::PlainNonConst {
            ty: &ist.ty,
            init: &ist.expr,
        });
    }
    None
}

/// Scans a slice of file/module items for `OnceLock` statics whose every use in
/// scope is a matching pure `NAME.get_or_init(|| init)`.
pub(crate) fn collect_once_lock_inits_in_items<'a>(
    items: &'a [Item],
    local_names: &BTreeSet<String>,
    index: &CrateIndex,
) -> BTreeMap<String, &'a Expr> {
    let mut candidates: BTreeMap<String, &Type> = BTreeMap::new();
    for item in items {
        if let Item::Static(ist) = item {
            if matches!(ist.mutability, syn::StaticMutability::Mut(_)) {
                continue;
            }
            if let Some(inner_ty) = extract_once_lock_ty(&ist.ty, local_names) {
                if is_once_lock_new(&ist.expr, local_names)
                    && is_once_eligible_type(inner_ty, index)
                {
                    candidates.insert(escape_ident(&ist.ident.to_string()), inner_ty);
                }
            }
        }
    }
    if candidates.is_empty() {
        return BTreeMap::new();
    }
    let mut scanner = OnceUseScanner {
        candidates: candidates.keys().cloned().collect(),
        inits: BTreeMap::new(),
        disqualified: BTreeSet::new(),
        shadowed: Vec::new(),
    };
    for item in items {
        if !matches!(item, Item::Static(_)) {
            scanner.visit_item(item);
        }
    }
    let empty = BTreeSet::new();
    scanner
        .finalize(candidates)
        .into_iter()
        .filter(|(_, init)| is_pure_static_init(init, &empty))
        .collect()
}

/// Scans a block's statements for block-local `OnceLock` statics whose every use
/// in the block is a matching pure `NAME.get_or_init(|| init)`.
pub(crate) fn collect_once_lock_inits_in_stmts<'a>(
    stmts: &'a [Stmt],
    local_names: &BTreeSet<String>,
    index: &CrateIndex,
) -> BTreeMap<String, &'a Expr> {
    let mut candidates: BTreeMap<String, &Type> = BTreeMap::new();
    for stmt in stmts {
        if let Stmt::Item(Item::Static(ist)) = stmt {
            if matches!(ist.mutability, syn::StaticMutability::Mut(_)) {
                continue;
            }
            if let Some(inner_ty) = extract_once_lock_ty(&ist.ty, local_names) {
                if is_once_lock_new(&ist.expr, local_names)
                    && is_once_eligible_type(inner_ty, index)
                {
                    candidates.insert(escape_ident(&ist.ident.to_string()), inner_ty);
                }
            }
        }
    }
    if candidates.is_empty() {
        return BTreeMap::new();
    }
    let mut scanner = OnceUseScanner {
        candidates: candidates.keys().cloned().collect(),
        inits: BTreeMap::new(),
        disqualified: BTreeSet::new(),
        shadowed: Vec::new(),
    };
    for stmt in stmts {
        if !matches!(stmt, Stmt::Item(Item::Static(_))) {
            scanner.visit_stmt(stmt);
        }
    }
    scanner.finalize(candidates)
}

struct OnceUseScanner<'a> {
    candidates: BTreeSet<String>,
    inits: BTreeMap<String, (&'a Expr, String)>,
    disqualified: BTreeSet<String>,
    shadowed: Vec<BTreeSet<String>>,
}

impl<'a> OnceUseScanner<'a> {
    fn is_shadowed(&self, name: &str) -> bool {
        self.shadowed.iter().any(|s| s.contains(name))
    }

    fn record_init(&mut self, name: &str, body: &'a Expr) {
        if self.disqualified.contains(name) {
            return;
        }
        let key = body.to_token_stream().to_string();
        if let Some((_, prev_key)) = self.inits.get(name) {
            if prev_key != &key {
                self.disqualified.insert(name.to_owned());
            }
        } else {
            self.inits.insert(name.to_owned(), (body, key));
        }
    }

    fn finalize(self, candidates: BTreeMap<String, &Type>) -> BTreeMap<String, &'a Expr> {
        let mut out = BTreeMap::new();
        for (name, (expr, _)) in self.inits {
            if candidates.contains_key(&name) && !self.disqualified.contains(&name) {
                out.insert(name, expr);
            }
        }
        out
    }
}

impl<'ast> Visit<'ast> for OnceUseScanner<'ast> {
    fn visit_expr_method_call(&mut self, mc: &'ast syn::ExprMethodCall) {
        if let Expr::Path(ep) = unwrap_parens(&mc.receiver) {
            if ep.qself.is_none() && ep.path.segments.len() == 1 {
                let name = escape_ident(&ep.path.segments[0].ident.to_string());
                if self.candidates.contains(&name) && !self.is_shadowed(&name) {
                    if mc.method == "get_or_init" && mc.args.len() == 1 {
                        if let Expr::Closure(cl) = unwrap_parens(&mc.args[0]) {
                            if cl.inputs.is_empty() && cl.asyncness.is_none() {
                                self.record_init(&name, &cl.body);
                                self.visit_expr(&cl.body);
                                return;
                            }
                        }
                    }
                    self.disqualified.insert(name);
                    return;
                }
            }
        }
        visit::visit_expr_method_call(self, mc);
    }

    fn visit_expr_path(&mut self, ep: &'ast syn::ExprPath) {
        if ep.qself.is_none() && ep.path.segments.len() == 1 {
            let name = escape_ident(&ep.path.segments[0].ident.to_string());
            if self.candidates.contains(&name) && !self.is_shadowed(&name) {
                self.disqualified.insert(name);
            }
        }
        visit::visit_expr_path(self, ep);
    }

    fn visit_expr_closure(&mut self, cl: &'ast syn::ExprClosure) {
        let mut bound = BTreeSet::new();
        for inp in &cl.inputs {
            collect_pat_idents(inp, &mut bound);
        }
        self.shadowed.push(bound);
        visit::visit_expr(self, &cl.body);
        self.shadowed.pop();
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        let mut scope = BTreeSet::new();
        for stmt in &block.stmts {
            if let Stmt::Local(loc) = stmt {
                let mut added = BTreeSet::new();
                collect_pat_idents(&loc.pat, &mut added);
                if let Some(init) = &loc.init {
                    self.visit_expr(&init.expr);
                    if let Some((_, div)) = &init.diverge {
                        self.visit_expr(div);
                    }
                }
                scope.extend(added);
                self.shadowed.push(scope.clone());
                continue;
            }
            self.visit_stmt(stmt);
        }
        let pushes = block.stmts.iter().filter(|s| matches!(s, Stmt::Local(_))).count();
        for _ in 0..pushes {
            self.shadowed.pop();
        }
    }
}

fn unwrap_parens(mut expr: &Expr) -> &Expr {
    loop {
        match expr {
            Expr::Paren(p) => expr = &p.expr,
            Expr::Group(g) => expr = &g.expr,
            _ => return expr,
        }
    }
}

fn unwrap_type(mut ty: &Type) -> &Type {
    loop {
        match ty {
            Type::Paren(p) => ty = &p.elem,
            Type::Group(g) => ty = &g.elem,
            _ => return ty,
        }
    }
}

fn extract_single_ty_arg<'a>(
    ty: &'a Type,
    allowed_paths: &[&str],
    bare_name: &str,
    local_names: &BTreeSet<String>,
) -> Option<&'a Type> {
    let Type::Path(tp) = unwrap_type(ty) else {
        return None;
    };
    if tp.qself.is_some() {
        return None;
    }
    let joined = tp
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect::<Vec<_>>()
        .join("::");
    if joined == bare_name && local_names.contains(bare_name) {
        return None;
    }
    if !allowed_paths.contains(&joined.as_str()) {
        return None;
    }
    let last = tp.path.segments.last()?;
    let PathArguments::AngleBracketed(args) = &last.arguments else {
        return None;
    };
    if args.args.len() != 1 {
        return None;
    }
    match args.args.first()? {
        GenericArgument::Type(t) => Some(t),
        _ => None,
    }
}

fn extract_once_lock_ty<'a>(ty: &'a Type, local_names: &BTreeSet<String>) -> Option<&'a Type> {
    extract_single_ty_arg(
        ty,
        &[
            "OnceLock",
            "std::sync::OnceLock",
            "core::sync::OnceLock",
            "once_cell::sync::OnceCell",
        ],
        "OnceLock",
        local_names,
    )
}

fn extract_lazy_lock_ty<'a>(ty: &'a Type, local_names: &BTreeSet<String>) -> Option<&'a Type> {
    extract_single_ty_arg(
        ty,
        &[
            "LazyLock",
            "std::sync::LazyLock",
            "core::sync::LazyLock",
            "once_cell::sync::Lazy",
            "once_cell::unsync::Lazy",
        ],
        "LazyLock",
        local_names,
    )
}

fn is_once_lock_new(expr: &Expr, local_names: &BTreeSet<String>) -> bool {
    let Expr::Call(ec) = unwrap_parens(expr) else {
        return false;
    };
    if !ec.args.is_empty() {
        return false;
    }
    let Expr::Path(ep) = ec.func.as_ref() else {
        return false;
    };
    if ep.qself.is_some() {
        return false;
    }
    let joined = ep
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect::<Vec<_>>()
        .join("::");
    if joined == "OnceLock::new" && local_names.contains("OnceLock") {
        return false;
    }
    matches!(
        joined.as_str(),
        "OnceLock::new"
            | "std::sync::OnceLock::new"
            | "core::sync::OnceLock::new"
            | "once_cell::sync::OnceCell::new"
    )
}

fn extract_lazy_lock_init<'a>(expr: &'a Expr, local_names: &BTreeSet<String>) -> Option<&'a Expr> {
    let Expr::Call(ec) = unwrap_parens(expr) else {
        return None;
    };
    if ec.args.len() != 1 {
        return None;
    }
    let Expr::Path(ep) = ec.func.as_ref() else {
        return None;
    };
    if ep.qself.is_some() {
        return None;
    }
    let joined = ep
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect::<Vec<_>>()
        .join("::");
    if joined == "LazyLock::new" && local_names.contains("LazyLock") {
        return None;
    }
    if !matches!(
        joined.as_str(),
        "LazyLock::new"
            | "std::sync::LazyLock::new"
            | "core::sync::LazyLock::new"
            | "once_cell::sync::Lazy::new"
            | "once_cell::unsync::Lazy::new"
    ) {
        return None;
    }
    let Expr::Closure(cl) = unwrap_parens(&ec.args[0]) else {
        return None;
    };
    if !cl.inputs.is_empty() || cl.asyncness.is_some() {
        return None;
    }
    Some(&cl.body)
}

/// Conservative match for Slime's `once_storage_rejection` (`E0330`).
pub(crate) fn is_once_eligible_type(ty: &Type, index: &CrateIndex) -> bool {
    match unwrap_type(ty) {
        Type::Array(arr) => is_once_eligible_type(&arr.elem, index),
        Type::Tuple(tup) => !tup.elems.is_empty() && tup.elems.iter().all(|e| is_once_eligible_type(e, index)),
        Type::Path(tp) if tp.qself.is_none() => {
            let Some(last) = tp.path.segments.last() else {
                return false;
            };
            let leaf = last.ident.to_string();
            let args_ok = match &last.arguments {
                PathArguments::None => true,
                PathArguments::AngleBracketed(ab) => ab.args.iter().all(|a| match a {
                    GenericArgument::Type(t) => is_once_eligible_type(t, index),
                    _ => false,
                }),
                PathArguments::Parenthesized(_) => false,
            };
            if !args_ok {
                return false;
            }
            if matches!(
                leaf.as_str(),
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
                    | "f32"
                    | "f64"
                    | "String"
            ) {
                return true;
            }
            if matches!(
                leaf.as_str(),
                "Vec"
                    | "Option"
                    | "Result"
                    | "HashMap"
                    | "BTreeMap"
                    | "Map"
                    | "HashSet"
                    | "BTreeSet"
                    | "Set"
            ) {
                return matches!(&last.arguments, PathArguments::AngleBracketed(_));
            }
            if matches!(
                leaf.as_str(),
                "str"
                    | "Box"
                    | "Arc"
                    | "Rc"
                    | "Mutex"
                    | "RwLock"
                    | "Cell"
                    | "RefCell"
                    | "OnceLock"
                    | "LazyLock"
                    | "OnceCell"
                    | "Lazy"
                    | "AtomicBool"
                    | "AtomicU8"
                    | "AtomicU16"
                    | "AtomicU32"
                    | "AtomicU64"
                    | "AtomicUsize"
                    | "AtomicI8"
                    | "AtomicI16"
                    | "AtomicI32"
                    | "AtomicI64"
                    | "AtomicIsize"
                    | "AtomicPtr"
                    | "NonNull"
                    | "PhantomData"
                    | "Cow"
                    | "Path"
                    | "PathBuf"
                    | "OsStr"
                    | "OsString"
                    | "File"
                    | "TcpStream"
                    | "TcpListener"
                    | "UdpSocket"
                    | "Instant"
                    | "SystemTime"
                    | "Sender"
                    | "Receiver"
                    | "Chan"
                    | "Lock"
                    | "Secret"
                    | "Self"
            ) {
                return false;
            }
            // Allow only unambiguous non-generic workspace types known not to be views.
            matches!(&last.arguments, PathArguments::None)
                && !index.view_types.contains(&leaf)
                && (index.struct_fields.contains_key(&leaf)
                    || index.tuple_struct_fields.contains_key(&leaf)
                    || index.debug_types.contains_key(&leaf)
                    || index.copy_types.contains_key(&leaf))
        }
        _ => false,
    }
}

fn is_simple_const_expr(expr: &Expr) -> bool {
    match unwrap_parens(expr) {
        Expr::Lit(_) => true,
        Expr::Unary(u) if matches!(u.op, syn::UnOp::Neg(_) | syn::UnOp::Not(_)) => {
            is_simple_const_expr(&u.expr)
        }
        Expr::Array(a) => a.elems.iter().all(is_simple_const_expr),
        Expr::Repeat(r) => is_simple_const_expr(&r.expr) && is_simple_const_expr(&r.len),
        Expr::Tuple(t) => t.elems.iter().all(is_simple_const_expr),
        _ => false,
    }
}

pub(crate) fn is_pure_static_init(expr: &Expr, forbidden_locals: &BTreeSet<String>) -> bool {
    let mut chk = PurityChecker {
        forbidden: forbidden_locals,
        inner_bound: Vec::new(),
        ok: true,
    };
    chk.visit_expr(expr);
    chk.ok
}

struct PurityChecker<'a> {
    forbidden: &'a BTreeSet<String>,
    inner_bound: Vec<BTreeSet<String>>,
    ok: bool,
}

impl PurityChecker<'_> {
    fn is_inner_bound(&self, name: &str) -> bool {
        self.inner_bound.iter().any(|s| s.contains(name))
    }
}

impl<'ast> Visit<'ast> for PurityChecker<'_> {
    fn visit_expr(&mut self, expr: &'ast Expr) {
        if !self.ok {
            return;
        }
        match expr {
            Expr::Await(_)
            | Expr::Try(_)
            | Expr::Unsafe(_)
            | Expr::Yield(_)
            | Expr::Async(_) => {
                self.ok = false;
                return;
            }
            Expr::Macro(em) => {
                let leaf = em.mac.path.segments.last().map(|s| s.ident.to_string());
                if !matches!(
                    leaf.as_deref(),
                    Some("vec" | "format" | "concat" | "include_str" | "include_bytes" | "env" | "cfg")
                ) {
                    self.ok = false;
                    return;
                }
            }
            _ => {}
        }
        visit::visit_expr(self, expr);
    }

    fn visit_expr_path(&mut self, ep: &'ast syn::ExprPath) {
        if !self.ok {
            return;
        }
        if ep.qself.is_none() {
            if let Some(first) = ep.path.segments.first() {
                let name = escape_ident(&first.ident.to_string());
                if name == "self" {
                    self.ok = false;
                    return;
                }
                if ep.path.segments.len() == 1
                    && !self.is_inner_bound(&name)
                    && self.forbidden.contains(&name)
                {
                    self.ok = false;
                    return;
                }
            }
        }
        visit::visit_expr_path(self, ep);
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        if !self.ok {
            return;
        }
        let mut scope = BTreeSet::new();
        for stmt in &block.stmts {
            if let Stmt::Local(loc) = stmt {
                if let Some(init) = &loc.init {
                    self.visit_expr(&init.expr);
                    if let Some((_, div)) = &init.diverge {
                        self.visit_expr(div);
                    }
                }
                collect_pat_idents(&loc.pat, &mut scope);
                self.inner_bound.push(scope.clone());
                continue;
            }
            self.visit_stmt(stmt);
        }
        let pushes = block.stmts.iter().filter(|s| matches!(s, Stmt::Local(_))).count();
        for _ in 0..pushes {
            self.inner_bound.pop();
        }
    }

    fn visit_expr_closure(&mut self, cl: &'ast syn::ExprClosure) {
        let mut bound = BTreeSet::new();
        for inp in &cl.inputs {
            collect_pat_idents(inp, &mut bound);
        }
        self.inner_bound.push(bound);
        visit::visit_expr(self, &cl.body);
        self.inner_bound.pop();
    }
}

fn collect_pat_idents(pat: &syn::Pat, out: &mut BTreeSet<String>) {
    match pat {
        syn::Pat::Ident(pi) => {
            out.insert(escape_ident(&pi.ident.to_string()));
            if let Some((_, sub)) = &pi.subpat {
                collect_pat_idents(sub, out);
            }
        }
        syn::Pat::Reference(r) => collect_pat_idents(&r.pat, out),
        syn::Pat::Type(t) => collect_pat_idents(&t.pat, out),
        syn::Pat::Paren(p) => collect_pat_idents(&p.pat, out),
        syn::Pat::Tuple(t) => t.elems.iter().for_each(|e| collect_pat_idents(e, out)),
        syn::Pat::TupleStruct(t) => t.elems.iter().for_each(|e| collect_pat_idents(e, out)),
        syn::Pat::Slice(s) => s.elems.iter().for_each(|e| collect_pat_idents(e, out)),
        syn::Pat::Struct(s) => s.fields.iter().for_each(|f| collect_pat_idents(&f.pat, out)),
        syn::Pat::Or(o) => o.cases.iter().for_each(|c| collect_pat_idents(c, out)),
        _ => {}
    }
}
