//! Slime has no mutable process-global storage. Convert private C record
//! instances into explicit parameters, propagated through the package's
//! call graph. Tests and main create one instance at their entry point.

use super::ast::{CType, CUnit, Expr, Item, Stmt};
use crate::{
    common::safe_ident,
    package::{dotted, module_path},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Default)]
pub(super) struct Plan {
    pub effects: BTreeMap<String, BTreeSet<String>>,
    pub opaque_addresses: bool,
    pub addresses: BTreeSet<String>,
    pub address_only: BTreeSet<String>,
    pub indexed: BTreeMap<String, BTreeSet<usize>>,
    pub scalar_borrows: BTreeMap<String, BTreeSet<usize>>,
    pub byte_void_params: BTreeMap<String, BTreeSet<usize>>,
    pub globals: BTreeMap<String, State>,
    pub functions: BTreeMap<String, BTreeSet<String>>,
    pub imports: BTreeSet<String>,
}

pub(super) struct State {
    pub slot: String,
    pub record: String,
    pub fields: Vec<Expr>,
}

fn resolve(unit: &CUnit, ty: &CType, init: &Expr, slot: String) -> Option<State> {
    if ty.ptr_depth > 0 || !ty.array_dims.is_empty() || ty.is_const {
        return None;
    }
    let mut name = &ty.base;
    let mut seen = BTreeSet::new();
    let fields = loop {
        if !seen.insert(name) {
            return None;
        }
        match unit.items.iter().find(|item| match item {
            Item::Struct { name: tag, .. } | Item::Typedef { name: tag, .. } => tag == name,
            _ => false,
        })? {
            Item::Struct {
                is_union: false,
                fields,
                ..
            } => break fields,
            Item::Typedef { ty, .. }
                if ty.ptr_depth == 0 && ty.array_dims.is_empty() && &ty.base != name =>
            {
                name = &ty.base
            }
            _ => return None,
        }
    };
    if fields.iter().any(|(_, ty)| {
        ty.ptr_depth > 0
            || !ty.array_dims.is_empty()
            || !super::emit::is_int_type(&super::emit::map_c_type(ty))
    }) {
        return None;
    }
    let values = match init {
        Expr::InitList(values, _) => values.clone(),
        Expr::Ident(key, _) => {
            let def = unit
                .defines
                .iter()
                .find(|d| &d.name == key && d.params.is_none())?;
            super::parse::initializer(&def.body)?
        }
        _ => return None,
    };
    if !values.iter().all(|value| match value {
        Expr::Int(..) => true,
        Expr::Designated(_, inner, _) => matches!(inner.as_ref(), Expr::Int(..)),
        _ => false,
    }) {
        return None;
    }
    Some(State {
        slot,
        record: safe_ident(name),
        fields: values,
    })
}

#[derive(Default)]
struct Uses {
    names: BTreeSet<String>,
    addresses: BTreeSet<String>,
    locals: BTreeSet<String>,
    calls: BTreeSet<String>,
    indexed: BTreeSet<String>,
    /// Explicitly subscripted (`p[i]`) params — even struct pointers become slices here.
    indexed_strict: BTreeSet<String>,
    /// Pointer params used in pointer arithmetic, reassignment, null checks, or escapes.
    non_scalar_ptrs: BTreeSet<String>,
    /// Call edges forwarding a param directly as an argument `(callee, arg_idx, param_name)`.
    forwarded: Vec<(String, usize, String)>,
    /// `void *` params exclusively cast to `(const) uint8_t *` / `unsigned char *` / `char *`.
    void_byte_casts: BTreeSet<String>,
    /// `void *` params used without a byte-pointer cast.
    void_raw_uses: BTreeSet<String>,
    /// Typedef aliases targeting fixed-size arrays (e.g. `typedef uint8_t state_t[4][4]`).
    array_typedefs: BTreeSet<String>,
}

