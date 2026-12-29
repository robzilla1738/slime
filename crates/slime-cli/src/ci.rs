//! Read-only CI predictions. A full plan always delegates to the provider's
//! complete suite, even if the candidate has changed or removed the policy.
use slime_lsp::json::{obj, parse_json, JsonValue as Json};
use slime_pkg::{parse_toml, resolve_package_graph, TargetKind, TomlValue};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const POLICY: &str = "slime-ci.toml";
type Names = BTreeSet<String>;
type Jobs = BTreeMap<String, Job>;
type Reasons = BTreeMap<String, Names>;

#[derive(Debug, Clone)]
pub(crate) struct CiArgs {
    base: String,
    shadow_tip: Option<String>,
    assumed: Names,
    json: bool,
}

impl CiArgs {
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let usage = "usage: slime ci --plan --base REV [--json] [--shadow-tip REV [--assume-changed PATH]...]";
        let (mut base, mut plan, mut json) = (None, false, false);
        let mut shadow_tip = None;
        let mut assumed = Names::new();
        let mut args = args.iter();
        while let Some(flag) = args.next() {
            match flag.as_str() {
                "--plan" if !plan => plan = true,
                "--json" if !json => json = true,
                "--assume-changed" => {
                    let path = args.next().ok_or(usage)?;
                    if path.is_empty()
                        || path.starts_with('-')
                        || !Path::new(path)
                            .components()
                            .all(|c| matches!(c, Component::Normal(_)))
                    {
                        return Err(usage.into());
                    }
                    assumed.insert(path.clone());
                }
                "--base" | "--shadow-tip" => {
                    let rev = args.next().ok_or(usage)?;
                    let target = if flag == "--base" {
                        &mut base
                    } else {
                        &mut shadow_tip
                    };
                    if target.is_some() || rev.is_empty() || rev.starts_with('-') {
                        return Err(usage.into());
                    }
                    *target = Some(rev.clone());
                }
                _ => return Err(usage.into()),
            }
        }
        if !plan || (!assumed.is_empty() && shadow_tip.is_none()) {
            return Err(usage.into());
        }
        Ok(Self {
            base: base.ok_or(usage)?,
            shadow_tip,
            assumed,
            json,
        })
    }

    fn collect_plan(&self) -> Result<Plan, String> {
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        let mut plan = Plan::default();
        if let Err(reason) = plan.collect(&cwd, self) {
            plan.full.insert(reason);
        }
        Ok(plan)
    }

    pub(crate) fn render_json(&self) -> Result<String, String> {
        Ok(self.collect_plan()?.json(self).to_json_string())
    }

    pub fn run(self) -> Result<i32, String> {
        if self.json {
            println!("{}", self.render_json()?);
        } else {
            let plan = self.collect_plan()?;
            if self.shadow_tip.is_some() {
                println!("Historical projection against current policy and dependencies.");
            }
            println!("CI shadow plan for {} against {}", plan.head, self.base);
            for reason in &plan.full {
                println!("FULL: {reason}");
            }
            for (id, reasons) in plan.selected() {
                println!(
                    "  {id}: {}",
                    reasons.into_iter().collect::<Vec<_>>().join(", ")
                );
            }
            println!("Summary always required. Shadow plans cannot skip checks.");
        }
        Ok(0)
    }
}

#[derive(Default)]
struct Plan {
    head: String,
    base: String,
    dirty: bool,
    changed: Names,
    jobs: Jobs,
    reasons: Reasons,
    full: Names,
}

#[derive(Default)]
struct Job {
    paths: Names,
    packages: Names,
    cargo: Names,
    needs: Names,
}

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .map_err(|_| "git unavailable")?;
    if !output.status.success() {
        return Err(format!("git {} failed", args[0]));
    }
    String::from_utf8(output.stdout).map_err(|_| "non-UTF-8 git output".into())
}

fn revision(root: &Path, name: &str) -> Result<String, String> {
    let id = git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{name}^{{commit}}"),
        ],
    )?;
    Ok(id.trim_end().into())
}

fn diff(root: &Path, range: &[&str]) -> Result<Names, String> {
    // Name both sides of moves. NUL framing preserves tabs and newlines.
    let mut args = vec![
        "diff",
        "--name-only",
        "--no-renames",
        "--no-ext-diff",
        "--ignore-submodules=none",
        "-z",
    ];
    args.extend_from_slice(range);
    args.push("--");
    Ok(git(root, &args)?
        .split_terminator('\0')
        .map(String::from)
        .collect())
}

fn matches_path(patterns: &Names, path: &str) -> bool {
    patterns
        .iter()
        .any(|p| p == "." || path == p || (p.ends_with('/') && path.starts_with(p)))
}

