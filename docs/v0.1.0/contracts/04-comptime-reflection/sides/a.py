#!/usr/bin/env python3
"""Side A for contract 04: emits canonical compile-time reflection descriptors."""
import json
import sys

FUEL_CAP = 1024


def canon(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def fail(code, message):
    sys.stdout.buffer.write(canon({"error": {"code": code, "message": message}}))
    sys.exit(2)


def nonempty_str(value):
    return isinstance(value, str) and bool(value)


def check_struct(raw):
    if not isinstance(raw, dict) or sorted(raw.keys()) != ["fields", "kind", "name"]:
        fail("E_REFLECT_STRUCTURE", "struct descriptor needs kind, name, fields")
    if not nonempty_str(raw["name"]):
        fail("E_REFLECT_STRUCTURE", "struct name required")
    fields = raw["fields"]
    if not isinstance(fields, list):
        fail("E_REFLECT_STRUCTURE", f"struct {raw['name']}: fields must be a list")
    if len(fields) > FUEL_CAP:
        fail("E_REFLECT_FUEL", f"struct {raw['name']} exceeds the 1024-field reflection cap")
    names = set()
    previous_offset = -1
    out = []
    for idx, field in enumerate(fields):
        if not isinstance(field, dict) or sorted(field.keys()) != ["name", "offset", "ty", "visibility"]:
            fail("E_REFLECT_STRUCTURE", f"struct {raw['name']} field {idx} has wrong fields")
        if not nonempty_str(field["name"]) or field["name"] in names:
            fail("E_REFLECT_STRUCTURE", f"struct {raw['name']}: field names must be unique")
        names.add(field["name"])
        if not nonempty_str(field["ty"]):
            fail("E_REFLECT_STRUCTURE", f"struct {raw['name']} field {field['name']}: type required")
        offset = field["offset"]
        if not isinstance(offset, int) or isinstance(offset, bool) or offset < 0:
            fail("E_REFLECT_STRUCTURE", f"struct {raw['name']} field {field['name']}: offset must be u32")
        if offset <= previous_offset:
            fail("E_REFLECT_STRUCTURE", f"struct {raw['name']} field {field['name']}: offsets must strictly increase")
        previous_offset = offset
        if field["visibility"] not in ("pub", "private"):
            fail("E_REFLECT_STRUCTURE", f"struct {raw['name']} field {field['name']}: bad visibility")
        out.append({"name": field["name"], "ty": field["ty"], "offset": offset, "visibility": field["visibility"]})
    return {"kind": "struct", "name": raw["name"], "fields": out}


def check_enum(raw):
    if not isinstance(raw, dict) or sorted(raw.keys()) != ["kind", "name", "variants"]:
        fail("E_REFLECT_STRUCTURE", "enum descriptor needs kind, name, variants")
    if not nonempty_str(raw["name"]):
        fail("E_REFLECT_STRUCTURE", "enum name required")
    variants = raw["variants"]
    if not isinstance(variants, list):
        fail("E_REFLECT_STRUCTURE", f"enum {raw['name']}: variants must be a list")
    if len(variants) > FUEL_CAP:
        fail("E_REFLECT_FUEL", f"enum {raw['name']} exceeds the 1024-variant reflection cap")
    names = set()
    out = []
    for idx, variant in enumerate(variants):
        if not isinstance(variant, dict) or sorted(variant.keys()) != ["name", "payload", "tag"]:
            fail("E_REFLECT_STRUCTURE", f"enum {raw['name']} variant {idx} has wrong fields")
        if not nonempty_str(variant["name"]) or variant["name"] in names:
            fail("E_REFLECT_STRUCTURE", f"enum {raw['name']}: variant names must be unique")
        names.add(variant["name"])
        tag = variant["tag"]
        if tag != idx:
            fail("E_REFLECT_STRUCTURE", f"enum {raw['name']} variant {variant['name']}: tags must be dense 0..n-1")
        payload = variant["payload"]
        if not isinstance(payload, list) or any(not nonempty_str(p) for p in payload):
            fail("E_REFLECT_STRUCTURE", f"enum {raw['name']} variant {variant['name']}: payload types required")
        out.append({"name": variant["name"], "tag": tag, "payload": payload})
    return {"kind": "enum", "name": raw["name"], "variants": out}


def main():
    try:
        data = json.loads(
            sys.stdin.buffer.read().decode("utf-8"),
            parse_constant=lambda name: (_ for _ in ()).throw(ValueError(name)),
        )
    except Exception as exc:
        fail("E_REFLECT_STRUCTURE", f"invalid input JSON: {exc}")
    if not isinstance(data, dict) or sorted(data.keys()) != ["package", "request", "types"]:
        fail("E_REFLECT_STRUCTURE", "input needs package, types, request")
    if not nonempty_str(data["package"]):
        fail("E_REFLECT_STRUCTURE", "package required")
    if not isinstance(data["types"], list):
        fail("E_REFLECT_STRUCTURE", "types must be a list")
    types = []
    seen = set()
    for idx, raw in enumerate(data["types"]):
        if not isinstance(raw, dict) or "kind" not in raw:
            fail("E_REFLECT_STRUCTURE", f"type {idx}: kind required")
        if raw["kind"] == "struct":
            desc = check_struct(raw)
        elif raw["kind"] == "enum":
            desc = check_enum(raw)
        else:
            fail("E_REFLECT_STRUCTURE", f"type {idx}: kind must be struct or enum")
        if desc["name"] in seen:
            fail("E_REFLECT_STRUCTURE", f"duplicate type name {desc['name']}")
        seen.add(desc["name"])
        types.append(desc)
    types.sort(key=lambda t: t["name"])

    req = data["request"]
    if not isinstance(req, dict):
        fail("E_REFLECT_STRUCTURE", "request must be an object")
    allowed = {"fuel_limit", "query", "type"}
    if set(req.keys()) - allowed or not {"query", "type"} <= set(req.keys()):
        fail("E_REFLECT_STRUCTURE", "request needs type, query and optional fuel_limit")
    if not nonempty_str(req["type"]):
        fail("E_REFLECT_STRUCTURE", "request.type required")
    if req["query"] not in ("fields", "variants"):
        fail("E_REFLECT_STRUCTURE", "request.query must be fields or variants")
    fuel_limit = req.get("fuel_limit", FUEL_CAP)
    if not isinstance(fuel_limit, int) or isinstance(fuel_limit, bool) or fuel_limit < 0:
        fail("E_REFLECT_STRUCTURE", "request.fuel_limit must be a non-negative integer")

    payload = {
        "package": data["package"],
        "types": types,
        "request": {"type": req["type"], "query": req["query"], "fuel_limit": fuel_limit},
    }
    envelope = {"contract": "slime.reflect", "encoding": "json", "version": 1, "payload": payload}
    sys.stdout.buffer.write(canon(envelope))


if __name__ == "__main__":
    main()
