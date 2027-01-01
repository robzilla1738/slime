//! Build a complete module tree before writing any translated file.

use super::{sanitize_pkg_name, PortError, PortModule, PortPackageReport, SourceLang};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

fn module_name(raw: &str) -> String {
    let mut name = sanitize_pkg_name(raw);
    if matches!(name.as_str(), "lib" | "main") {
        name.push('_');
    }
    name
}

pub(crate) fn module_path(relative: &Path) -> PathBuf {
    relative
        .components()
        .map(|s| module_name(&s.as_os_str().to_string_lossy()))
        .collect()
}

/// Resolve an ES module specifier within its own source tree.
pub(crate) fn relative_module(source: &str, specifier: &str) -> Option<String> {
    if !specifier.starts_with("./") && !specifier.starts_with("../") {
        return None;
    }
    let mut path = Path::new(source).parent()?.to_path_buf();
    for part in Path::new(specifier).components() {
        match part {
            Component::Normal(name) => path.push(name),
            Component::CurDir => {}
            Component::ParentDir if path.pop() => {}
            _ => return None,
        }
    }
    if matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("ts" | "mts" | "cts" | "tsx" | "js" | "mjs" | "cjs")
    ) {
        path.set_extension("");
    }
    Some(dotted(&module_path(&path)))
}

pub(crate) fn go_module(dir: &Path) -> String {
    dotted(&module_path(dir))
}

pub(crate) fn dotted(module: &Path) -> String {
    let mut path = String::from("crate");
    for segment in module {
        path.push('.');
        path.push_str(&segment.to_string_lossy());
    }
    path
}

#[derive(Default)]
pub(crate) struct Package {
    modules: BTreeMap<PathBuf, String>,
    has_main: bool,
    pub(crate) separate_programs: bool,
    c_definitions: BTreeMap<String, Option<PathBuf>>,
    bin_names: BTreeSet<String>,
    c_declarations: Vec<(PathBuf, String)>,
}

impl Package {
    pub(crate) fn add_file(
        &mut self,
        rel: &Path,
        module: PortModule,
        report: &mut PortPackageReport,
    ) -> Result<PathBuf, PortError> {
        let main = module
            .functions
            .iter()
            .any(|f| f.name == "main" && !f.is_test);
        let path = if module.lang == SourceLang::Go {
            module_path(rel)
        } else if (main
            && !self.separate_programs
            && (report.files_total == 1 || rel.components().count() == 1))
            || (report.files_total == 1
                && rel.components().count() == 1
                && matches!(
                    rel.file_stem().and_then(|s| s.to_str()),
                    Some("lib" | "main" | "index" | "mod")
                ))
        {
            PathBuf::new()
        } else {
            module_path(&rel.with_extension(""))
        };
        if path.as_os_str().is_empty() && main {
            self.has_main = true;
        }
        if self.modules.contains_key(&path) {
            return Err(PortError::InvalidInput(format!(
                "multiple source modules resolve to {} (including {})",
                dotted(&path),
                rel.display()
            )));
        }

        report.prod_fns_total += module.prod_fn_count();
        report.prod_fns_clean += module.clean_prod_fn_count();
        report.test_fns_total += module.test_fn_count();
        report.test_fns_clean += module.clean_test_fn_count();
        report.comments_total += module.comments_total;
        report.comments_emitted += module.comments_emitted;
        report.result_conversions += module.result_conversions;
        report.uses_trusted |= module.uses_trusted;
        report.obligations_count += module.obligations.len();
        report.capabilities.extend(module.capabilities);
        for d in module.diagnostics {
            *report.diag_counts.entry(d.code).or_default() += 1;
        }
        for f in module.functions {
            if !f.is_test {
                for code in f.diag_codes {
                    *report.dirty_prod_by_diag.entry(code).or_default() += 1;
                }
            }
        }
        self.modules.insert(path.clone(), module.slime_source);
        Ok(path)
    }

    pub(crate) fn write_program(
        &mut self,
        output: &Path,
        dependency: &str,
        module: &Path,
        link: &crate::c::Link,
        dependency_effects: &BTreeSet<String>,
    ) -> Result<(), PortError> {
        if !link.unit.has_main() {
            return Ok(());
        }
        let name = dotted(module)
            .trim_start_matches("crate.")
            .replace('.', "_");
        let root = output.join("bin").join(&name);
        if !self.bin_names.insert(name.clone()) {
            return Err(PortError::InvalidInput(format!(
                "duplicate C binary {name}"
            )));
        }
        fs::create_dir_all(root.join("src"))?;
        let dep = sanitize_pkg_name(dependency);
        let mut manifest =
            crate::common::render_slime_toml(&name, "unknown", true, false, &link.caps);
        let grants = dependency_effects
            .iter()
            .map(|cap| format!("\"{cap}\""))
            .collect::<Vec<_>>()
            .join(", ");
        manifest.push_str(&format!(
            "\n[dependencies]\n{dep} = {{ path = \"../..\", capabilities = [{grants}] }}\n"
        ));
        fs::write(root.join("slime.toml"), manifest)?;
        let path = dotted(module).replacen("crate", &dep, 1);
        let uses = crate::c::emit::effects(&link.caps);
        fs::write(
            root.join("src/main.slime"),
            format!("use {path}.main as launch\npub fn main(){uses} {{ launch() }}\n"),
        )?;
        Ok(())
    }

    pub(crate) fn link_c(&mut self, path: PathBuf, link: &crate::c::Link) {
        for item in &link.unit.items {
            let crate::c::ast::Item::Fn(f) = item else {
                continue;
            };
            if f.is_static {
                continue;
            }
            let name = crate::common::safe_ident(&f.name);
            if f.body.is_some() {
                self.c_definitions
                    .entry(name)
                    .and_modify(|p| *p = None)
                    .or_insert_with(|| Some(path.clone()));
            } else if link.referenced.contains(&name) {
                self.c_declarations.push((path.clone(), name));
            }
        }
    }

    pub(crate) fn write(self, output: &Path) -> Result<bool, PortError> {
        let mut headers = BTreeMap::<PathBuf, BTreeSet<String>>::new();
        headers.entry(PathBuf::new()).or_default();
        for module in self.modules.keys() {
            let mut cursor = module.as_path();
            while let (Some(parent), Some(name)) = (cursor.parent(), cursor.file_name()) {
                let line = format!("pub mod {}\n", name.to_string_lossy());
                headers
                    .entry(parent.to_path_buf())
                    .or_default()
                    .insert(line);
                cursor = parent;
            }
        }
        for (caller, name) in self.c_declarations {
            if let Some(Some(owner)) = self.c_definitions.get(&name) {
                if owner != &caller {
                    let line = format!("use {}.{name}\n", dotted(owner));
                    headers.entry(caller).or_default().insert(line);
                }
            }
        }
        let mut modules = self.modules;
        for (path, lines) in headers {
            modules
                .entry(path)
                .or_default()
                .insert_str(0, &lines.into_iter().collect::<String>());
        }
        for (module, text) in modules {
            let path = if module.as_os_str().is_empty() {
                output.join(if self.has_main {
                    "src/main.slime"
                } else {
                    "src/lib.slime"
                })
            } else {
                output.join("src").join(module).with_extension("slime")
            };
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, text)?;
        }
        Ok(self.has_main)
    }
}