fn global(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    path.starts_with(".github/")
        || path.starts_with(".cargo/")
        || matches!(
            file,
            POLICY
                | "Cargo.toml"
                | "slime.toml"
                | "build.rs"
                | "rust-toolchain"
                | "rust-toolchain.toml"
                | "package.json"
                | "package-lock.json"
                | "pnpm-lock.yaml"
                | ".gitmodules"
        )
        || file.ends_with(".lock")
}

impl Plan {
    fn collect(&mut self, cwd: &Path, args: &CiArgs) -> Result<(), String> {
        let root = PathBuf::from(
            git(cwd, &["rev-parse", "--show-toplevel"])?.trim_end_matches(['\r', '\n']),
        );
        self.head = revision(&root, args.shadow_tip.as_deref().unwrap_or("HEAD"))
            .map_err(|_| "candidate unavailable")?;
        let (jobs, full_paths) = policy(&root)?;
        self.jobs = jobs;
        self.base = revision(&root, &args.base).map_err(|_| "comparison base unavailable")?;
        self.changed = diff(&root, &[&self.base, &self.head])?;
        // A projection evaluates past paths against today's declarations. Keep
        // local edits out of the replay and report all hypothetical inputs.
        if args.shadow_tip.is_some() {
            self.changed.extend(args.assumed.iter().cloned());
            return self.classify(&root, &full_paths);
        }
        let mut local = diff(&root, &[&self.head])?;
        local.extend(diff(&root, &["--cached", &self.head])?);
        local.extend(
            git(&root, &["ls-files", "--others", "--exclude-standard", "-z"])?
                .split_terminator('\0')
                .map(String::from),
        );
        self.dirty = !local.is_empty();
        self.changed.extend(local);
        self.classify(&root, &full_paths)
    }

    fn classify(&mut self, root: &Path, full_paths: &Names) -> Result<(), String> {
        for path in &self.changed {
            if global(path) || matches_path(full_paths, path) {
                self.full.insert(format!("shared input: {path}"));
            }
        }
        if !self.full.is_empty() {
            return Ok(());
        }

        let cargo = if self.jobs.values().any(|j| !j.cargo.is_empty()) {
            cargo_inputs(root)?
        } else {
            BTreeMap::new()
        };
        let mut classified = Names::new();
        for (id, job) in &self.jobs {
            let mut inputs = job.paths.clone();
            for path in &job.packages {
                for target in [TargetKind::Native, TargetKind::Web] {
                    let graph = resolve_package_graph(&root.join(path), target)
                        .map_err(|_| format!("unresolved package graph: {path}"))?;
                    for pkg in graph.packages.values() {
                        inputs.insert(relative_input(root, &pkg.root)?);
                    }
                }
            }
            for name in &job.cargo {
                if name == "*" {
                    inputs.extend(cargo.values().flatten().cloned());
                } else {
                    inputs.extend(
                        cargo
                            .get(name)
                            .ok_or_else(|| format!("unknown Cargo package: {name}"))?
                            .iter()
                            .cloned(),
                    );
                }
            }
            for path in &self.changed {
                if matches_path(&inputs, path) {
                    classified.insert(path.to_owned());
                    self.reasons
                        .entry(id.clone())
                        .or_default()
                        .insert(format!("input: {path}"));
                }
            }
        }
        for path in self.changed.difference(&classified) {
            self.full.insert(format!("unclassified: {path}"));
        }
        // First expand downstream from changed producers. Only then add setup
        // jobs, so needing a shared builder does not invalidate all its users.
        loop {
            let before = self.reasons.len();
            for (id, job) in &self.jobs {
                for dep in &job.needs {
                    if self.reasons.contains_key(dep) {
                        self.reasons
                            .entry(id.clone())
                            .or_default()
                            .insert(format!("changed dependency: {dep}"));
                    }
                }
            }
            if before == self.reasons.len() {
                break;
            }
        }
        let mut pending: Vec<_> = self.reasons.keys().cloned().collect();
        while let Some(id) = pending.pop() {
            for dep in &self.jobs[&id].needs {
                if !self.reasons.contains_key(dep) {
                    pending.push(dep.clone());
                    self.reasons
                        .entry(dep.clone())
                        .or_default()
                        .insert(format!("required by: {id}"));
                }
            }
        }
        Ok(())
    }

    fn selected(&self) -> Reasons {
        if self.full.is_empty() {
            return self.reasons.clone();
        }
        self.jobs
            .keys()
            .map(|id| (id.clone(), Names::from(["full suite".into()])))
            .collect()
    }

