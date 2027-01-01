//! Single declared build graph for workspaces, additive-only features,
//! multi-target recipes, foreign libraries, tests, and packaging with a shared
//! host-independent content-addressed cache key.

use slime_llvm::targets::{resolve_target, validate_link_mode, LinkMode};
use slime_lsp::json::{parse_json, JsonValue};
use slime_pkg::sha256_hex;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum NodeKind {
    Package,
    ForeignLib,
    Test,
    Bundle,
}

impl NodeKind {
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "package" => Ok(Self::Package),
            "foreign_lib" => Ok(Self::ForeignLib),
            "test" => Ok(Self::Test),
            "bundle" => Ok(Self::Bundle),
            other => Err(format!(
                "unknown build graph node kind `{other}` (expected package|foreign_lib|test|bundle)"
            )),
        }
    }

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Package => "package",
            Self::ForeignLib => "foreign_lib",
            Self::Test => "test",
            Self::Bundle => "bundle",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FeatureSpec {
    pub(crate) name: String,
    /// Additive edges only: activating `name` also enables each entry here.
    pub(crate) enables: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GraphNode {
    pub(crate) id: String,
    pub(crate) kind: NodeKind,
    /// Relative POSIX path inside workspace (never absolute, never `..`).
    pub(crate) rel_path: String,
    pub(crate) input_sha256: String,
    pub(crate) deps: BTreeSet<String>,
    pub(crate) enabled_features: BTreeSet<String>,
    pub(crate) targets: BTreeSet<String>,
    pub(crate) link_mode: LinkMode,
    pub(crate) profile: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceGraph {
    pub(crate) schema_version: u32,
    pub(crate) workspace_name: String,
    pub(crate) features: BTreeMap<String, FeatureSpec>,
    pub(crate) nodes: BTreeMap<String, GraphNode>,
}

impl WorkspaceGraph {
    /// Parses a declared `slime.graph.json` manifest strictly.
    pub(crate) fn from_json(text: &str) -> Result<Self, String> {
        let root = parse_json(text).map_err(|e| format!("invalid build graph JSON: {e}"))?;
        let schema_version = root
            .get("schema_version")
            .and_then(JsonValue::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .ok_or("build graph missing integer `schema_version`")?;
        let workspace_name = req_str(&root, "workspace_name")?.to_owned();

        let mut features = BTreeMap::new();
        if let Some(fval) = root.get("features") {
            let JsonValue::Object(fmap) = fval else {
                return Err("build graph `features` must be an object".to_owned());
            };
            for (name, spec_val) in fmap {
                let enables = req_str_set(spec_val, "enables")?;
                features.insert(
                    name.clone(),
                    FeatureSpec {
                        name: name.clone(),
                        enables,
                    },
                );
            }
        }

        let nodes_val = root
            .get("nodes")
            .and_then(JsonValue::as_array)
            .ok_or("build graph missing array `nodes`")?;
        let mut nodes = BTreeMap::new();
        for item in nodes_val {
            let id = req_str(item, "id")?.to_owned();
            if nodes.contains_key(&id) {
                return Err(format!("duplicate build graph node `{id}`"));
            }
            let kind = NodeKind::parse(req_str(item, "kind")?)?;
            let rel_path = req_str(item, "rel_path")?.to_owned();
            let input_sha256 = req_str(item, "input_sha256")?.to_owned();
            let deps = req_str_set(item, "deps")?;
            let enabled_features = req_str_set(item, "enabled_features")?;
            let targets = req_str_set(item, "targets")?;
            let link_mode =
                LinkMode::parse(req_str(item, "link_mode")?).map_err(|e| e.message)?;
            let profile = req_str(item, "profile")?.to_owned();
            nodes.insert(
                id.clone(),
                GraphNode {
                    id,
                    kind,
                    rel_path,
                    input_sha256,
                    deps,
                    enabled_features,
                    targets,
                    link_mode,
                    profile,
                },
            );
        }

        Ok(Self {
            schema_version,
            workspace_name,
            features,
            nodes,
        })
    }

    /// Rejects non-additive features, unsafe/absolute paths, unknown/planned
    /// targets, missing dependencies, and dependency cycles.
    pub(crate) fn validate(&self) -> Result<Vec<String>, String> {
        if self.schema_version != 1 {
            return Err(format!(
                "unsupported build graph schema {}",
                self.schema_version
            ));
        }
        if self.workspace_name.trim().is_empty() {
            return Err("workspace_name cannot be empty".to_owned());
        }
        for (name, spec) in &self.features {
            if name != &spec.name {
                return Err(format!(
                    "feature key `{name}` does not match spec `{}`",
                    spec.name
                ));
            }
            if is_non_additive_feature_token(name) {
                return Err(format!(
                    "feature `{name}` violates additive-only rule (cannot negate or remove features)"
                ));
            }
            for edge in &spec.enables {
                if is_non_additive_feature_token(edge) {
                    return Err(format!(
                        "feature `{name}` edge `{edge}` violates additive-only rule"
                    ));
                }
                if !self.features.contains_key(edge) {
                    return Err(format!(
                        "feature `{name}` enables undeclared feature `{edge}`"
                    ));
                }
            }
        }
        if self.nodes.is_empty() {
            return Err("build graph nodes cannot be empty".to_owned());
        }
        for (id, node) in &self.nodes {
            if id != &node.id {
                return Err(format!("node key `{id}` does not match id `{}`", node.id));
            }
            validate_node_id(id)?;
            validate_rel_path(&node.rel_path)
                .map_err(|e| format!("node `{id}` invalid rel_path: {e}"))?;
            if node.input_sha256.len() != 64
                || !node.input_sha256.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(format!(
                    "node `{id}` input_sha256 must be a 64-char hex digest"
                ));
            }
            for dep in &node.deps {
                if !self.nodes.contains_key(dep) {
                    return Err(format!("node `{id}` depends on missing node `{dep}`"));
                }
            }
            for feat in &node.enabled_features {
                if is_non_additive_feature_token(feat) {
                    return Err(format!(
                        "node `{id}` feature `{feat}` violates additive-only rule"
                    ));
                }
                if !self.features.contains_key(feat) {
                    return Err(format!(
                        "node `{id}` enables undeclared feature `{feat}`"
                    ));
                }
            }
            if node.targets.is_empty() {
                return Err(format!("node `{id}` must declare at least one target"));
            }
            for triple in &node.targets {
                let desc =
                    resolve_target(triple).map_err(|e| format!("node `{id}`: {}", e.message))?;
                validate_link_mode(desc, node.link_mode)
                    .map_err(|e| format!("node `{id}`: {}", e.message))?;
            }
        }
        self.topo_sort()
    }

    /// Computes transitive feature closure monotonically (order-independent).
    pub(crate) fn expand_features(
        &self,
        initial: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>, String> {
        let mut active = BTreeSet::new();
        let mut stack = Vec::new();
        for f in initial {
            if is_non_additive_feature_token(f) {
                return Err(format!("non-additive feature `{f}` is forbidden"));
            }
            if !self.features.contains_key(f) {
                return Err(format!("undeclared feature `{f}`"));
            }
            if active.insert(f.clone()) {
                stack.push(f.clone());
            }
        }
        while let Some(cur) = stack.pop() {
            if let Some(spec) = self.features.get(&cur) {
                for next in &spec.enables {
                    if active.insert(next.clone()) {
                        stack.push(next.clone());
                    }
                }
            }
        }
        Ok(active)
    }

    /// Host-independent content-addressed cache key for `(node_id, target)`.
    /// Deliberately excludes cwd, absolute paths, clock, username, hostname,
    /// PID, and ambient environment variables.
    pub(crate) fn cache_key(
        &self,
        node_id: &str,
        target_spec: &str,
        compiler_digest: &str,
    ) -> Result<String, String> {
        let mut memo = BTreeMap::new();
        let mut visiting = BTreeSet::new();
        self.cache_key_inner(node_id, target_spec, compiler_digest, &mut memo, &mut visiting)
    }

    fn cache_key_inner<'a>(
        &'a self,
        node_id: &'a str,
        target_spec: &str,
        compiler_digest: &str,
        memo: &mut BTreeMap<&'a str, String>,
        visiting: &mut BTreeSet<&'a str>,
    ) -> Result<String, String> {
        if let Some(cached) = memo.get(node_id) {
            return Ok(cached.clone());
        }
        if !visiting.insert(node_id) {
            return Err(format!("dependency cycle involving node `{node_id}`"));
        }
        let node = self
            .nodes
            .get(node_id)
            .ok_or_else(|| format!("missing node `{node_id}`"))?;
        let desc = resolve_target(target_spec).map_err(|e| e.message)?;
        let mut buf = Vec::new();
        let feed = |out: &mut Vec<u8>, tag: &str, val: &str| {
            out.extend_from_slice(&(tag.len() as u64).to_le_bytes());
            out.extend_from_slice(tag.as_bytes());
            out.extend_from_slice(&(val.len() as u64).to_le_bytes());
            out.extend_from_slice(val.as_bytes());
        };
        feed(&mut buf, "schema", "slime-build-graph-v1");
        feed(&mut buf, "workspace", &self.workspace_name);
        feed(&mut buf, "compiler", compiler_digest);
        feed(&mut buf, "node", &node.id);
        feed(&mut buf, "kind", node.kind.as_str());
        feed(&mut buf, "rel_path", &node.rel_path);
        feed(&mut buf, "input_sha256", &node.input_sha256);
        feed(&mut buf, "profile", &node.profile);
        feed(&mut buf, "link_mode", node.link_mode.as_str());
        feed(&mut buf, "target_triple", desc.triple);
        feed(&mut buf, "data_layout", desc.data_layout);
        feed(&mut buf, "usize_rule", desc.usize_rule.rule_id);
        feed(&mut buf, "runtime_id", desc.runtime_id);
        feed(&mut buf, "cpu_min", desc.cpu_feature_min);
        for feat in self.expand_features(&node.enabled_features)? {
            feed(&mut buf, "feat", &feat);
        }
        for dep in &node.deps {
            let dep_key =
                self.cache_key_inner(dep.as_str(), desc.triple, compiler_digest, memo, visiting)?;
            feed(&mut buf, "dep", &dep_key);
        }
        visiting.remove(node_id);
        let key = sha256_hex(&buf);
        memo.insert(node_id, key.clone());
        Ok(key)
    }

    pub(crate) fn graph_digest(&self, compiler_digest: &str) -> Result<String, String> {
        let order = self.validate()?;
        let mut buf = Vec::new();
        for id in order {
            let node = &self.nodes[&id];
            let mut canonical_triples = BTreeSet::new();
            for target in &node.targets {
                let desc = resolve_target(target).map_err(|e| e.message)?;
                canonical_triples.insert(desc.triple);
            }
            for triple in canonical_triples {
                let key = self.cache_key(&id, triple, compiler_digest)?;
                buf.extend_from_slice(id.as_bytes());
                buf.push(b':');
                buf.extend_from_slice(triple.as_bytes());
                buf.push(b'=');
                buf.extend_from_slice(key.as_bytes());
                buf.push(b'\n');
            }
        }
        Ok(sha256_hex(&buf))
    }

    fn topo_sort(&self) -> Result<Vec<String>, String> {
        let mut state: BTreeMap<&str, u8> = BTreeMap::new();
        let mut order = Vec::with_capacity(self.nodes.len());
        fn visit<'a>(
            id: &'a str,
            nodes: &'a BTreeMap<String, GraphNode>,
            state: &mut BTreeMap<&'a str, u8>,
            order: &mut Vec<String>,
        ) -> Result<(), String> {
            match state.get(id).copied().unwrap_or(0) {
                2 => return Ok(()),
                1 => return Err(format!("dependency cycle involving node `{id}`")),
                _ => {}
            }
            state.insert(id, 1);
            if let Some(node) = nodes.get(id) {
                for dep in &node.deps {
                    visit(dep.as_str(), nodes, state, order)?;
                }
            }
            state.insert(id, 2);
            order.push(id.to_owned());
            Ok(())
        }
        for id in self.nodes.keys() {
            visit(id.as_str(), &self.nodes, &mut state, &mut order)?;
        }
        Ok(order)
    }
}

fn req_str<'a>(obj: &'a JsonValue, key: &str) -> Result<&'a str, String> {
    obj.get(key)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| format!("build graph missing string `{key}`"))
}