impl Uses {
    fn expr(&mut self, e: &Expr) {
        match e {
            Expr::Ident(name, _) => {
                self.names.insert(name.clone());
                self.void_raw_uses.insert(name.clone());
            }
            Expr::Call(f, args, _) => {
                let callee_name = if let Expr::Ident(name, _) = f.as_ref() {
                    self.calls.insert(name.clone());
                    Some(name.as_str())
                } else {
                    self.expr(f);
                    None
                };
                if let Some(cn) = callee_name {
                    if matches!(
                        cn,
                        "memcpy" | "memmove" | "memset" | "memcmp" | "strlen" | "strcmp"
                            | "strncmp" | "strcpy" | "strncpy" | "strchr" | "strstr" | "fread" | "fwrite"
                    ) {
                        for (idx, a) in args.iter().enumerate() {
                            if idx < 2 {
                                if let Expr::Ident(n, _) = a {
                                    self.indexed.insert(n.clone());
                                    self.non_scalar_ptrs.insert(n.clone());
                                }
                            }
                        }
                    }
                    for (idx, a) in args.iter().enumerate() {
                        if let Expr::Ident(n, _) = a {
                            self.forwarded.push((cn.to_owned(), idx, n.clone()));
                        }
                    }
                }
                for a in args {
                    self.expr(a);
                }
            }
            Expr::InitList(items, _) => {
                for e in items {
                    self.expr(e);
                }
            }
            Expr::Cast(ty, addr, _) if matches!(ty.base.as_str(), "intptr_t" | "uintptr_t") => {
                if let Expr::Unary("&", inner, _) = addr.as_ref() {
                    if let Expr::Ident(name, _) = inner.as_ref() {
                        self.addresses.insert(name.clone());
                        return;
                    }
                }
                self.expr(addr);
            }
            Expr::Cast(ty, inner, _)
                if ty.ptr_depth == 1
                    && ty.array_dims.is_empty()
                    && (matches!(ty.base.as_str(), "uint8_t" | "unsigned char" | "char")
                        || self.array_typedefs.contains(&ty.base)) =>
            {
                if let Expr::Ident(name, _) = inner.as_ref() {
                    self.names.insert(name.clone());
                    if matches!(ty.base.as_str(), "uint8_t" | "unsigned char" | "char") {
                        self.void_byte_casts.insert(name.clone());
                    }
                    self.indexed.insert(name.clone());
                    self.non_scalar_ptrs.insert(name.clone());
                    return;
                }
                self.expr(inner);
            }
            Expr::Unary("++pre" | "--pre", inner, _) | Expr::Postfix("++post" | "--post", inner, _) => {
                if let Expr::Ident(name, _) = inner.as_ref() {
                    self.indexed.insert(name.clone());
                    self.non_scalar_ptrs.insert(name.clone());
                }
                self.expr(inner);
            }
            Expr::Unary("&", inner, _) => {
                if let Expr::Ident(name, _) = inner.as_ref() {
                    self.non_scalar_ptrs.insert(name.clone());
                }
                self.expr(inner);
            }
            Expr::Unary("!", inner, _) => {
                self.cond_expr(inner);
            }
            Expr::Designated(_, e, _)
            | Expr::Cast(_, e, _)
            | Expr::Unary(_, e, _)
            | Expr::Postfix(_, e, _)
            | Expr::Member { base: e, .. } => self.expr(e),
            Expr::Index(a, b, _) => {
                if let Expr::Ident(name, _) = a.as_ref() {
                    self.indexed.insert(name.clone());
                    self.indexed_strict.insert(name.clone());
                    self.non_scalar_ptrs.insert(name.clone());
                }
                self.expr(a);
                self.expr(b);
            }
            Expr::ArrayDesignated(a, b, _) => {
                self.expr(a);
                self.expr(b);
            }
            Expr::Binary(op, a, b, _) => {
                if matches!(*op, "+" | "-" | "+=" | "-=" | "=") {
                    if let Expr::Ident(name, _) = a.as_ref() {
                        self.non_scalar_ptrs.insert(name.clone());
                    }
                    if matches!(*op, "+" | "-") {
                        if let Expr::Ident(name, _) = b.as_ref() {
                            self.non_scalar_ptrs.insert(name.clone());
                        }
                    }
                } else if matches!(*op, "==" | "!=") {
                    let is_null = |e: &Expr| {
                        matches!(e, Expr::Ident(n, _) if n == "NULL")
                            || matches!(e, Expr::Int(n, _) if n == "0")
                    };
                    if is_null(b) {
                        if let Expr::Ident(name, _) = a.as_ref() {
                            self.non_scalar_ptrs.insert(name.clone());
                        }
                    }
                    if is_null(a) {
                        if let Expr::Ident(name, _) = b.as_ref() {
                            self.non_scalar_ptrs.insert(name.clone());
                        }
                    }
                } else if matches!(*op, "&&" | "||") {
                    self.cond_expr(a);
                    self.cond_expr(b);
                    return;
                }
                self.expr(a);
                self.expr(b);
            }
            Expr::Ternary(a, b, c, _) => {
                self.cond_expr(a);
                self.expr(b);
                self.expr(c);
            }
            Expr::Int(..) | Expr::Float(..) | Expr::Char(..) | Expr::Str(..) | Expr::Sizeof(..) => {
            }
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::VarDecl { name, init, .. } => {
                self.locals.insert(name.clone());
                if let Some(e) = init {
                    self.expr(e);
                }
            }
            Stmt::Enum(variants, _) => {
                for (name, init) in variants {
                    self.locals.insert(name.clone());
                    if let Some(e) = init {
                        self.expr(e);
                    }
                }
            }
            Stmt::Declarations(body) | Stmt::Block(body, _) => {
                for s in body {
                    self.stmt(s);
                }
            }
            Stmt::If {
                cond,
                then_s,
                else_s,
                ..
            } => {
                self.cond_expr(cond);
                self.stmt(then_s);
                if let Some(s) = else_s {
                    self.stmt(s);
                }
            }
            Stmt::While { cond, body, .. } | Stmt::DoWhile { cond, body, .. } => {
                self.cond_expr(cond);
                self.stmt(body);
            }
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                if let Some(s) = init {
                    self.stmt(s);
                }
                if let Some(e) = cond {
                    self.cond_expr(e);
                }
                if let Some(e) = step {
                    self.expr(e);
                }
                self.stmt(body);
            }
            Stmt::Switch { expr, cases, .. } => {
                self.expr(expr);
                for s in cases.iter().flat_map(|case| &case.body) {
                    self.stmt(s);
                }
            }
            Stmt::Label(_, s, _) => self.stmt(s),
            Stmt::Return(Some(e), _) => {
                if let Expr::Ident(name, _) = e {
                    self.non_scalar_ptrs.insert(name.clone());
                }
                self.expr(e);
            }
            Stmt::Expr(e, _) => self.expr(e),
            Stmt::Return(None, _)
            | Stmt::Break(_)
            | Stmt::Continue(_)
            | Stmt::Goto(..)
            | Stmt::Asm(..)
            | Stmt::Empty(_) => {}
        }
    }

    fn cond_expr(&mut self, e: &Expr) {
        match e {
            Expr::Ident(name, _) => {
                self.non_scalar_ptrs.insert(name.clone());
                self.expr(e);
            }
            Expr::Unary("!", inner, _) => self.cond_expr(inner),
            Expr::Binary("&&" | "||", a, b, _) => {
                self.cond_expr(a);
                self.cond_expr(b);
            }
            Expr::Binary(",", a, b, _) => {
                self.expr(a);
                self.cond_expr(b);
            }
            _ => self.expr(e),
        }
    }
}

