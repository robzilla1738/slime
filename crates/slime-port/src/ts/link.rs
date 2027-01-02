//! Resolve runtime-checked TypeScript modules before their callers. The
//! public boundary uses tagged primitive values so typeof guards still
//! run when callers deliberately violate the declared overloads.
use super::{
    ast::{Expr, Item, Stmt, TsFile},
    emit,
};
use crate::{
    common::SourceComment,
    package::{dotted, module_path, relative_module},
    PortError, PortModule,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

type UnionDef = (String, Vec<(String, Vec<(String, String)>)>);
type BarrelEdge = (String, String, Option<Vec<(String, Option<String>)>>);

#[derive(Clone, Default)]
pub(super) struct ExportedShapes {
    pub struct_shapes: BTreeMap<String, Vec<(String, String)>>,
    pub struct_type_params: BTreeMap<String, Vec<String>>,
    pub union_defs: BTreeMap<String, UnionDef>,
    pub type_aliases: BTreeMap<String, String>,
    pub fn_ret_types: BTreeMap<String, String>,
}

#[derive(Clone, Default)]
pub(super) struct Plan {
    pub checked_fns: BTreeSet<String>,
    pub signatures: BTreeMap<String, usize>,
    pub regex: bool,
    pub imported_shapes: ExportedShapes,
}
impl Plan {
    pub(super) fn is_checked_fn(&self, name: &str) -> bool {
        self.checked_fns.contains(name)
    }
}
struct Input {
    label: String,
    file: TsFile,
    comments: Vec<SourceComment>,
    size: usize,
    test: bool,
    plan: Plan,
}
#[derive(Default)]
pub(crate) struct Package {
    inputs: Vec<Input>,
}
fn checks_type(expr: &Expr) -> bool {
    match expr {
        Expr::Unary("typeof", ..) => true,
        Expr::Binary(_, l, r, _) => checks_type(l) || checks_type(r),
        _ => false,
    }
}

fn collect_calls_in_stmts(stmts: &[Stmt], out: &mut BTreeSet<String>) {
    for s in stmts {
        match s {
            Stmt::Block(ss, _) | Stmt::Decls(ss) => collect_calls_in_stmts(ss, out),
            Stmt::Var { init: Some(e), .. }
            | Stmt::ObjectBinding(_, e, _)
            | Stmt::ArrayBinding(_, e, _)
            | Stmt::Return(Some(e), _)
            | Stmt::Throw(e, _)
            | Stmt::Expr(e, _) => collect_calls_in_expr(e, out),
            Stmt::If { cond, then_s, else_s, .. } => {
                collect_calls_in_expr(cond, out);
                collect_calls_in_stmts(std::slice::from_ref(then_s.as_ref()), out);
                if let Some(el) = else_s {
                    collect_calls_in_stmts(std::slice::from_ref(el.as_ref()), out);
                }
            }
            Stmt::While { cond, body, .. } | Stmt::DoWhile { body, cond, .. } => {
                collect_calls_in_expr(cond, out);
                collect_calls_in_stmts(std::slice::from_ref(body.as_ref()), out);
            }
            Stmt::For { init, cond, step, body, .. } => {
                if let Some(i) = init {
                    collect_calls_in_stmts(std::slice::from_ref(i.as_ref()), out);
                }
                if let Some(c) = cond {
                    collect_calls_in_expr(c, out);
                }
                if let Some(st) = step {
                    collect_calls_in_expr(st, out);
                }
                collect_calls_in_stmts(std::slice::from_ref(body.as_ref()), out);
            }
            Stmt::ForEach { iter, body, .. } => {
                collect_calls_in_expr(iter, out);
                collect_calls_in_stmts(std::slice::from_ref(body.as_ref()), out);
            }
            Stmt::Switch { expr, cases, .. } => {
                collect_calls_in_expr(expr, out);
                for c in cases {
                    if let Some(e) = &c.expr {
                        collect_calls_in_expr(e, out);
                    }
                    collect_calls_in_stmts(&c.body, out);
                }
            }
            Stmt::Try { try_body, catch_body, finally_body, .. } => {
                collect_calls_in_stmts(try_body, out);
                collect_calls_in_stmts(catch_body, out);
                collect_calls_in_stmts(finally_body, out);
            }
            _ => {}
        }
    }
}

fn collect_calls_in_expr(expr: &Expr, out: &mut BTreeSet<String>) {
    match expr {
        Expr::Call(callee, args, _, _) => {
            if let Expr::Ident(n, _) = callee.as_ref() {
                out.insert(n.clone());
            }
            collect_calls_in_expr(callee, out);
            for a in args {
                collect_calls_in_expr(a, out);
            }
        }
        Expr::Unary(_, e, _) | Expr::Postfix(_, e, _) | Expr::As(e, _, _) => {
            collect_calls_in_expr(e, out);
        }
        Expr::Binary(_, l, r, _) | Expr::Index(l, r, _, _) => {
            collect_calls_in_expr(l, out);
            collect_calls_in_expr(r, out);
        }
        Expr::Ternary(c, t, f, _) => {
            collect_calls_in_expr(c, out);
            collect_calls_in_expr(t, out);
            collect_calls_in_expr(f, out);
        }
        Expr::Member { base, .. } => collect_calls_in_expr(base, out),
        Expr::Array(es, _) => {
            for e in es {
                collect_calls_in_expr(e, out);
            }
        }
        Expr::Object(ps, _) => {
            for (_, v) in ps {
                collect_calls_in_expr(v, out);
            }
        }
        Expr::New(c, _, args, _) => {
            collect_calls_in_expr(c, out);
            for a in args {
                collect_calls_in_expr(a, out);
            }
        }
        Expr::Arrow { body, .. } => collect_calls_in_stmts(body, out),
        _ => {}
    }
}

fn fn_looks_like_checked_overload(f: &super::ast::FnDecl) -> bool {
    if f.signature || f.is_async || f.params.iter().any(|p| p.default.is_some()) {
        return false;
    }
    let has_typeof_if = f
        .body
        .iter()
        .any(|s| matches!(s, Stmt::If { cond, .. } if checks_type(cond)));
    if !has_typeof_if {
        return false;
    }
    // Skip functions whose body contains complex loops/constructs incompatible with TsValue checked mode,
    // except keep genuine primitive/union/Options overload dispatchers (like `ms`, `label`, `measure`, `units`).
    !f.body.iter().any(|s| {
        matches!(
            s,
            Stmt::For { .. } | Stmt::ForEach { .. } | Stmt::While { .. } | Stmt::DoWhile { .. }
        )
    })
}

impl Package {
    pub fn push(&mut self, src: &str, label: &str, test: bool) -> Result<(), PortError> {
        let (file, comments) = super::parse_file(src, label)?;
        let mut plan = Plan::default();
        let mut fn_defs: BTreeMap<String, &super::ast::FnDecl> = BTreeMap::new();
        for item in &file.items {
            if let Item::Fn(f) = item {
                if !f.signature {
                    fn_defs.insert(f.name.clone(), f);
                    if fn_looks_like_checked_overload(f) {
                        plan.checked_fns.insert(f.name.clone());
                    }
                }
            }
        }
        // Transitively include same-file helpers called by checked overload dispatchers (e.g. `ms` -> `fmtLong` -> `plural`).
        let mut worklist: Vec<String> = plan.checked_fns.iter().cloned().collect();
        while let Some(name) = worklist.pop() {
            let Some(f) = fn_defs.get(&name) else { continue };
            let mut callees = BTreeSet::new();
            collect_calls_in_stmts(&f.body, &mut callees);
            for c in callees {
                if fn_defs.contains_key(&c) && plan.checked_fns.insert(c.clone()) {
                    worklist.push(c);
                }
            }
        }
        for name in &plan.checked_fns {
            if let Some(f) = fn_defs.get(name) {
                plan.signatures.insert(f.name.clone(), f.params.len());
                plan.regex |= f.body.iter().any(|s| {
                    let Stmt::Var { init: Some(Expr::Call(callee, _, _, _)), .. } = s else {
                        return false;
                    };
                    matches!(callee.as_ref(), Expr::Member { base, .. } if matches!(base.as_ref(), Expr::Regex(..)))
                });
            }
        }
        self.inputs.push(Input {
            label: label.into(),
            file,
            comments,
            size: src.len(),
            test,
            plan,
        });
        Ok(())
    }
    pub fn needs_regex(&self) -> bool {
        self.inputs.iter().any(|i| i.plan.regex)
    }
    pub fn emit(self) -> Vec<(PathBuf, PortModule)> {
        let exports: BTreeMap<_, _> = self
            .inputs
            .iter()
            .filter(|i| !i.plan.checked_fns.is_empty())
            .map(|i| {
                (
                    dotted(&module_path(&Path::new(&i.label).with_extension(""))),
                    i.plan.signatures.clone(),
                )
            })
            .collect();
        // Collect module-exported interfaces, classes, unions, type aliases, and fn return types
        // and propagate through relative `export { ... } from` / `export * from` barrels.
        let mut mod_shapes: BTreeMap<String, ExportedShapes> = BTreeMap::new();
        let mut barrel_edges: Vec<BarrelEdge> = Vec::new();
        for input in &self.inputs {
            let mod_key = dotted(&module_path(&Path::new(&input.label).with_extension("")));
            let mut sh = ExportedShapes::default();
            for item in &input.file.items {
                match item {
                    Item::Interface { is_export: true, name, type_params, fields, .. } => {
                        let sname = crate::common::safe_ident(name);
                        if !type_params.is_empty() {
                            sh.struct_type_params.insert(
                                sname.clone(),
                                type_params.iter().map(|t| crate::common::safe_ident(t)).collect(),
                            );
                        }
                        sh.struct_shapes.insert(
                            sname,
                            fields
                                .iter()
                                .map(|(fk, opt, fv)| {
                                    let m = emit::map_ts_field_type_pub(fv);
                                    (crate::common::safe_ident(fk), if *opt && !m.starts_with("Option<") { format!("Option<{m}>") } else { m })
                                })
                                .collect(),
                        );
                    }
                    Item::Class { is_export: true, name, type_params, fields, .. } => {
                        let sname = crate::common::safe_ident(name);
                        if !type_params.is_empty() {
                            sh.struct_type_params.insert(
                                sname.clone(),
                                type_params.iter().map(|t| crate::common::safe_ident(t)).collect(),
                            );
                        }
                        sh.struct_shapes.insert(
                            sname,
                            fields
                                .iter()
                                .map(|(fk, fv)| (crate::common::safe_ident(fk), emit::map_ts_field_type_pub(fv)))
                                .collect(),
                        );
                    }
                    Item::TypeAlias { is_export: true, name, rhs, union_variants, union_tag, .. } => {
                        let sname = crate::common::safe_ident(name);
                        if !union_variants.is_empty() {
                            sh.union_defs.insert(
                                sname.clone(),
                                (
                                    union_tag.clone().unwrap_or_else(|| "kind".to_owned()),
                                    union_variants.clone(),
                                ),
                            );
                        }
                        sh.type_aliases.insert(sname, rhs.clone());
                    }
                    Item::Fn(f) if f.is_export && !f.signature => {
                        if let Some(rt) = &f.ret_ty {
                            sh.fn_ret_types
                                .insert(crate::common::safe_ident(&f.name), emit::map_ts_type_pub(rt));
                        }
                    }
                    Item::NamedImport { from, names, exported: true, .. } => {
                        if let Some(target) = relative_module(&input.label, from) {
                            barrel_edges.push((mod_key.clone(), target, Some(names.clone())));
                        }
                    }
                    Item::Import(summary, _) if summary.starts_with("export") => {
                        if let Some(q1) = summary.find('"') {
                            if let Some(q2) = summary[q1 + 1..].find('"') {
                                let spec = &summary[q1 + 1..q1 + 1 + q2];
                                if let Some(target) = relative_module(&input.label, spec) {
                                    barrel_edges.push((mod_key.clone(), target, None));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            mod_shapes.insert(mod_key, sh);
        }
        // Also index `index` barrel modules under their directory path (e.g. `.../types` -> `.../types.index`).
        let index_aliases: Vec<(String, String)> = mod_shapes
            .keys()
            .filter_map(|k| k.strip_suffix(".index").map(|dir| (dir.to_owned(), k.clone())))
            .collect();
        for _ in 0..4 {
            let mut changed = false;
            for (dst_mod, raw_src, filter) in &barrel_edges {
                let src_mod = if mod_shapes.contains_key(raw_src) {
                    raw_src.clone()
                } else if let Some((_, idx)) = index_aliases.iter().find(|(d, _)| d == raw_src) {
                    idx.clone()
                } else {
                    continue;
                };
                if src_mod == *dst_mod {
                    continue;
                }
                let Some(src_sh) = mod_shapes.get(&src_mod).cloned() else {
                    continue;
                };
                let dst_sh = mod_shapes.entry(dst_mod.clone()).or_default();
                let allowed = |orig: &str| -> Option<String> {
                    match filter {
                        None => Some(crate::common::safe_ident(orig)),
                        Some(names) => names
                            .iter()
                            .find(|(n, _)| crate::common::safe_ident(n) == orig)
                            .map(|(_, alias)| crate::common::safe_ident(alias.as_deref().unwrap_or(orig))),
                    }
                };
                for (k, v) in src_sh.struct_shapes {
                    if let Some(dk) = allowed(&k) {
                        if let std::collections::btree_map::Entry::Vacant(e) = dst_sh.struct_shapes.entry(dk) {
                            e.insert(v);
                            changed = true;
                        }
                    }
                }
                for (k, v) in src_sh.struct_type_params {
                    if let Some(dk) = allowed(&k) {
                        if let std::collections::btree_map::Entry::Vacant(e) = dst_sh.struct_type_params.entry(dk) {
                            e.insert(v);
                            changed = true;
                        }
                    }
                }
                for (k, v) in src_sh.union_defs {
                    if let Some(dk) = allowed(&k) {
                        if let std::collections::btree_map::Entry::Vacant(e) = dst_sh.union_defs.entry(dk) {
                            e.insert(v);
                            changed = true;
                        }
                    }
                }
                for (k, v) in src_sh.type_aliases {
                    if let Some(dk) = allowed(&k) {
                        if let std::collections::btree_map::Entry::Vacant(e) = dst_sh.type_aliases.entry(dk) {
                            e.insert(v);
                            changed = true;
                        }
                    }
                }
                for (k, v) in src_sh.fn_ret_types {
                    if let Some(dk) = allowed(&k) {
                        if let std::collections::btree_map::Entry::Vacant(e) = dst_sh.fn_ret_types.entry(dk) {
                            e.insert(v);
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        let mut modules = Vec::new();
        if !exports.is_empty() {
            let mut runtime = emit::emit_file(&TsFile::default(), vec![], 0, "ts_values.ts", false);
            runtime.slime_source = include_str!("values.slime").to_owned();
            if self.needs_regex() {
                runtime
                    .slime_source
                    .push_str(include_str!("captures.slime"));
            }
            modules.push((PathBuf::from("ts_values.ts"), runtime));
        }
        for mut input in self.inputs {
            for item in &input.file.items {
                if let Item::NamedImport { from, names, .. } = item {
                    let Some(module) = relative_module(&input.label, from) else {
                        continue;
                    };
                    if let Some(fns) = exports.get(&module) {
                        for (name, alias) in names {
                            if let Some(&arity) = fns.get(name) {
                                input
                                    .plan
                                    .signatures
                                    .insert(alias.as_ref().unwrap_or(name).clone(), arity);
                            }
                        }
                    }
                    let src_key = if mod_shapes.contains_key(&module) {
                        Some(module)
                    } else {
                        index_aliases.iter().find(|(d, _)| d == &module).map(|(_, idx)| idx.clone())
                    };
                    if let Some(ref sk) = src_key {
                        if let Some(sh) = mod_shapes.get(sk) {
                            for (name, alias) in names {
                                let sn = crate::common::safe_ident(name);
                                let local = crate::common::safe_ident(alias.as_deref().unwrap_or(name));
                                if let Some(v) = sh.struct_shapes.get(&sn) {
                                    input.plan.imported_shapes.struct_shapes.insert(local.clone(), v.clone());
                                }
                                if let Some(v) = sh.struct_type_params.get(&sn) {
                                    input.plan.imported_shapes.struct_type_params.insert(local.clone(), v.clone());
                                }
                                if let Some(v) = sh.union_defs.get(&sn) {
                                    input.plan.imported_shapes.union_defs.insert(local.clone(), v.clone());
                                }
                                if let Some(v) = sh.type_aliases.get(&sn) {
                                    input.plan.imported_shapes.type_aliases.insert(local.clone(), v.clone());
                                }
                                if let Some(v) = sh.fn_ret_types.get(&sn) {
                                    input.plan.imported_shapes.fn_ret_types.insert(local, v.clone());
                                }
                            }
                            // Transitively pull type definitions referenced by imported function return types and aliases
                            // (e.g., importing `parseURL` brings `ParsedURL`'s shape for spread/destructuring).
                            let mut queue: Vec<String> = input
                                .plan
                                .imported_shapes
                                .fn_ret_types
                                .values()
                                .chain(input.plan.imported_shapes.type_aliases.values())
                                .cloned()
                                .collect();
                            let mut seen = BTreeSet::new();
                            while let Some(ty) = queue.pop() {
                                for tok in ty.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
                                    if tok.is_empty() || !seen.insert(tok.to_owned()) {
                                        continue;
                                    }
                                    if let Some(v) = sh.struct_shapes.get(tok) {
                                        if !input.plan.imported_shapes.struct_shapes.contains_key(tok) {
                                            for (_, ft) in v {
                                                queue.push(ft.clone());
                                            }
                                            input.plan.imported_shapes.struct_shapes.insert(tok.to_owned(), v.clone());
                                        }
                                    }
                                    if let Some(v) = sh.struct_type_params.get(tok) {
                                        input.plan.imported_shapes.struct_type_params.entry(tok.to_owned()).or_insert_with(|| v.clone());
                                    }
                                    if let Some(v) = sh.union_defs.get(tok) {
                                        if !input.plan.imported_shapes.union_defs.contains_key(tok) {
                                            input.plan.imported_shapes.union_defs.insert(tok.to_owned(), v.clone());
                                        }
                                    }
                                    if let Some(v) = sh.type_aliases.get(tok) {
                                        if !input.plan.imported_shapes.type_aliases.contains_key(tok) {
                                            queue.push(v.clone());
                                            input.plan.imported_shapes.type_aliases.insert(tok.to_owned(), v.clone());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let module = emit::emit_linked(
                &input.file,
                input.comments,
                input.size,
                &input.label,
                input.test,
                input.plan,
            );
            modules.push((PathBuf::from(input.label), module));
        }
        modules
    }
}

/// Resolve the same text package as ordinary Slime consumers. Never invent a
/// placeholder regex engine when the standard library isn't installed.
pub(crate) fn text_dependency(out: &Path) -> Result<String, PortError> {
    let text = std::env::var_os("SLIME_TEXT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std/text"));
    if !text.join("slime.toml").is_file() {
        return Err(PortError::InvalidInput(
            "regular expressions require SLIME_TEXT_DIR pointing to the Slime text package".into(),
        ));
    }
    let root = out.canonicalize()?;
    let text = text.canonicalize()?;
    let mut base = root.as_path();
    let mut rel = PathBuf::new();
    while !text.starts_with(base) {
        let Some(parent) = base.parent() else { break };
        rel.push("..");
        base = parent;
    }
    let path = match text.strip_prefix(base) {
        Ok(rest) => rel.join(rest),
        Err(_) => text,
    };
    let path = path
        .to_string_lossy()
        .replace('\\', "/")
        .replace('"', "\\\"");
    Ok(format!(
        "\n[dependencies]\ntext = {{ path = \"{path}\" }}\n"
    ))
}