fn req_str_set(obj: &JsonValue, key: &str) -> Result<BTreeSet<String>, String> {
    let arr = obj
        .get(key)
        .and_then(JsonValue::as_array)
        .ok_or_else(|| format!("build graph missing array `{key}`"))?;
    let mut out = BTreeSet::new();
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| format!("build graph `{key}` entries must be strings"))?;
        out.insert(s.to_owned());
    }
    Ok(out)
}

fn is_non_additive_feature_token(tok: &str) -> bool {
    let lower = tok.to_ascii_lowercase();
    tok.is_empty()
        || tok.starts_with('!')
        || tok.starts_with('-')
        || lower == "no-default-features"
        || lower == "no_default_features"
        || lower.starts_with("disable")
        || lower.starts_with("without-")
        || lower.starts_with("without_")
        || lower.starts_with("remove-")
        || lower.starts_with("remove_")
        || lower.contains("conflict")
}

fn validate_node_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id == "."
        || id == ".."
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    {
        return Err(format!(
            "invalid build graph node id `{id}` (expected safe ASCII identifier without path separators)"
        ));
    }
    Ok(())
}

fn validate_rel_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("path cannot be empty".to_owned());
    }
    if path.starts_with('/') || path.starts_with('\\') || path.contains(':') {
        return Err(format!(
            "absolute path `{path}` is forbidden in reproducible build graph"
        ));
    }
    if path.contains('\\') {
        return Err(format!("use POSIX `/` separators in `{path}`"));
    }
    if path
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(format!(
            "path `{path}` must be normalized without `.`, `..`, or empty segments"
        ));
    }
    Ok(())
}

