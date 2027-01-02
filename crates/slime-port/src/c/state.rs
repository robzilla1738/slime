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
}

impl Uses {
    fn expr(&mut self, e: &Expr) {
        match e {
            Expr::Ident(name, _) => {
                self.names.insert(name.clone());
            }
            Expr::Call(f, args, _) => {
                if let Expr::Ident(name, _) = f.as_ref() {
                    self.calls.insert(name.clone());
                } else {
                    self.expr(f);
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
            Expr::Designated(_, e, _)
            | Expr::Cast(_, e, _)
            | Expr::Unary(_, e, _)
            | Expr::Postfix(_, e, _)
            | Expr::Member { base: e, .. } => self.expr(e),
            Expr::Index(a, b, _) => {
                if let Expr::Ident(name, _) = a.as_ref() {
                    self.indexed.insert(name.clone());
                }
                self.expr(a);
                self.expr(b);
            }
            Expr::Binary(_, a, b, _) => {
                self.expr(a);
                self.expr(b);
            }
            Expr::Ternary(a, b, c, _) => {
                self.expr(a);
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
                self.expr(cond);
                self.stmt(then_s);
                if let Some(s) = else_s {
                    self.stmt(s);
                }
            }
            Stmt::While { cond, body, .. } | Stmt::DoWhile { cond, body, .. } => {
                self.expr(cond);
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
                    self.expr(e);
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
            Stmt::Return(Some(e), _) | Stmt::Expr(e, _) => self.expr(e),
            Stmt::Return(None, _)
            | Stmt::Break(_)
            | Stmt::Continue(_)
            | Stmt::Goto(..)
            | Stmt::Asm(..)
            | Stmt::Empty(_) => {}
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
        for item in &unit.items {
            let Item::Fn(f) = item else { continue };
            let Some(body) = &f.body else { continue };
            let mut usage = Uses::default();
            for s in body {
                usage.stmt(s);
            }
            shadowed.extend(usage.locals.iter().cloned());
            shadowed.extend(f.params.iter().map(|p| p.name.clone()));
            let indexed = f
                .params
                .iter()
                .enumerate()
                .filter(|(_, p)| usage.indexed.contains(&p.name) || !p.ty.array_dims.is_empty())
                .map(|(index, _)| index)
                .collect();
            plans[i].indexed.insert(f.name.clone(), indexed);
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
                        plans[i].indexed.insert(f.name.clone(), indexed);
                    }
                }
            }
        }
    }

    let mut edges = Vec::new();
    for ((i, f), usage) in &graph {
        let plan = &mut plans[*i];
        let effects = plan.effects.entry(f.clone()).or_default();
        if usage.calls.contains("printf") || usage.calls.contains("puts") {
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
