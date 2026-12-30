#!/usr/bin/env python3
"""Validate and hash Slime P08 declared workspace build graphs independently of host/path/clock."""

import argparse
import hashlib
import json
import pathlib
import sys

VALID_KINDS = {"package", "foreign_lib", "test", "bundle"}


def _is_non_additive(tok: str) -> bool:
    low = tok.lower()
    return (
        not tok
        or low.startswith(("!", "-", "disable", "without-", "without_", "remove-", "remove_"))
        or low in {"no-default-features", "no_default_features"}
        or "conflict" in low
    )


def _validate_rel_path(path: str) -> None:
    if not path:
        raise ValueError("rel_path cannot be empty")
    if path.startswith(("/", "\\")) or ":" in path:
        raise ValueError(f"absolute path forbidden: {path}")
    if "\\" in path:
        raise ValueError(f"use POSIX '/' separators: {path}")
    if any(seg in ("", ".", "..") for seg in path.split("/")):
        raise ValueError(f"rel_path must be normalized without '.', '..', or empty segments: {path}")


def _load_target_index(targets_json: pathlib.Path) -> dict[str, dict]:
    data = json.loads(targets_json.read_text(encoding="utf-8"))
    index: dict[str, dict] = {}
    for entry in data["targets"]:
        index[entry["id"]] = entry
        index[entry["triple"]] = entry
        for alias in entry.get("aliases", []):
            index[alias] = entry
    return index


def _expand_features(features: dict[str, dict], initial: list[str]) -> list[str]:
    active: set[str] = set()
    stack: list[str] = []
    for feat in initial:
        if _is_non_additive(feat):
            raise ValueError(f"feature '{feat}' violates additive-only rule")
        if feat not in features:
            raise ValueError(f"undeclared feature '{feat}'")
        if feat not in active:
            active.add(feat)
            stack.append(feat)
    while stack:
        cur = stack.pop()
        for nxt in features[cur].get("enables", []):
            if _is_non_additive(nxt):
                raise ValueError(f"feature '{cur}' enables non-additive '{nxt}'")
            if nxt not in features:
                raise ValueError(f"feature '{cur}' enables undeclared '{nxt}'")
            if nxt not in active:
                active.add(nxt)
                stack.append(nxt)
    return sorted(active)


def validate_graph(graph: dict, targets_index: dict[str, dict]) -> list[str]:
    if graph.get("schema_version") != 1:
        raise ValueError(f"unsupported schema_version: {graph.get('schema_version')!r}")
    if not str(graph.get("workspace_name", "")).strip():
        raise ValueError("workspace_name cannot be empty")
    features = graph.get("features", {})
    if not isinstance(features, dict):
        raise ValueError("features must be an object")
    for name, spec in features.items():
        if _is_non_additive(name):
            raise ValueError(f"feature '{name}' violates additive-only rule")
        for edge in spec.get("enables", []):
            if _is_non_additive(edge) or edge not in features:
                raise ValueError(f"invalid feature edge '{name}' -> '{edge}'")

    raw_nodes = graph.get("nodes")
    if not isinstance(raw_nodes, list) or not raw_nodes:
        raise ValueError("nodes must be a non-empty list")
    nodes: dict[str, dict] = {}
    for node in raw_nodes:
        nid = node["id"]
        if nid in nodes:
            raise ValueError(f"duplicate node '{nid}'")
        if node.get("kind") not in VALID_KINDS:
            raise ValueError(f"node '{nid}' invalid kind '{node.get('kind')}'")
        _validate_rel_path(node.get("rel_path", ""))
        digest = node.get("input_sha256", "")
        if len(digest) != 64 or not all(ch in "0123456789abcdefABCDEF" for ch in digest):
            raise ValueError(f"node '{nid}' input_sha256 must be 64 hex chars")
        if node.get("link_mode") not in {"static", "dynamic"}:
            raise ValueError(f"node '{nid}' invalid link_mode")
        if not node.get("targets"):
            raise ValueError(f"node '{nid}' must declare at least one target")
        for spec in node["targets"]:
            desc = targets_index.get(spec)
            if desc is None:
                raise ValueError(f"node '{nid}' unknown target '{spec}'")
            if desc["tier"] == "planned":
                raise ValueError(f"node '{nid}' planned target '{spec}' ({desc['backend_plan_doc']})")
            mode = node["link_mode"]
            if mode == "static" and not desc.get("supports_static_exe", False):
                raise ValueError(f"node '{nid}' [P08_STATIC_LINK_UNSUPPORTED] target '{desc['triple']}'")
            if mode == "dynamic" and not desc.get("supports_dynamic_exe", False):
                raise ValueError(f"node '{nid}' [P08_DYNAMIC_LINK_UNSUPPORTED] target '{desc['triple']}'")
        nodes[nid] = node

    for nid, node in nodes.items():
        for dep in node.get("deps", []):
            if dep not in nodes:
                raise ValueError(f"node '{nid}' missing dependency '{dep}'")
        _expand_features(features, node.get("enabled_features", []))

    state: dict[str, int] = {}
    order: list[str] = []

    def visit(nid: str) -> None:
        st = state.get(nid, 0)
        if st == 2:
            return
        if st == 1:
            raise ValueError(f"dependency cycle involving node '{nid}'")
        state[nid] = 1
        for dep in sorted(nodes[nid].get("deps", [])):
            visit(dep)
        state[nid] = 2
        order.append(nid)

    for nid in sorted(nodes):
        visit(nid)
    return order