/// Result of executing or restoring one `(node, target)` unit from the shared cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExecutedNode {
    pub(crate) id: String,
    pub(crate) kind: NodeKind,
    pub(crate) target: String,
    pub(crate) cache_key: String,
    pub(crate) hit: bool,
    pub(crate) artifact_path: PathBuf,
    pub(crate) artifact_sha256: String,
    pub(crate) bytes: u64,
    pub(crate) elapsed_ms: u64,
}

/// Summary of executing a full multi-node `slime.graph.json` workspace build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GraphBuildReport {
    pub(crate) graph_digest: String,
    pub(crate) cache_dir: PathBuf,
    pub(crate) nodes: Vec<ExecutedNode>,
    pub(crate) cache_hits: usize,
    pub(crate) cache_misses: usize,
    pub(crate) total_elapsed_ms: u64,
}

/// Deterministic content SHA-256 over a node's file or directory tree (sorted
/// POSIX-relative paths and raw file bytes; skips cache/output directories and
/// excludes mtime, uid, gid, and absolute host paths).
pub(crate) fn workspace_node_sha256(path: &Path) -> Result<String, String> {
    if !path.exists() {
        return Err(format!("missing build graph node path `{}`", path.display()));
    }
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if path.is_file() {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("non-UTF-8 file name `{}`", path.display()))?;
        files.push((name.to_owned(), path.to_path_buf()));
    } else {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
            let mut entries: Vec<_> = fs::read_dir(dir)
                .map_err(|e| format!("failed to read `{}`: {e}", dir.display()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("failed to iterate `{}`: {e}", dir.display()))?;
            entries.sort_by_key(|e| e.file_name());
            for ent in entries {
                let name = ent.file_name();
                let name_str = name.to_string_lossy();
                if matches!(
                    name_str.as_ref(),
                    ".slime-cache" | ".slime-native" | "target" | "out" | "dist"
                ) {
                    continue;
                }
                let p = ent.path();
                let ft = ent
                    .file_type()
                    .map_err(|e| format!("failed to stat `{}`: {e}", p.display()))?;
                if ft.is_dir() {
                    walk(root, &p, out)?;
                } else if ft.is_file() {
                    let rel = p
                        .strip_prefix(root)
                        .map_err(|e| format!("strip_prefix failed: {e}"))?
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("/");
                    out.push((rel, p));
                }
            }
            Ok(())
        }
        walk(path, path, &mut files)?;
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut buf = Vec::new();
    for (rel, full) in files {
        let data = fs::read(&full)
            .map_err(|e| format!("failed to read `{}`: {e}", full.display()))?;
        buf.extend_from_slice(&(rel.len() as u64).to_le_bytes());
        buf.extend_from_slice(rel.as_bytes());
        buf.extend_from_slice(&(data.len() as u64).to_le_bytes());
        buf.extend_from_slice(&data);
    }
    Ok(sha256_hex(&buf))
}