pub(super) fn analyze(units: &[(&str, &CUnit)]) -> Vec<Plan> {
    let mut plans: Vec<_> = units.iter().map(|_| Plan::default()).collect();
    let mut providers = BTreeMap::new();
    let mut graph = BTreeMap::new();
    let mut owners = BTreeMap::new();
    for (i, &(path, unit)) in units.iter().enumerate() {
        let mut shadowed = BTreeSet::new();
        let array_typedefs: BTreeSet<String> = unit
            .items
            .iter()
            .filter_map(|it| match it {
                Item::Typedef { name, ty, .. } if !ty.array_dims.is_empty() => Some(name.clone()),
                _ => None,
            })
            .collect();
        for item in &unit.items {
            let Item::Fn(f) = item else { continue };
            let Some(body) = &f.body else { continue };
            let mut usage = Uses {
                array_typedefs: array_typedefs.clone(),
                ..Uses::default()
            };
            for s in body {
                usage.stmt(s);
            }
            shadowed.extend(usage.locals.iter().cloned());
            shadowed.extend(f.params.iter().map(|p| p.name.clone()));
            let indexed = f
                .params
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    !p.ty.array_dims.is_empty()
                        || (usage.indexed.contains(&p.name)
                            && (p.ty.base == "void"
                                || p.ty.base == "char"
                                || is_scalar_param_base(&p.ty.base)
                                || p.ty.ptr_depth > 1))
                        || usage.indexed_strict.contains(&p.name)
                })
                .map(|(index, _)| index)
                .collect();
            let scalar_borrows = f
                .params
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    p.ty.ptr_depth == 1
                        && p.ty.array_dims.is_empty()
                        && !p.name.is_empty()
                        && p.ty.base != "char"
                        && p.ty.base != "void"
                        && is_scalar_param_base(&p.ty.base)
                        && !usage.non_scalar_ptrs.contains(&p.name)
                })
                .map(|(index, _)| index)
                .collect();
            let byte_void_params = f
                .params
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    p.ty.ptr_depth == 1
                        && p.ty.base == "void"
                        && p.ty.array_dims.is_empty()
                        && !p.name.is_empty()
                        && usage.void_byte_casts.contains(&p.name)
                        && !usage.void_raw_uses.contains(&p.name)
                })
                .map(|(index, _)| index)
                .collect();
            plans[i].indexed.insert(f.name.clone(), indexed);
            plans[i].scalar_borrows.insert(f.name.clone(), scalar_borrows);
            plans[i].byte_void_params.insert(f.name.clone(), byte_void_params);
            graph.insert((i, f.name.clone()), usage);
            if !f.is_static {
                owners.insert(f.name.clone(), i);
            }
        }
        for item in &unit.items {
            let Item::Global {
                is_static: true,
                name,
                ty,
                init: Some(init),
                ..
            } = item
            else {
                continue;
            };
            if shadowed.contains(name) {
                continue;
            }
            let slot = format!("cstate_{i}_{name}");
            if let Some(state) = resolve(unit, ty, init, slot.clone()) {
                let module = module_path(&Path::new(path).with_extension(""));
                providers.insert(slot, (i, dotted(&module)));
                plans[i].globals.insert(name.clone(), state);
            }
        }
    }
    for (i, (_, unit)) in units.iter().enumerate() {
        for item in &unit.items {
            if let Item::Fn(f) = item {
                if f.body.is_none() && !f.is_static {
                    if let Some(owner) = owners.get(&f.name) {
                        let indexed = plans[*owner].indexed[&f.name].clone();
                        let scalar_borrows = plans[*owner].scalar_borrows[&f.name].clone();
                        let byte_void_params = plans[*owner].byte_void_params[&f.name].clone();
                        plans[i].indexed.insert(f.name.clone(), indexed);
                        plans[i].scalar_borrows.insert(f.name.clone(), scalar_borrows);
                        plans[i].byte_void_params.insert(f.name.clone(), byte_void_params);
                    }
                }
            }
        }
    }

    let mut edges = Vec::new();
    for ((i, f), usage) in &graph {
        let plan = &mut plans[*i];
        let effects = plan.effects.entry(f.clone()).or_default();
        if usage.calls.contains("printf")
            || usage.calls.contains("puts")
            || usage.calls.contains("fprintf")
        {
            effects.insert("Console".into());
        }
        if usage.calls.contains("time") {
            effects.insert("Clock".into());
        }
        if f == "main" {
            plan.addresses.clone_from(&usage.addresses);
            plan.address_only.extend(
                usage
                    .addresses
                    .iter()
                    .filter(|name| !graph.values().any(|uses| uses.names.contains(*name)))
                    .cloned(),
            );
        }
        let needs = plan.functions.entry(f.clone()).or_default();
        for name in &usage.names {
            if let Some(state) = plan.globals.get(name) {
                needs.insert(state.slot.clone());
            }
        }
        for call in &usage.calls {
            let owner = if graph.contains_key(&(*i, call.clone())) {
                *i
            } else {
                let Some(owner) = owners.get(call) else {
                    continue;
                };
                *owner
            };
            edges.push((*i, f, owner, call));
        }
    }
    // Propagate `indexed` backwards along forwarded parameter edges so buffer
    // params forwarded to `memcpy`/helpers are never downgraded to scalar borrows.
    loop {
        let mut changed = false;
        for (&(i, ref fname), usage) in &graph {
            let Some(fn_params) = units[i].1.items.iter().find_map(|it| match it {
                Item::Fn(f) if f.name == *fname && f.body.is_some() => Some(&f.params),
                _ => None,
            }) else {
                continue;
            };
            for (callee, arg_idx, pname) in &usage.forwarded {
                let owner = if graph.contains_key(&(i, callee.clone())) {
                    i
                } else if let Some(&o) = owners.get(callee) {
                    o
                } else {
                    continue;
                };
                if plans[owner]
                    .indexed
                    .get(callee)
                    .is_some_and(|s| s.contains(arg_idx))
                {
                    if let Some(pidx) = fn_params.iter().position(|p| p.name == *pname) {
                        let p = &fn_params[pidx];
                        if p.ty.base == "void" || p.ty.base == "char" || is_scalar_param_base(&p.ty.base) {
                            if let Some(sb) = plans[i].scalar_borrows.get_mut(fname) {
                                changed |= sb.remove(&pidx);
                            }
                            if let Some(ix) = plans[i].indexed.get_mut(fname) {
                                changed |= ix.insert(pidx);
                            }
                        }
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    // Recursive callers share exactly the same slots, even across .c files.
    loop {
        let mut changed = false;
        for &(i, f, owner, call) in &edges {
            let effects = plans[owner].effects[call].clone();
            let caller = plans[i].effects.get_mut(f).expect("function definition");
            for effect in effects {
                changed |= caller.insert(effect);
            }
            let required = plans[owner].functions[call].clone();
            if i != owner {
                plans[i].functions.insert(call.clone(), required.clone());
            }
            let caller = plans[i].functions.get_mut(f).expect("function definition");
            for slot in required {
                changed |= caller.insert(slot);
            }
        }
        if !changed {
            break;
        }
    }
    for (i, plan) in plans.iter_mut().enumerate() {
        for slot in plan.functions.values().flatten() {
            let (owner, module) = &providers[slot];
            if *owner != i {
                plan.imports.insert(format!(
                    "use {module}.{slot}_type\nuse {module}.{slot}_init\n"
                ));
            }
        }
    }
    plans
}

fn is_scalar_param_base(base: &str) -> bool {
    matches!(
        base,
        "bool" | "_Bool" | "signed char" | "unsigned char"
            | "short" | "short int" | "unsigned short" | "unsigned short int"
            | "int" | "signed int" | "unsigned int" | "unsigned"
            | "long" | "long int" | "unsigned long" | "long long" | "long long int" | "unsigned long long"
            | "float" | "double"
            | "int8_t" | "uint8_t" | "int16_t" | "uint16_t" | "int32_t" | "uint32_t"
            | "int64_t" | "uint64_t" | "size_t" | "ssize_t" | "ptrdiff_t" | "uintptr_t" | "intptr_t"
    )
}
