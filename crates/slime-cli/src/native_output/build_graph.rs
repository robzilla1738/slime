//! Single declared build graph for workspaces, additive-only features,
//! multi-target recipes, foreign libraries, tests, and packaging with a shared
//! host-independent content-addressed cache key.

use slime_llvm::targets::{resolve_target, validate_link_mode, LinkMode};
use slime_lsp::json::{parse_json, JsonValue};
use slime_pkg::sha256_hex;
use std::collections::{BTreeMap, BTreeSet};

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