    fn json(&self, args: &CiArgs) -> Json {
        fn array(set: &Names) -> Json {
            Json::Array(set.iter().cloned().map(Json::String).collect())
        }
        let selected = self.selected();
        let jobs = self
            .jobs
            .iter()
            .map(|(id, job)| {
                let action = if selected.contains_key(id) {
                    "run"
                } else {
                    "unaffected"
                };
                obj([
                    ("id", Json::String(id.clone())),
                    ("needs", array(&job.needs)),
                    ("action", Json::String(action.into())),
                    (
                        "reasons",
                        selected.get(id).map_or_else(|| Json::Array(vec![]), array),
                    ),
                ])
            })
            .collect();
        obj([
            ("schema_version", Json::Number(1.0)),
            ("shadow_only", Json::Bool(true)),
            ("base_requested", Json::String(args.base.clone())),
            (
                "historical_projection",
                Json::Bool(args.shadow_tip.is_some()),
            ),
            ("assumed_changed", array(&args.assumed)),
            ("base", Json::String(self.base.clone())),
            ("candidate", Json::String(self.head.clone())),
            (
                "dirty",
                if args.shadow_tip.is_some() {
                    Json::Null
                } else {
                    Json::Bool(self.dirty)
                },
            ),
            ("changed", array(&self.changed)),
            ("full", Json::Bool(!self.full.is_empty())),
            ("fallback_reasons", array(&self.full)),
            ("jobs", Json::Array(jobs)),
            ("required", array(&selected.into_keys().collect())),
            ("summary_required", Json::Bool(true)),
        ])
    }
}

fn relative_input(root: &Path, dir: &Path) -> Result<String, String> {
    // Git and Cargo can spell the same Windows checkout differently (for
    // example, `D:\...` and `\\?\D:\...`). Compare resolved paths while
    // still rejecting package dependencies outside the repository.
    let root = root.canonicalize().map_err(|_| "repository unavailable")?;
    let dir = dir.canonicalize().map_err(|_| "dependency unavailable")?;
    let dir = dir
        .strip_prefix(&root)
        .map_err(|_| "dependency outside repository")?;
    let path = dir
        .to_str()
        .ok_or("non-UTF-8 dependency")?
        .replace('\\', "/");
    Ok(if path.is_empty() {
        String::from(".")
    } else {
        format!("{path}/")
    })
}

fn cargo_inputs(root: &Path) -> Result<BTreeMap<String, Names>, String> {
    let output = Command::new("cargo")
        .current_dir(root)
        .args([
            "metadata",
            "--locked",
            "--offline",
            "--no-deps",
            "--format-version",
            "1",
        ])
        .output()
        .map_err(|_| "cargo unavailable")?;
    if !output.status.success() {
        return Err("cargo metadata failed".into());
    }
    let metadata =
        parse_json(std::str::from_utf8(&output.stdout).map_err(|_| "non-UTF-8 metadata")?)
            .map_err(|_| "invalid cargo metadata")?;
    let packages = metadata
        .get("packages")
        .and_then(Json::as_array)
        .ok_or("missing Cargo packages")?;
    let mut inputs = BTreeMap::new();
    let mut edges = BTreeMap::new();
    for pkg in packages {
        let get = |k| {
            pkg.get(k)
                .and_then(Json::as_str)
                .ok_or("missing package field")
        };
        let name = get("name")?;
        let manifest = Path::new(get("manifest_path")?);
        let dir = relative_input(
            root,
            manifest.parent().ok_or("invalid Cargo manifest path")?,
        )?;
        inputs.insert(name.to_owned(), Names::from([dir]));
        let deps = pkg
            .get("dependencies")
            .and_then(Json::as_array)
            .ok_or("missing Cargo dependencies")?;
        let mut local = Names::new();
        for dep in deps
            .iter()
            .filter(|d| d.get("path").and_then(Json::as_str).is_some())
        {
            local.insert(
                dep.get("name")
                    .and_then(Json::as_str)
                    .ok_or("missing dependency name")?
                    .to_owned(),
            );
        }
        edges.insert(name, local);
    }
    loop {
        let mut changed = false;
        for (name, deps) in &edges {
            for dep in deps {
                let inherited = inputs
                    .get(dep)
                    .ok_or_else(|| format!("unknown Cargo path dependency: {dep}"))?
                    .clone();
                let paths = inputs.get_mut(*name).ok_or("missing Cargo package")?;
                let size = paths.len();
                paths.extend(inherited);
                changed |= size != paths.len();
            }
        }
        if !changed {
            return Ok(inputs);
        }
    }
}

type Table = BTreeMap<String, TomlValue>;

fn list(table: &Table, key: &str) -> Result<Names, String> {
    let Some(value) = table.get(key) else {
        return Ok(Names::new());
    };
    value
        .as_array()
        .ok_or_else(|| format!("expected array for {key}"))?
        .iter()
        .map(|v| {
            v.as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| format!("invalid item in {key}"))
        })
        .collect()
}