def _feed(hasher: "hashlib._Hash", tag: str, val: str) -> None:
    tb = tag.encode("utf-8")
    vb = val.encode("utf-8")
    hasher.update(len(tb).to_bytes(8, "little"))
    hasher.update(tb)
    hasher.update(len(vb).to_bytes(8, "little"))
    hasher.update(vb)


def compute_node_key(
    graph: dict,
    targets_index: dict[str, dict],
    node_id: str,
    target_spec: str,
    compiler_digest: str,
    memo: dict[tuple[str, str], str] | None = None,
) -> str:
    if memo is None:
        memo = {}
    desc = targets_index[target_spec]
    key_id = (node_id, desc["triple"])
    if key_id in memo:
        return memo[key_id]
    nodes = {n["id"]: n for n in graph["nodes"]}
    node = nodes[node_id]
    h = hashlib.sha256()
    _feed(h, "schema", "slime-build-graph-v1")
    _feed(h, "workspace", graph["workspace_name"])
    _feed(h, "compiler", compiler_digest)
    _feed(h, "node", node["id"])
    _feed(h, "kind", node["kind"])
    _feed(h, "rel_path", node["rel_path"])
    _feed(h, "input_sha256", node["input_sha256"])
    _feed(h, "profile", node["profile"])
    _feed(h, "link_mode", node["link_mode"])
    _feed(h, "target_triple", desc["triple"])
    _feed(h, "data_layout", desc["data_layout"])
    _feed(h, "usize_rule", desc["usize_rule"]["rule_id"])
    _feed(h, "runtime_id", desc["runtime_id"])
    _feed(h, "cpu_min", desc["cpu_feature_min"])
    for feat in _expand_features(graph.get("features", {}), node.get("enabled_features", [])):
        _feed(h, "feat", feat)
    for dep in sorted(node.get("deps", [])):
        dep_key = compute_node_key(graph, targets_index, dep, target_spec, compiler_digest, memo)
        _feed(h, "dep", dep_key)
    digest = h.hexdigest()
    memo[key_id] = digest
    return digest


def compute_graph_digest(graph: dict, targets_index: dict[str, dict], compiler_digest: str) -> str:
    order = validate_graph(graph, targets_index)
    nodes = {n["id"]: n for n in graph["nodes"]}
    h = hashlib.sha256()
    memo: dict[tuple[str, str], str] = {}
    for nid in order:
        canonical_triples = sorted({targets_index[t]["triple"] for t in nodes[nid]["targets"]})
        for triple in canonical_triples:
            key = compute_node_key(graph, targets_index, nid, triple, compiler_digest, memo)
            h.update(f"{nid}:{triple}={key}\n".encode("utf-8"))
    return h.hexdigest()


def hash_workspace_root(root: pathlib.Path, rel_path: str) -> str:
    target = root / rel_path
    h = hashlib.sha256()
    files = sorted(p for p in target.rglob("*") if p.is_file()) if target.is_dir() else [target]
    for p in files:
        rel = p.relative_to(root).as_posix()
        _feed(h, rel, p.read_bytes().hex())
    return h.hexdigest()


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)
    default_targets = pathlib.Path(__file__).resolve().parents[2] / "docs/v0.1.0/evidence/orders/P08/target-matrix.json"

    p_val = sub.add_parser("validate")
    p_val.add_argument("graph", type=pathlib.Path)
    p_val.add_argument("--targets", type=pathlib.Path, default=default_targets)

    p_dig = sub.add_parser("digest")
    p_dig.add_argument("graph", type=pathlib.Path)
    p_dig.add_argument("--compiler-digest", required=True)
    p_dig.add_argument("--targets", type=pathlib.Path, default=default_targets)

    p_cmp = sub.add_parser("compare-roots")
    p_cmp.add_argument("root_a", type=pathlib.Path)
    p_cmp.add_argument("root_b", type=pathlib.Path)
    p_cmp.add_argument("--rel", required=True)

    args = parser.parse_args(argv)
    if args.cmd == "validate":
        order = validate_graph(json.loads(args.graph.read_text("utf-8")), _load_target_index(args.targets))
        print(json.dumps({"ok": True, "order": order}))
        return 0
    if args.cmd == "digest":
        digest = compute_graph_digest(
            json.loads(args.graph.read_text("utf-8")),
            _load_target_index(args.targets),
            args.compiler_digest,
        )
        print(digest)
        return 0
    if args.cmd == "compare-roots":
        ha = hash_workspace_root(args.root_a, args.rel)
        hb = hash_workspace_root(args.root_b, args.rel)
        print(json.dumps({"ok": ha == hb, "sha256_a": ha, "sha256_b": hb}))
        return 0 if ha == hb else 1
    return 2


if __name__ == "__main__":
    sys.exit(main())