fn cache_entry_dir(cache_dir: &Path, key: &str) -> PathBuf {
    let prefix = if key.len() >= 2 { &key[..2] } else { "00" };
    cache_dir.join(prefix).join(key)
}

fn write_file_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
    }
    let tmp = dest.with_extension(format!("tmp.{}", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| format!("failed to write `{}`: {e}", tmp.display()))?;
    fs::rename(&tmp, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("failed to rename `{}` -> `{}`: {e}", tmp.display(), dest.display())
    })
}

fn default_artifact_name(node: &GraphNode, canonical_triple: &str) -> String {
    let os = resolve_target(canonical_triple).ok().map(|d| d.os);
    match node.kind {
        NodeKind::Package
            if matches!(
                os,
                Some(slime_llvm::targets::Os::Browser | slime_llvm::targets::Os::Wasi)
            ) =>
        {
            format!("{}.wasm", node.id)
        }
        NodeKind::Package if matches!(os, Some(slime_llvm::targets::Os::Windows)) => {
            format!("{}.exe", node.id)
        }
        NodeKind::Package => node.id.clone(),
        NodeKind::ForeignLib => format!("lib{}.a", node.id),
        NodeKind::Test => format!("{}.test.json", node.id),
        NodeKind::Bundle => format!("{}.bundle.json", node.id),
    }
}

