#!/usr/bin/env python3
"""Side A for contract 03: normalizes trait/impl identity and emits canonical wire."""
import hashlib
import json
import re
import sys


def canon(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def fail(code, message):
    sys.stdout.buffer.write(canon({"error": {"code": code, "message": message}}))
    sys.exit(2)


IDENT = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")
TOKEN = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")


def normalize_type(text, mapping):
    if not isinstance(text, str) or not text:
        return None
    return TOKEN.sub(lambda m: mapping.get(m.group(0), m.group(0)), text)


def normalize_methods(raw_methods, mapping, what):
    if not isinstance(raw_methods, list):
        fail("E_TRAIT_STRUCTURE", f"{what}: methods must be a list")
    seen = set()
    out = []
    for idx, method in enumerate(raw_methods):
        if not isinstance(method, dict) or sorted(method.keys()) != ["name", "params", "ret"]:
            fail("E_TRAIT_STRUCTURE", f"{what}: method {idx} must have name, params, ret")
        name = method["name"]
        if not isinstance(name, str) or not name or name in seen:
            fail("E_TRAIT_STRUCTURE", f"{what}: method names must be unique strings")
        seen.add(name)
        if not isinstance(method["params"], list):
            fail("E_TRAIT_STRUCTURE", f"{what}: method {name} params must be a list")
        params = []
        for param in method["params"]:
            norm = normalize_type(param, mapping)
            if norm is None:
                fail("E_TRAIT_STRUCTURE", f"{what}: method {name} has invalid param type")
            params.append(norm)
        ret = normalize_type(method["ret"], mapping)
        if ret is None:
            fail("E_TRAIT_STRUCTURE", f"{what}: method {name} has invalid ret type")
        out.append({"name": name, "params": params, "ret": ret})
    out.sort(key=lambda m: m["name"])
    return out


def param_mapping(params, what):
    if not isinstance(params, list):
        fail("E_TRAIT_STRUCTURE", f"{what}: params must be a list")
    mapping = {}
    for idx, name in enumerate(params):
        if not isinstance(name, str) or not IDENT.match(name) or name in mapping:
            fail("E_TRAIT_STRUCTURE", f"{what}: param {name!r} must be a unique identifier")
        mapping[name] = f"${idx}"
    return mapping


def normalize_where(raw, mapping, what):
    if raw is None:
        return []
    if not isinstance(raw, list):
        fail("E_TRAIT_STRUCTURE", f"{what}: where_clauses must be a list")
    out = []
    for clause in raw:
        norm = normalize_type(clause, mapping)
        if norm is None:
            fail("E_TRAIT_STRUCTURE", f"{what}: where clause must be a non-empty string")
        out.append(norm)
    return sorted(set(out))


def trait_ref_of(obj, what):
    if not isinstance(obj, dict) or sorted(obj.keys()) != ["module", "name", "package"]:
        fail("E_TRAIT_STRUCTURE", f"{what}: trait reference needs package, module, name")
    if any(not isinstance(obj[k], str) or not obj[k] for k in ("package", "module", "name")):
        fail("E_TRAIT_STRUCTURE", f"{what}: trait reference fields must be non-empty")
    return obj


def main():
    try:
        data = json.loads(
            sys.stdin.buffer.read().decode("utf-8"),
            parse_constant=lambda name: (_ for _ in ()).throw(ValueError(name)),
        )
    except Exception as exc:
        fail("E_TRAIT_STRUCTURE", f"invalid input JSON: {exc}")
    if not isinstance(data, dict) or sorted(data.keys()) != ["impls", "query", "trait"]:
        fail("E_TRAIT_STRUCTURE", "input must have trait, impls, query")
    tr = data["trait"]
    if not isinstance(tr, dict) or sorted(tr.keys()) != ["methods", "module", "name", "package", "params"]:
        fail("E_TRAIT_STRUCTURE", "trait must have package, module, name, params, methods")
    for field in ("package", "module", "name"):
        if not isinstance(tr[field], str) or not tr[field]:
            fail("E_TRAIT_STRUCTURE", f"trait.{field} must be non-empty")
    trait_map = param_mapping(tr["params"], "trait")
    trait_methods = normalize_methods(tr["methods"], trait_map, "trait")
    trait_key = {
        "kind": "trait",
        "package": tr["package"],
        "module": tr["module"],
        "name": tr["name"],
        "params": [f"${i}" for i in range(len(tr["params"]))],
        "where_clauses": normalize_where(tr.get("where_clauses"), trait_map, "trait"),
        "methods": trait_methods,
    }
    trait_id = "trait:" + hashlib.sha256(canon(trait_key)).hexdigest()
    trait_ref = {"package": tr["package"], "module": tr["module"], "name": tr["name"]}

    raw_impls = data["impls"]
    if not isinstance(raw_impls, list):
        fail("E_TRAIT_STRUCTURE", "impls must be a list")
    impls = []
    coherence = set()
    for idx, imp in enumerate(raw_impls):
        if not isinstance(imp, dict):
            fail("E_TRAIT_STRUCTURE", f"impl {idx} must be an object")
        allowed = {"package", "module", "trait", "trait_args", "self_type", "methods", "params", "where_clauses"}
        if not {"package", "module", "trait", "trait_args", "self_type", "methods"} <= set(imp.keys()) or set(imp.keys()) - allowed:
            fail("E_TRAIT_STRUCTURE", f"impl {idx} has wrong fields")
        ref = trait_ref_of(imp["trait"], f"impl {idx}")
        if ref != trait_ref:
            fail("E_TRAIT_UNRESOLVED", f"impl {idx} references an undeclared trait")
        impl_map = param_mapping(imp.get("params", []), f"impl {idx}")
        trait_args = imp["trait_args"]
        if not isinstance(trait_args, list) or len(trait_args) != len(tr["params"]):
            fail("E_TRAIT_STRUCTURE", f"impl {idx} trait_args count must match trait params")
        norm_args = []
        for arg in trait_args:
            norm = normalize_type(arg, impl_map)
            if norm is None:
                fail("E_TRAIT_STRUCTURE", f"impl {idx} trait argument must be a type string")
            norm_args.append(norm)
        self_type = normalize_type(imp["self_type"], impl_map)
        if self_type is None:
            fail("E_TRAIT_STRUCTURE", f"impl {idx} self_type must be a type string")
        if any(not isinstance(imp[k], str) or not imp[k] for k in ("package", "module")):
            fail("E_TRAIT_STRUCTURE", f"impl {idx} package/module must be non-empty")
        methods = normalize_methods(imp["methods"], impl_map, f"impl {idx}")
        key = {
            "kind": "impl",
            "package": imp["package"],
            "module": imp["module"],
            "trait_id": trait_id,
            "trait_args": norm_args,
            "self_type": self_type,
            "params": [f"${i}" for i in range(len(imp.get("params", [])))],
            "where_clauses": normalize_where(imp.get("where_clauses"), impl_map, f"impl {idx}"),
            "methods": methods,
        }
        coherence_key = (trait_id, tuple(norm_args), self_type)
        if coherence_key in coherence:
            fail("E_TRAIT_COHERENCE", f"duplicate impl for {self_type}")
        coherence.add(coherence_key)
        impl_id = "impl:" + hashlib.sha256(canon(key)).hexdigest()
        impls.append({"id": impl_id, "key": key})
    impls.sort(key=lambda item: item["id"])
    if len({item["id"] for item in impls}) != len(impls):
        fail("E_TRAIT_COHERENCE", "duplicate impl identity")

    query = data["query"]
    if not isinstance(query, dict) or sorted(query.keys()) != ["method", "self_type", "trait", "trait_args"]:
        fail("E_TRAIT_STRUCTURE", "query must have trait, trait_args, self_type, method")
    ref = trait_ref_of(query["trait"], "query")
    if ref != trait_ref:
        fail("E_TRAIT_UNRESOLVED", "query references an undeclared trait")
    if not isinstance(query["trait_args"], list) or len(query["trait_args"]) != len(tr["params"]):
        fail("E_TRAIT_STRUCTURE", "query trait_args count must match trait params")
    if any(not isinstance(x, str) or not x for x in query["trait_args"]):
        fail("E_TRAIT_STRUCTURE", "query trait_args must be non-empty type strings")
    if not isinstance(query["self_type"], str) or not query["self_type"]:
        fail("E_TRAIT_STRUCTURE", "query self_type required")
    if not isinstance(query["method"], str) or not query["method"]:
        fail("E_TRAIT_STRUCTURE", "query method required")

    payload = {
        "trait": {"id": trait_id, "key": trait_key},
        "impls": impls,
        "query": {
            "trait": ref,
            "trait_args": query["trait_args"],
            "self_type": query["self_type"],
            "method": query["method"],
        },
    }
    envelope = {"contract": "slime.traits", "encoding": "json", "version": 1, "payload": payload}
    sys.stdout.buffer.write(canon(envelope))


if __name__ == "__main__":
    main()
