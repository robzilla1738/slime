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
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Default)]
pub(super) struct Plan {
    pub checked: bool,
    pub signatures: BTreeMap<String, usize>,
    pub regex: bool,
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

impl Package {
    pub fn push(&mut self, src: &str, label: &str, test: bool) -> Result<(), PortError> {
        let (file, comments) = super::parse_file(src, label)?;
        let mut plan = Plan::default();
        let checked = file.items.iter().any(|item| {
            let Item::Fn(f) = item else { return false };
            f.body
                .iter()
                .any(|s| matches!(s, Stmt::If{cond,..} if checks_type(cond)))
        });
        if checked {
            plan.checked = true;
            for item in &file.items {
                if let Item::Fn(f) = item {
                    if !f.signature {
                        plan.signatures.insert(f.name.clone(), f.params.len());
                    }
                    plan.regex |= f.body.iter().any(|s| {
                        let Stmt::Var { init: Some(Expr::Call(callee, _, _)), .. } = s else {
                            return false;
                        };
                        matches!(callee.as_ref(), Expr::Member { base, .. } if matches!(base.as_ref(), Expr::Regex(..)))
                    });
                }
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
            .filter(|i| i.plan.checked)
            .map(|i| {
                (
                    dotted(&module_path(&Path::new(&i.label).with_extension(""))),
                    i.plan.signatures.clone(),
                )
            })
            .collect();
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
                    let Some(fns) = exports.get(&module) else {
                        continue;
                    };
                    for (name, alias) in names {
                        if let Some(&arity) = fns.get(name) {
                            input
                                .plan
                                .signatures
                                .insert(alias.as_ref().unwrap_or(name).clone(), arity);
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
