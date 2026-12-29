#!/usr/bin/env python3
"""Side A for contract 02: builds a canonical effect row and provider scope."""
import json
import sys


def canon(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def fail(code, message):
    sys.stdout.buffer.write(canon({"error": {"code": code, "message": message}}))
    sys.exit(2)


TARGETS = {"native", "web", "wasm", "vm", "replay"}
KINDS = {"host", "pure", "simulated"}


def atom_key(a):
    return (a["namespace"], a["name"], tuple(a["args"]))


def parse_atom_text(text):
    if not isinstance(text, str) or text.count(".") != 1:
        fail("E_EFFECT_ATOM", f"effect {text!r} must be namespace.name")
    namespace, name = text.split(".")
    if not namespace or not name:
        fail("E_EFFECT_ATOM", f"effect {text!r} must be namespace.name")
    return {"namespace": namespace, "name": name, "args": []}


def parse_atom(obj, what):
    if not isinstance(obj, dict) or sorted(obj.keys()) != ["args", "name", "namespace"]:
        fail("E_EFFECT_PROVIDER", f"{what}: atom must have namespace, name, args")
    namespace, name, args = obj["namespace"], obj["name"], obj["args"]
    if not isinstance(namespace, str) or not namespace or not isinstance(name, str) or not name:
        fail("E_EFFECT_PROVIDER", f"{what}: atom namespace/name required")
    if not isinstance(args, list) or any(not isinstance(x, str) or not x for x in args):
        fail("E_EFFECT_PROVIDER", f"{what}: atom args must be non-empty strings")
    return {"namespace": namespace, "name": name, "args": sorted(set(args))}


def main():
    try:
        data = json.loads(
            sys.stdin.buffer.read().decode("utf-8"),
            parse_constant=lambda name: (_ for _ in ()).throw(ValueError(name)),
        )
    except Exception as exc:
        fail("E_EFFECT_INPUT", f"invalid input JSON: {exc}")
    if not isinstance(data, dict):
        fail("E_EFFECT_INPUT", "input must be an object")
    target = data.get("target")
    entry = data.get("entry")
    functions = data.get("functions")
    providers_raw = data.get("providers", [])
    if target not in TARGETS:
        fail("E_EFFECT_INPUT", f"unknown target {target!r}")
    if not isinstance(entry, str) or not entry:
        fail("E_EFFECT_INPUT", "entry must be a non-empty string")
    if not isinstance(functions, dict) or not isinstance(providers_raw, list):
        fail("E_EFFECT_INPUT", "functions and providers are required")

    # Validate and index functions.
    graph = {}
    declared = {}
    for fname, spec in functions.items():
        if not isinstance(fname, str) or not fname:
            fail("E_EFFECT_INPUT", "function names must be non-empty strings")
        if not isinstance(spec, dict) or sorted(spec.keys()) != ["calls", "declared"]:
            fail("E_EFFECT_INPUT", f"function {fname}: want declared and calls")
        decl = spec["declared"]
        calls = spec["calls"]
        if not isinstance(decl, list) or not isinstance(calls, list):
            fail("E_EFFECT_INPUT", f"function {fname}: declared/calls must be lists")
        declared[fname] = [parse_atom_text(item) for item in decl]
        if any(not isinstance(c, str) or not c for c in calls):
            fail("E_EFFECT_INPUT", f"function {fname}: calls must be function names")
        graph[fname] = calls
    if entry not in graph:
        fail("E_EFFECT_UNKNOWN_CALL", f"entry {entry!r} is not defined")

    # Reachable call graph and union of declared effects.
    seen = set()
    stack = [entry]
    atoms = {}
    while stack:
        name = stack.pop()
        if name in seen:
            continue
        seen.add(name)
        if name not in graph:
            fail("E_EFFECT_UNKNOWN_CALL", f"call to unknown function {name!r}")
        for atom in declared[name]:
            atoms[atom_key(atom)] = atom
        stack.extend(graph[name])
    effects = [atoms[k] for k in sorted(atoms.keys())]

    # Validate providers canonically.
    providers = []
    seen_ids = set()
    for idx, raw in enumerate(providers_raw):
        if not isinstance(raw, dict) or sorted(raw.keys()) != ["deterministic", "handles", "id", "kind", "target"]:
            fail("E_EFFECT_PROVIDER", f"provider {idx} has wrong fields")
        pid = raw["id"]
        if not isinstance(pid, str) or not pid or pid in seen_ids:
            fail("E_EFFECT_PROVIDER", f"provider {idx} has missing or duplicate id")
        seen_ids.add(pid)
        if raw["kind"] not in KINDS:
            fail("E_EFFECT_PROVIDER", f"provider {pid} has unknown kind")
        if raw["target"] not in TARGETS:
            fail("E_EFFECT_PROVIDER", f"provider {pid} has unknown target")
        if not isinstance(raw["deterministic"], bool):
            fail("E_EFFECT_PROVIDER", f"provider {pid} deterministic must be bool")
        if not isinstance(raw["handles"], list) or not raw["handles"]:
            fail("E_EFFECT_PROVIDER", f"provider {pid} needs at least one handled atom")
        handles = {}
        for h_idx, raw_atom in enumerate(raw["handles"]):
            atom = parse_atom(raw_atom, f"provider {pid} handle {h_idx}")
            handles[atom_key(atom)] = atom
        providers.append(
            {
                "id": pid,
                "kind": raw["kind"],
                "target": raw["target"],
                "handles": [handles[k] for k in sorted(handles.keys())],
                "deterministic": raw["deterministic"],
            }
        )
    providers.sort(key=lambda p: p["id"])

    payload = {
        "target": target,
        "entry": entry,
        "row": {"effects": effects, "open": False},
        "providers": providers,
    }
    envelope = {"contract": "slime.effects", "encoding": "json", "version": 1, "payload": payload}
    sys.stdout.buffer.write(canon(envelope))


if __name__ == "__main__":
    main()