/// Validates, checks node input digests, schedules topologically, and executes
/// every `(node, target)` through a content-addressed shared cache.
pub(crate) fn execute_graph<F>(
    graph: &WorkspaceGraph,
    workspace_root: &Path,
    out_root: &Path,
    cache_dir: &Path,
    compiler_digest: &str,
    mut executor: F,
) -> Result<GraphBuildReport, String>
where
    F: FnMut(&GraphNode, &str, &Path, &[ExecutedNode]) -> Result<Vec<u8>, String>,
{
    let total_t0 = Instant::now();
    let order = graph.validate()?;
    let graph_digest = graph.graph_digest(compiler_digest)?;
    fs::create_dir_all(cache_dir)
        .map_err(|e| format!("failed to create cache `{}`: {e}", cache_dir.display()))?;
    fs::create_dir_all(out_root)
        .map_err(|e| format!("failed to create output `{}`: {e}", out_root.display()))?;

    // Verify declared input_sha256 against actual workspace files before executing anything.
    for id in &order {
        let node = &graph.nodes[id];
        let node_path = workspace_root.join(&node.rel_path);
        let actual = workspace_node_sha256(&node_path)?;
        if actual != node.input_sha256 {
            return Err(format!(
                "node `{id}` input_sha256 mismatch at `{}`: declared {}, actual {}",
                node.rel_path, node.input_sha256, actual
            ));
        }
    }

    let mut executed: Vec<ExecutedNode> = Vec::new();
    let mut cache_hits = 0usize;
    let mut cache_misses = 0usize;

    for id in order {
        let node = &graph.nodes[&id];
        let mut canonical_triples = BTreeSet::new();
        for target in &node.targets {
            let desc = resolve_target(target).map_err(|e| e.message)?;
            canonical_triples.insert(desc.triple.to_owned());
        }
        for triple in canonical_triples {
            let t0 = Instant::now();
            let key = graph.cache_key(&id, &triple, compiler_digest)?;
            let entry_dir = cache_entry_dir(cache_dir, &key);
            let payload_path = entry_dir.join("payload");
            let sha_path = entry_dir.join("sha256");
            let artifact_name = default_artifact_name(node, &triple);
            let out_path = out_root.join(&id).join(&triple).join(&artifact_name);

            let (bytes, sha, hit) = if payload_path.is_file() && sha_path.is_file() {
                let data = fs::read(&payload_path)
                    .map_err(|e| format!("failed to read cache `{}`: {e}", payload_path.display()))?;
                let expected_sha = fs::read_to_string(&sha_path)
                    .map_err(|e| format!("failed to read cache sha `{}`: {e}", sha_path.display()))?;
                let expected_sha = expected_sha.trim();
                let actual_sha = sha256_hex(&data);
                if actual_sha != expected_sha {
                    return Err(format!(
                        "corrupted build graph cache entry `{key}` for node `{id}`: expected sha256 {expected_sha}, got {actual_sha}"
                    ));
                }
                cache_hits += 1;
                (data, actual_sha, true)
            } else {
                let dep_outputs: Vec<ExecutedNode> = executed
                    .iter()
                    .filter(|e| node.deps.contains(&e.id))
                    .cloned()
                    .collect();
                let node_path = workspace_root.join(&node.rel_path);
                let data = executor(node, &triple, &node_path, &dep_outputs)?;
                let actual_sha = sha256_hex(&data);
                write_file_atomic(&payload_path, &data)?;
                write_file_atomic(&sha_path, format!("{actual_sha}\n").as_bytes())?;
                cache_misses += 1;
                (data, actual_sha, false)
            };

            write_file_atomic(&out_path, &bytes)?;
            let elapsed_ms = t0.elapsed().as_millis() as u64;
            executed.push(ExecutedNode {
                id: id.clone(),
                kind: node.kind,
                target: triple,
                cache_key: key,
                hit,
                artifact_path: out_path,
                artifact_sha256: sha,
                bytes: bytes.len() as u64,
                elapsed_ms,
            });
        }
    }

    Ok(GraphBuildReport {
        graph_digest,
        cache_dir: cache_dir.to_path_buf(),
        nodes: executed,
        cache_hits,
        cache_misses,
        total_elapsed_ms: total_t0.elapsed().as_millis() as u64,
    })
}

