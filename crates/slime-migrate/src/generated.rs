//! Expand explicit OUT_DIR inputs only from the Cargo check that the caller
//! requested. Matching package IDs to manifests avoids guesses based on a
//! target directory, a package's display name or a stale build fingerprint.
use crate::{
    verify::{parse_json_strict, JsonVal},
    MigrateError,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    ops::Range,
    path::{Component, Path, PathBuf},
    process::Command,
};
use syn::{spanned::Spanned, visit::Visit, Expr, ItemMacro, Lit, Macro, Token};

#[derive(Default)]
pub(crate) struct Outputs(BTreeMap<PathBuf, PathBuf>);

impl Outputs {
    pub(crate) fn check(manifest: &Path) -> Result<Self, MigrateError> {
        let output = Command::new("cargo")
            .args([
                "check",
                "--offline",
                "--message-format=json",
                "--manifest-path",
            ])
            .arg(manifest)
            .output()?;
        if !output.status.success() {
            return Err(MigrateError::RustCheckFailed(
                manifest.parent().unwrap_or(manifest).display().to_string(),
            ));
        }
        let mut manifests = BTreeMap::new();
        let mut builds = BTreeMap::<String, BTreeSet<PathBuf>>::new();
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let Ok(JsonVal::Object(fields)) = parse_json_strict(line) else {
                continue;
            };
            let field = |key: &str| {
                fields.iter().find_map(|(name, value)| match value {
                    JsonVal::Str(s) if name == key => Some(s.as_str()),
                    _ => None,
                })
            };
            let Some(id) = field("package_id") else {
                continue;
            };
            match field("reason") {
                Some("compiler-artifact") => {
                    if let Some(path) = field("manifest_path") {
                        manifests.insert(id.to_owned(), PathBuf::from(path));
                    }
                }
                Some("build-script-executed") => {
                    if let Some(path) = field("out_dir") {
                        builds
                            .entry(id.to_owned())
                            .or_default()
                            .insert(PathBuf::from(path));
                    }
                }
                _ => {}
            }
        }
        let mut outputs = Self::default();
        for (id, dirs) in builds {
            let Some(path) = manifests.get(&id) else {
                continue;
            };
            // Host and target builds may have different cfg/features.
            if dirs.len() == 1 {
                if let (Ok(manifest), Some(dir)) = (
                    fs::canonicalize(path),
                    dirs.first().and_then(|d| fs::canonicalize(d).ok()),
                ) {
                    outputs.0.insert(manifest, dir);
                }
            }
        }
        Ok(outputs)
    }

    pub(crate) fn for_manifest(&self, manifest: &Path) -> Option<&Path> {
        if self.0.is_empty() {
            return None;
        }
        self.0
            .get(&fs::canonicalize(manifest).ok()?)
            .map(PathBuf::as_path)
    }
}

fn generated_path(mac: &Macro, root: &Path) -> Option<PathBuf> {
    let Expr::Macro(concat) = mac.parse_body::<Expr>().ok()? else {
        return None;
    };
    if !concat.mac.path.is_ident("concat") {
        return None;
    }
    let args = concat
        .mac
        .parse_body_with(syn::punctuated::Punctuated::<Expr, Token![,]>::parse_terminated)
        .ok()?;
    let mut parts = args.iter();
    let Expr::Macro(env) = parts.next()? else {
        return None;
    };
    if !env.mac.path.is_ident("env")
        || env.mac.parse_body::<syn::LitStr>().ok()?.value() != "OUT_DIR"
    {
        return None;
    }
    let mut tail = String::new();
    for part in parts {
        let Expr::Lit(literal) = part else {
            return None;
        };
        let Lit::Str(s) = &literal.lit else {
            return None;
        };
        tail.push_str(&s.value());
    }
    let relative = Path::new(tail.strip_prefix(std::path::is_separator)?);
    if !relative
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    let path = fs::canonicalize(root.join(relative)).ok()?;
    (path.starts_with(root) && path.is_file()).then_some(path)
}

// Rewrite the original spans before indexing. This keeps generated comments,
// declaration order and nested include sites in the normal source pipeline.
pub(crate) fn expand(source: String, root: &Path) -> String {
    expand_source(source, root, &mut BTreeSet::new())
}

fn expand_source(mut source: String, root: &Path, active: &mut BTreeSet<PathBuf>) -> String {
    if !source.contains("OUT_DIR") {
        return source;
    }
    // parse_file strips a BOM or shebang before tokenization. Span offsets
    // used below must refer to the exact input bytes.
    let Ok(file) = syn::parse_str::<syn::File>(&source) else {
        return source;
    };
    let mut collector = Includes {
        root,
        active,
        edits: vec![],
        shadowed: false,
    };
    collector.visit_file(&file);
    if !collector.shadowed {
        collector.edits.sort_by_key(|(span, _)| span.start);
        for (range, text) in collector.edits.into_iter().rev() {
            source.replace_range(range, &text);
        }
    }
    source
}

struct Includes<'a> {
    root: &'a Path,
    active: &'a mut BTreeSet<PathBuf>,
    edits: Vec<(Range<usize>, String)>,
    shadowed: bool,
}

fn shadows_builtin(name: &str) -> bool {
    matches!(
        name,
        "include" | "include_str" | "include_bytes" | "concat" | "env" | "*"
    )
}

impl<'ast> Visit<'ast> for Includes<'_> {
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        let mut names = Vec::new();
        crate::collect_use_leaves(&item.tree, Vec::new(), &mut names);
        self.shadowed |= names
            .iter()
            .any(|path| path.rsplit(['.', ' ']).next().is_some_and(shadows_builtin));
    }

    fn visit_item_macro(&mut self, item: &'ast ItemMacro) {
        if let Some(name) = &item.ident {
            self.shadowed |= shadows_builtin(&name.to_string());
        }
        if !item.attrs.is_empty() || !item.mac.path.is_ident("include") {
            return;
        }
        let Some(path) = generated_path(&item.mac, self.root) else {
            return;
        };
        if !self.active.insert(path.clone()) {
            return;
        }
        if let Ok(src) = fs::read_to_string(&path) {
            let body = expand_source(src, self.root, self.active);
            if syn::parse_file(&body).is_ok() {
                self.edits
                    .push((item.span().byte_range(), format!("\n{body}\n")));
            }
        }
        self.active.remove(&path);
    }

    fn visit_macro(&mut self, mac: &'ast Macro) {
        let bytes = mac.path.is_ident("include_bytes");
        if !bytes && !mac.path.is_ident("include_str") {
            return;
        }
        let Some(path) = generated_path(mac, self.root) else {
            return;
        };
        let literal = if bytes {
            let Ok(data) = fs::read(path) else { return };
            proc_macro2::Literal::byte_string(&data)
        } else {
            let Ok(text) = fs::read_to_string(path) else {
                return;
            };
            proc_macro2::Literal::string(&text)
        };
        self.edits
            .push((mac.span().byte_range(), literal.to_string()));
    }
}
