//! A proposal changes one direct edge. The new resolution, grants, source
//! snapshot and consumer tests must agree before the manifest can be written.
use super::journal::{self, Edit};
use slime_pkg::{
    compile_package, hash_package_dir, CompilePkgOptions, CompiledPackage, DepSource, Edition,
    Lockfile, TargetKind,
};
use slime_replay::mini_json::Json;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Action {
    pub plan: bool,
    pub apply: bool,
    pub migrate: bool,
}

impl Action {
    pub fn requested(self) -> bool {
        self.plan || self.apply || self.migrate
    }
}

fn pin(
    text: &str,
    dependency: &str,
    from: &str,
    to: &str,
    migrate: bool,
) -> Result<String, String> {
    let mut result = String::new();
    let mut section = "";
    let mut pinned = false;
    let mut edition = false;
    let mut insert = 0;
    for line in text.split_inclusive('\n') {
        let code = line.split('#').next().unwrap_or_default().trim();
        if code.starts_with('[') {
            section = code;
            if section == "[package]" {
                insert = result.len() + line.len();
            }
        }
        if let Some((key, _)) = code.split_once('=') {
            match (section, key.trim()) {
                ("[dependencies]", k) if k == dependency => {
                    // Reparse the whole edited manifest below. Replacing the wrong
                    // field, including a comment or grant, cannot validate.
                    result.push_str(&line.replacen(
                        &format!("\"{from}\""),
                        &format!("\"{to}\""),
                        1,
                    ));
                    pinned = true;
                    continue;
                }
                ("[package]", "edition") if migrate => {
                    let first = line.find('"').ok_or("expected a quoted edition")?;
                    let end = line[first + 1..].find('"').ok_or("invalid edition")? + first + 1;
                    result.push_str(&line[..=first]);
                    result.push_str("0.5");
                    result.push_str(&line[end..]);
                    edition = true;
                    continue;
                }
                _ => {}
            }
        }
        result.push_str(line);
    }
    if !pinned {
        return Err("expected a direct single-line dependency declaration".into());
    }
    if migrate && !edition {
        let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
        result.insert_str(insert, &format!("edition = \"0.5\"{nl}"));
    }
    Ok(result)
}

#[derive(Default)]
pub(super) struct Proposal {
    root: PathBuf,
    edits: Vec<Edit>,
    verified: Vec<(TargetKind, Lockfile)>,
    inputs: BTreeMap<PathBuf, String>,
}

impl Proposal {
    pub fn preview(
        &mut self,
        old: &CompiledPackage,
        new: &CompiledPackage,
        dependency: &str,
        migrate: bool,
    ) -> Result<CompiledPackage, String> {
        let root = &old.graph.packages[&old.graph.root_name];
        let dir = &root.root;
        let spec = root
            .manifest
            .dependencies
            .get(dependency)
            .ok_or("expected direct path dependency")?;
        let DepSource::Path(previous) = &spec.source else {
            return Err("use --repin to preview a vendor pin. --apply accepts direct path dependencies only".into());
        };
        let candidate = &new.graph.packages[dependency].root;
        let path = if previous.is_absolute() {
            candidate.clone()
        } else {
            let mut prefix = PathBuf::new();
            let mut shared = dir.as_path();
            while !candidate.starts_with(shared) {
                prefix.push("..");
                shared = shared
                    .parent()
                    .ok_or("dependency and consumer must share a filesystem root")?;
            }
            prefix.join(candidate.strip_prefix(shared).map_err(|e| e.to_string())?)
        };
        if !root.symlinks.is_empty() {
            return Err("upgrade requires ordinary source files".into());
        }
        let source = root.manifest_source.to_string();
        let target = path
            .to_str()
            .ok_or("expected UTF-8 path")?
            .replace('\\', "/");
        let manifest = pin(
            &source,
            dependency,
            previous.to_str().ok_or("expected UTF-8 path")?,
            &target,
            migrate,
        )?;
        let mut edits = Vec::new();
        let mut sources = BTreeMap::new();
        if migrate {
            let reports = crate::fix::fix_path_checked(
                dir.to_str().ok_or("expected UTF-8 path")?,
                true,
                Some(Edition::V05),
                None,
            )?;
            for report in reports {
                if report.original != report.rewritten {
                    let path = PathBuf::from(report.file);
                    sources.insert(path.clone(), report.rewritten.clone());
                    edits.push(Edit {
                        path,
                        before: report.original,
                        after: report.rewritten,
                    });
                }
            }
        }
        let proposed = new.preview_upgrade(dependency, &manifest, &sources)?;
        edits.push(Edit {
            path: dir.join("slime.toml"),
            before: source,
            after: manifest,
        });
        let lock = dir.join("slime.lock");
        if lock.try_exists().map_err(|e| e.to_string())? {
            let before = std::fs::read_to_string(&lock).map_err(|e| e.to_string())?;
            if Lockfile::parse(&before)? != old.lockfile {
                return Err(
                    "refusing to rewrite a stale, signed or differently scoped lock".into(),
                );
            }
            edits.push(Edit {
                path: lock,
                before,
                after: proposed.lockfile.to_toml(),
            });
        }
        if !self.edits.is_empty() && self.edits != edits {
            return Err("targets disagree on proposed edits".into());
        }
        self.root = dir.clone();
        self.edits = edits;
        self.verified
            .push((new.graph.target, proposed.lockfile.clone()));
        for package in old
            .graph
            .packages
            .values()
            .chain(new.graph.packages.values())
        {
            if self
                .inputs
                .insert(package.root.clone(), package.sha256.clone())
                .is_some_and(|s| s != package.sha256)
            {
                return Err("package changed during preview".into());
            }
        }
        Ok(proposed)
    }

    fn verify(&self) -> Result<(), String> {
        for (target, expected) in &self.verified {
            let opts = CompilePkgOptions {
                target: *target,
                offline: true,
                locked: self.root.join("slime.lock").is_file(),
                ..Default::default()
            };
            let installed = compile_package(&self.root, &opts)
                .map_err(|e| format!("installed consumer failed verification: {e:?}"))?;
            if &installed.lockfile != expected {
                return Err("installed graph differs from the replayed candidate".into());
            }
        }
        Ok(())
    }

    pub fn finish(&self, apply: bool) -> Result<Json, String> {
        if self.edits.is_empty() {
            if apply {
                return Err("no verified consumer upgrade to apply".into());
            }
            return Ok(Json::Null);
        }
        let changes = self
            .edits
            .iter()
            .map(|e| {
                Json::obj([
                    ("path", Json::s(e.path.display().to_string())),
                    ("before", Json::s(&e.before)),
                    ("after", Json::s(&e.after)),
                ])
            })
            .collect();
        let restore = if apply {
            for (root, hash) in &self.inputs {
                if &hash_package_dir(root)? != hash {
                    return Err(format!("package changed since replay: {}", root.display()));
                }
            }
            Json::s(journal::apply(&self.root, &self.edits, || self.verify())?)
        } else {
            Json::Null
        };
        Ok(Json::obj([
            ("edits", Json::Arr(changes)),
            ("applied", Json::Bool(apply)),
            ("restore", restore),
            (
                "reversal",
                Json::s("slime upgrade-diff CONSUMER --restore DIGEST"),
            ),
        ]))
    }
}