fn compile_foreign_lib(node: &GraphNode, triple: &str, node_path: &Path) -> Result<Vec<u8>, String> {
    let mut c_files = Vec::new();
    if node_path.is_file() {
        c_files.push(node_path.to_path_buf());
    } else {
        let mut ents: Vec<_> = fs::read_dir(node_path)
            .map_err(|e| format!("failed to read `{}`: {e}", node_path.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("failed to iterate `{}`: {e}", node_path.display()))?;
        ents.sort_by_key(|e| e.file_name());
        for ent in ents {
            let p = ent.path();
            if p.extension().and_then(|s| s.to_str()) == Some("c") {
                c_files.push(p);
            }
        }
    }
    if c_files.is_empty() {
        return Err(format!(
            "foreign_lib node `{}` at `{}` contains no `.c` sources",
            node.id,
            node_path.display()
        ));
    }
    let tmp_dir = std::env::temp_dir().join(format!(
        "slime_graph_clib_{}_{}",
        node.id,
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir)
        .map_err(|e| format!("failed to create `{}`: {e}", tmp_dir.display()))?;
    let cc = std::env::var("CC");
    let default_cc = {
        if slime_llvm::driver::is_cross_triple(triple) {
            "clang"
        } else {
            "cc"
        }
    };
    let mut objs = Vec::with_capacity(c_files.len());
    for (idx, c_file) in c_files.iter().enumerate() {
        let obj_path = tmp_dir.join(format!("{}_{idx}.o", node.id));
        let mut cmd = match &cc {
            Ok(explicit) => std::process::Command::new(explicit),
            Err(_) => slime_llvm::compiler::command(default_cc)?,
        };
        let cc = cmd.get_program().to_string_lossy().into_owned();
        cmd.envs(slime_llvm::targets::sanitize_env_for_repro())
            .args(["-std=c11", "-O2", "-c"]);
        if slime_llvm::driver::is_cross_triple(triple) {
            cmd.args(["--target", triple]);
        }
        cmd.arg(c_file).arg("-o").arg(&obj_path);
        let out = cmd
            .output()
            .map_err(|e| format!("failed to invoke `{cc}` for foreign_lib `{}`: {e}", node.id))?;
        if !out.status.success() {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(format!(
                "foreign_lib `{}` failed to compile `{}`: {}",
                node.id,
                c_file.display(),
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        objs.push(obj_path);
    }
    let archive_path = tmp_dir.join(format!("lib{}.a", node.id));
    let tool = super::archiver(triple);
    let ar_out = super::archive(&archive_path, &objs[0], &objs[1..], tool)
        .map_err(|e| format!("failed to run `{tool}` for foreign_lib `{}`: {e}", node.id))?;
    if !ar_out.status.success() {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(format!(
            "foreign_lib `{}` archive failed: {}",
            node.id,
            String::from_utf8_lossy(&ar_out.stderr)
        ));
    }
    let bytes = fs::read(&archive_path)
        .map_err(|e| format!("failed to read `{}`: {e}", archive_path.display()));
    let _ = fs::remove_dir_all(&tmp_dir);
    bytes
}

fn build_bundle_manifest(graph: &WorkspaceGraph, node: &GraphNode, deps: &[ExecutedNode]) -> Vec<u8> {
    let mut sorted = deps.to_vec();
    sorted.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.target.cmp(&b.target)));
    let mut out = String::new();
    let _ = write!(
        out,
        "{{\"schema_version\":1,\"workspace\":\"{}\",\"bundle\":\"{}\",\"deps\":[",
        crate::commands::json_escape(&graph.workspace_name),
        crate::commands::json_escape(&node.id),
    );
    for (i, d) in sorted.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"id\":\"{}\",\"kind\":\"{}\",\"target\":\"{}\",\"cache_key\":\"{}\",\"sha256\":\"{}\",\"bytes\":{}}}",
            crate::commands::json_escape(&d.id),
            d.kind.as_str(),
            crate::commands::json_escape(&d.target),
            d.cache_key,
            d.artifact_sha256,
            d.bytes,
        );
    }
    out.push_str("]}\n");
    out.into_bytes()
}

/// CLI entrypoint executing a declared `slime.graph.json` workspace build.
pub(crate) fn cmd_build_graph(
    graph_path: &Path,
    out_dir: &Path,
    json: bool,
    offline: bool,
    locked: bool,
) -> Result<i32, String> {
    let text = fs::read_to_string(graph_path)
        .map_err(|e| format!("failed to read `{}`: {e}", graph_path.display()))?;
    let graph = WorkspaceGraph::from_json(&text)?;
    let workspace_root = graph_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let cache_dir = std::env::var_os("SLIME_BUILD_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace_root.join(".slime-cache").join("graph-v1"));
    let compiler_digest = super::provenance::COMPILER_CONTENT_SHA256;
    let exe = std::env::current_exe().map_err(|e| format!("cannot locate slime binary: {e}"))?;

    let report = execute_graph(
        &graph,
        workspace_root,
        out_dir,
        &cache_dir,
        compiler_digest,
        |node, triple, node_path, deps| match node.kind {
            NodeKind::ForeignLib => compile_foreign_lib(node, triple, node_path),
            NodeKind::Bundle => Ok(build_bundle_manifest(&graph, node, deps)),
            NodeKind::Package => {
                let tmp_out = std::env::temp_dir().join(format!(
                    "slime_graph_pkg_{}_{}",
                    node.id,
                    std::process::id()
                ));
                let _ = fs::remove_dir_all(&tmp_out);
                fs::create_dir_all(&tmp_out)
                    .map_err(|e| format!("failed to create `{}`: {e}", tmp_out.display()))?;
                let desc = resolve_target(triple).map_err(|e| e.message)?;
                let mut cmd = std::process::Command::new(&exe);
                cmd.envs(slime_llvm::targets::sanitize_env_for_repro())
                    .arg("build")
                    .arg(node_path);
                let is_wasm = matches!(
                    desc.os,
                    slime_llvm::targets::Os::Browser | slime_llvm::targets::Os::Wasi
                );
                if is_wasm {
                    cmd.args(["--target", "web", "--target-triple", desc.triple]);
                } else {
                    cmd.args(["--target", "native", "--target-triple", desc.triple]);
                    cmd.args(["--link", node.link_mode.as_str()]);
                }
                if node.profile == "release" {
                    cmd.arg("--release");
                } else {
                    cmd.arg("--dev");
                }
                let expanded = graph.expand_features(&node.enabled_features)?;
                if !expanded.is_empty() {
                    let list: Vec<String> = expanded.into_iter().collect();
                    cmd.args(["--features", &list.join(",")]);
                }
                if offline {
                    cmd.arg("--offline");
                }
                if locked {
                    cmd.arg("--locked");
                }
                cmd.args(["--out"]).arg(&tmp_out);
                // Keep declared package trees read-only across repeated graph builds so
                // an auto-generated or refreshed `slime.lock` never invalidates `input_sha256`.
                let lock_path = node_path.join("slime.lock");
                let prev_lock = fs::read(&lock_path).ok();
                let out = cmd
                    .output()
                    .map_err(|e| format!("failed to execute package node `{}`: {e}", node.id));
                match prev_lock {
                    Some(bytes) => {
                        if fs::read(&lock_path).ok().as_deref() != Some(bytes.as_slice()) {
                            let _ = fs::write(&lock_path, bytes);
                        }
                    }
                    None => {
                        let _ = fs::remove_file(&lock_path);
                    }
                }
                let out = out?;
                if !out.status.success() {
                    let _ = fs::remove_dir_all(&tmp_out);
                    return Err(format!(
                        "package node `{}` failed for `{triple}`:\n{}",
                        node.id,
                        String::from_utf8_lossy(&out.stderr)
                    ));
                }
                // Pick the primary compiled artifact deterministically (`.wasm`, `.exe`, or node binary).
                let mut candidates = Vec::new();
                for ent in fs::read_dir(&tmp_out)
                    .map_err(|e| format!("failed to read `{}`: {e}", tmp_out.display()))?
                {
                    let ent = ent.map_err(|e| format!("read_dir failed: {e}"))?;
                    let p = ent.path();
                    if !p.is_file() {
                        continue;
                    }
                    let name = ent.file_name().to_string_lossy().into_owned();
                    let matches_wasm = is_wasm && name.ends_with(".wasm");
                    let matches_native = !is_wasm
                        && !name.ends_with(".json")
                        && !name.ends_with(".d.ts")
                        && !name.ends_with(".d.mts")
                        && !name.ends_with(".mjs")
                        && !name.ends_with(".sym")
                        && !name.ends_with(".slime");
                    if matches_wasm || matches_native {
                        candidates.push((name, p));
                    }
                }
                candidates.sort_by(|a, b| a.0.cmp(&b.0));
                let Some((_, primary)) = candidates.into_iter().next() else {
                    let _ = fs::remove_dir_all(&tmp_out);
                    return Err(format!("package node `{}` produced no artifact", node.id));
                };
                let bytes = fs::read(&primary)
                    .map_err(|e| format!("failed to read `{}`: {e}", primary.display()));
                let _ = fs::remove_dir_all(&tmp_out);
                bytes
            }
            NodeKind::Test => {
                let mut cmd = std::process::Command::new(&exe);
                cmd.envs(slime_llvm::targets::sanitize_env_for_repro())
                    .arg("test")
                    .arg(node_path);
                let out = cmd
                    .output()
                    .map_err(|e| format!("failed to execute test node `{}`: {e}", node.id))?;
                if !out.status.success() {
                    return Err(format!(
                        "test node `{}` failed:\n{}{}",
                        node.id,
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    ));
                }
                Ok(format!(
                    "{{\"node\":\"{}\",\"kind\":\"test\",\"target\":\"{}\",\"status\":\"pass\"}}\n",
                    crate::commands::json_escape(&node.id),
                    crate::commands::json_escape(triple),
                )
                .into_bytes())
            }
        },
    )?;

    if json {
        let mut nodes_json = String::new();
        for (i, n) in report.nodes.iter().enumerate() {
            if i > 0 {
                nodes_json.push(',');
            }
            let _ = write!(
                nodes_json,
                "{{\"id\":\"{}\",\"kind\":\"{}\",\"target\":\"{}\",\"cache_key\":\"{}\",\"hit\":{},\"sha256\":\"{}\",\"bytes\":{},\"elapsed_ms\":{}}}",
                crate::commands::json_escape(&n.id),
                n.kind.as_str(),
                crate::commands::json_escape(&n.target),
                n.cache_key,
                n.hit,
                n.artifact_sha256,
                n.bytes,
                n.elapsed_ms,
            );
        }
        println!(
            "{{\"ok\":true,\"graph_digest\":\"{}\",\"cache_hits\":{},\"cache_misses\":{},\"total_elapsed_ms\":{},\"nodes\":[{nodes_json}]}}",
            report.graph_digest,
            report.cache_hits,
            report.cache_misses,
            report.total_elapsed_ms,
        );
    } else {
        println!(
            "Built graph {} ({} hit(s), {} miss(es), {} ms)",
            report.graph_digest, report.cache_hits, report.cache_misses, report.total_elapsed_ms
        );
        for n in &report.nodes {
            let tag = if n.hit { "hit" } else { "miss" };
            println!(
                "  [{tag:<4}] {:<12} {:<24} {:>8} B  {}",
                n.id, n.target, n.bytes, n.artifact_sha256
            );
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_graph_json() -> String {
        let d = "a".repeat(64);
        format!(
            r#"{{
  "schema_version": 1,
  "workspace_name": "demo-ws",
  "features": {{
    "core": {{"enables": []}},
    "net": {{"enables": ["core"]}},
    "no-std": {{"enables": []}}
  }},
  "nodes": [
    {{"id": "c-codec", "kind": "foreign_lib", "rel_path": "vendor/codec", "input_sha256": "{d}", "deps": [], "enabled_features": [], "targets": ["x86_64-unknown-linux-gnu", "wasm32-unknown-unknown"], "link_mode": "static", "profile": "release"}},
    {{"id": "app", "kind": "package", "rel_path": "apps/demo", "input_sha256": "{d}", "deps": ["c-codec"], "enabled_features": ["net"], "targets": ["x86_64-unknown-linux-gnu", "wasm32-unknown-unknown"], "link_mode": "static", "profile": "release"}},
    {{"id": "app-test", "kind": "test", "rel_path": "apps/demo/tests", "input_sha256": "{d}", "deps": ["app"], "enabled_features": ["no-std"], "targets": ["x86_64-unknown-linux-gnu"], "link_mode": "dynamic", "profile": "dev"}},
    {{"id": "app-bundle", "kind": "bundle", "rel_path": "dist/demo", "input_sha256": "{d}", "deps": ["app", "app-test"], "enabled_features": [], "targets": ["wasm32-unknown-unknown"], "link_mode": "static", "profile": "release"}}
  ]
}}"#
        )
    }

    #[test]
    fn valid_workspace_graph_is_deterministic_and_additive() {
        let g1 = WorkspaceGraph::from_json(&sample_graph_json()).expect("parse g1");
        let g2 = WorkspaceGraph::from_json(&sample_graph_json()).expect("parse g2");
        assert_eq!(g1.validate().expect("valid"), vec!["c-codec", "app", "app-test", "app-bundle"]);
        assert_eq!(
            g1.graph_digest("compiler-abc").expect("d1"),
            g2.graph_digest("compiler-abc").expect("d2")
        );
        assert_ne!(
            g1.graph_digest("compiler-abc").expect("d1"),
            g2.graph_digest("compiler-xyz").expect("d3")
        );
        let expanded = g1
            .expand_features(&["net".to_owned()].into_iter().collect())
            .expect("expand");
        assert_eq!(
            expanded,
            ["core", "net"].into_iter().map(str::to_owned).collect()
        );
    }

    #[test]
    fn rejects_non_additive_features_cycles_paths_and_planned_targets() {
        let mut bad_feat = WorkspaceGraph::from_json(&sample_graph_json()).expect("parse");
        bad_feat.features.insert(
            "!tls".to_owned(),
            FeatureSpec {
                name: "!tls".to_owned(),
                enables: BTreeSet::new(),
            },
        );
        assert!(bad_feat
            .validate()
            .expect_err("non-additive feature must fail")
            .contains("additive-only"));

        let mut bad_path = WorkspaceGraph::from_json(&sample_graph_json()).expect("parse");
        bad_path.nodes.get_mut("app").expect("app").rel_path = "../escape".to_owned();
        assert!(bad_path
            .validate()
            .expect_err("dot-dot path must fail")
            .contains("rel_path"));

        let mut bad_abs = WorkspaceGraph::from_json(&sample_graph_json()).expect("parse");
        bad_abs.nodes.get_mut("app").expect("app").rel_path = "/opt/demo".to_owned();
        assert!(bad_abs
            .validate()
            .expect_err("absolute path must fail")
            .contains("absolute path"));

        let mut bad_cycle = WorkspaceGraph::from_json(&sample_graph_json()).expect("parse");
        bad_cycle
            .nodes
            .get_mut("c-codec")
            .expect("codec")
            .deps
            .insert("app".to_owned());
        assert!(bad_cycle
            .validate()
            .expect_err("cycle must fail validate")
            .contains("cycle"));
        assert!(bad_cycle
            .cache_key("app", "x86_64-unknown-linux-gnu", "c1")
            .expect_err("cycle must fail cache_key")
            .contains("cycle"));

        let mut bad_target = WorkspaceGraph::from_json(&sample_graph_json()).expect("parse");
        bad_target
            .nodes
            .get_mut("app")
            .expect("app")
            .targets
            .insert("xtensa-esp32-none-elf".to_owned());
        assert!(bad_target
            .validate()
            .expect_err("planned target must fail")
            .contains("P08_PLANNED_TARGET"));

        let mut empty_nodes = WorkspaceGraph::from_json(&sample_graph_json()).expect("parse");
        empty_nodes.nodes.clear();
        assert!(empty_nodes
            .validate()
            .expect_err("empty nodes must fail")
            .contains("cannot be empty"));

        let mut bad_link = WorkspaceGraph::from_json(&sample_graph_json()).expect("parse");
        let app = bad_link.nodes.get_mut("app").expect("app");
        app.targets = ["arm64-apple-darwin".to_owned()].into_iter().collect();
        app.link_mode = LinkMode::Static;
        assert!(bad_link
            .validate()
            .expect_err("macos static exe must fail")
            .contains("P08_STATIC_LINK_UNSUPPORTED"));

        let mut bad_wasm_dyn = WorkspaceGraph::from_json(&sample_graph_json()).expect("parse");
        let app = bad_wasm_dyn.nodes.get_mut("app").expect("app");
        app.targets = ["wasm32-unknown-unknown".to_owned()].into_iter().collect();
        app.link_mode = LinkMode::Dynamic;
        assert!(bad_wasm_dyn
            .validate()
            .expect_err("wasm dynamic exe must fail")
            .contains("P08_DYNAMIC_LINK_UNSUPPORTED"));

        let mut alias_a = WorkspaceGraph::from_json(&sample_graph_json()).expect("parse");
        alias_a.nodes.get_mut("app").expect("app").targets =
            ["web".to_owned()].into_iter().collect();
        let mut alias_b = WorkspaceGraph::from_json(&sample_graph_json()).expect("parse");
        alias_b.nodes.get_mut("app").expect("app").targets =
            ["wasm32-unknown-unknown".to_owned()].into_iter().collect();
        assert_eq!(
            alias_a.graph_digest("0.0.10").expect("alias a"),
            alias_b.graph_digest("0.0.10").expect("alias b")
        );
    }
}