fn policy(root: &Path) -> Result<(Jobs, Names), String> {
    let source = fs::read_to_string(root.join(POLICY)).map_err(|_| "CI policy unavailable")?;
    let doc = parse_toml(&source).map_err(|e| format!("invalid CI policy: {e}"))?;
    if doc.get("version").and_then(TomlValue::as_int) != Some(1)
        || doc
            .keys()
            .any(|k| !matches!(k.as_str(), "version" | "full" | "jobs"))
    {
        return Err("unsupported CI policy".into());
    }
    let full = list(&doc, "full")?;
    let mut jobs = Jobs::new();
    for (id, entry) in doc
        .get("jobs")
        .and_then(TomlValue::as_table)
        .ok_or("no CI jobs")?
    {
        let t = entry.as_table().ok_or("expected CI job table")?;
        if t.keys()
            .any(|k| !matches!(k.as_str(), "paths" | "needs" | "packages" | "cargo"))
        {
            return Err(format!("unknown field in job {id}"));
        }
        let job = Job {
            paths: list(t, "paths")?,
            packages: list(t, "packages")?,
            cargo: list(t, "cargo")?,
            needs: list(t, "needs")?,
        };
        for path in job.paths.iter().chain(&job.packages).chain(&full) {
            if path != "."
                && (!Path::new(path)
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
                    || path.contains(['*', '?', '\\']))
            {
                return Err(format!("expected literal repository path: {path}"));
            }
        }
        jobs.insert(id.to_owned(), job);
    }
    if jobs.is_empty() {
        return Err("empty CI job list".into());
    }
    let mut ready = Names::new();
    while ready.len() < jobs.len() {
        let before = ready.len();
        for (id, job) in &jobs {
            if job.needs.is_subset(&ready) {
                ready.insert(id.clone());
            }
        }
        if before == ready.len() {
            return Err("cyclic or missing CI prerequisite".into());
        }
    }
    Ok((jobs, full))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadow_projection_requires_explicit_endpoints_and_local_paths() {
        let parse = |args: &str| {
            CiArgs::parse(
                &args
                    .split_whitespace()
                    .map(String::from)
                    .collect::<Vec<_>>(),
            )
        };
        for invalid in [
            "--plan --base HEAD --assume-changed docs/page.md",
            "--plan --base HEAD --shadow-tip HEAD --shadow-tip HEAD",
            "--plan --base HEAD --shadow-tip HEAD --assume-changed ../escape",
            "--plan --base HEAD --shadow-tip HEAD --assume-changed /outside",
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
        let normal = parse("--plan --base HEAD").expect("normal plan");
        assert!(normal.shadow_tip.is_none());
        let shadow = parse(
            "--plan --base HEAD --shadow-tip HEAD --assume-changed site/a --assume-changed docs/b",
        )
        .expect("historical plan");
        assert_eq!(shadow.shadow_tip.as_deref(), Some("HEAD"));
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .expect("checkout");
        let (jobs, full) = policy(&root).expect("repository policy");
        let mut plan = Plan {
            jobs,
            changed: shadow.assumed,
            ..Plan::default()
        };
        plan.classify(&root, &full).expect("project paths");
        assert_eq!(
            plan.changed,
            Names::from(["docs/b".into(), "site/a".into()])
        );
        assert!(plan.full.is_empty());
        assert_eq!(
            plan.selected().into_keys().collect::<Vec<_>>(),
            ["compiler", "docs", "site", "wasm"]
        );
    }

    #[test]
    fn compiler_repository_policy_follows_consumers_and_producers() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .expect("checkout");
        let select = |path: &str| {
            let (jobs, full) = policy(&root).expect("project policy");
            let mut plan = Plan {
                jobs,
                changed: Names::from([path.into()]),
                ..Plan::default()
            };
            plan.classify(&root, &full).expect("resolve graph");
            assert!(plan.full.is_empty(), "{:?}", plan.full);
            plan.selected().into_keys().collect::<Names>()
        };
        let docs = select("docs/spec/00-overview.md");
        assert!(docs.contains("docs") && !docs.contains("windows-msvc"));
        let site = select("site/playground.mjs");
        assert!(site.contains("site") && site.contains("wasm") && !site.contains("shop"));
        let shop = select("apps/slime_shop/payments/src/lib.slime");
        assert!(shop.contains("shop-recovery") && !shop.contains("order-service"));
        let shared = select("packages/order_policy/src/lib.slime");
        assert!(shared.contains("importer") && shared.contains("order-service"));
        assert!(shared.contains("wasm-determinism") && shared.contains("wasm-macos"));
        let shader = select("crates/slime-gpu/src/ir.rs");
        assert!(shader.contains("workspace") && shader.contains("windows-msvc"));
    }
}
