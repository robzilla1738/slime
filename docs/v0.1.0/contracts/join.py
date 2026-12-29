#!/usr/bin/env python3
"""Join proof for the twelve Slime v0.1.0 shared interface contracts.

Each contract has two independently built sides: a Python producer (sides/a.py)
and a Node.js consumer (sides/b.mjs) that share no code. For every contract this
script runs Side A once on the fixture input, passes those exact bytes to Side B
once, and compares the result with the expected answer. There are no retries:
all twelve pairs must connect on the first join.

It also validates every wire against the contract's schema.json, runs negative
controls (bad envelope, mutated payload, bad input) that must fail with a named
error code, checks the version/converter registry, and runs any registered
conversion fixture through the converter and receiver.

Usage:
  python3 docs/v0.1.0/contracts/join.py
  python3 docs/v0.1.0/contracts/join.py --only 01-mir-2
  python3 docs/v0.1.0/contracts/join.py --self-test
  python3 docs/v0.1.0/contracts/join.py --json
  python3 docs/v0.1.0/contracts/join.py --only 01-mir-2 --replace-b /tmp/fresh.mjs
"""
from __future__ import annotations

import argparse
import copy
import json
import os
import re
import struct
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent
EXPECTED_COUNT = 12
TIMEOUT_S = 30
ENVELOPE_KEYS = {"contract", "encoding", "version", "payload"}


class JoinError(Exception):
    pass


class PolicyError(Exception):
    pass


def canon_bytes(obj) -> bytes:
    return json.dumps(
        obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False
    ).encode("utf-8")


def canon_text(obj) -> str:
    return canon_bytes(obj).decode("utf-8")


def parse_json(data: bytes, what: str):
    def reject_constant(name):
        raise ValueError(f"non-standard JSON constant {name}")

    try:
        return json.loads(data.decode("utf-8"), parse_constant=reject_constant)
    except Exception as exc:
        raise JoinError(f"{what}: invalid JSON: {exc}") from exc


def apply_patch(doc, patches, what: str):
    out = copy.deepcopy(doc)
    for op in patches:
        path = op["path"]
        if not isinstance(path, list) or not path:
            raise JoinError(f"{what}: patch path must be a non-empty list")
        cur = out
        for key in path[:-1]:
            if isinstance(cur, list):
                idx = int(key)
                if idx < 0 or idx >= len(cur):
                    raise JoinError(f"{what}: patch index {idx} out of range")
                cur = cur[idx]
            elif isinstance(cur, dict):
                if key not in cur:
                    raise JoinError(f"{what}: patch key {key!r} missing")
                cur = cur[key]
            else:
                raise JoinError(f"{what}: patch path hits a scalar")
        last = path[-1]
        if isinstance(cur, list):
            idx = int(last)
            if idx < 0 or idx >= len(cur):
                raise JoinError(f"{what}: patch index {idx} out of range")
            cur[idx] = copy.deepcopy(op["value"])
        elif isinstance(cur, dict):
            cur[last] = copy.deepcopy(op["value"])
        else:
            raise JoinError(f"{what}: patch target is a scalar")
    return out


# --------------------------------------------------------------------------- schema


def json_type_ok(value, expected: str) -> bool:
    if expected == "object":
        return isinstance(value, dict)
    if expected == "array":
        return isinstance(value, list)
    if expected == "string":
        return isinstance(value, str)
    if expected == "integer":
        return isinstance(value, int) and not isinstance(value, bool)
    if expected == "number":
        return isinstance(value, (int, float)) and not isinstance(value, bool)
    if expected == "boolean":
        return isinstance(value, bool)
    if expected == "null":
        return value is None
    raise JoinError(f"unknown schema type {expected!r}")


def resolve_ref(ref: str, root):
    if not ref.startswith("#/"):
        raise JoinError(f"unsupported schema ref {ref!r}")
    cur = root
    for part in ref[2:].split("/"):
        part = part.replace("~1", "/").replace("~0", "~")
        if isinstance(cur, list):
            cur = cur[int(part)]
        elif isinstance(cur, dict):
            if part not in cur:
                raise JoinError(f"schema ref {ref!r} missing {part!r}")
            cur = cur[part]
        else:
            raise JoinError(f"schema ref {ref!r} hits scalar")
    return cur


def validate_schema(value, schema, root=None, path="$"):
    """Small JSON Schema 2020-12 subset validator (no external dependencies)."""
    if root is None:
        root = schema
    if schema is True:
        return
    if schema is False:
        raise JoinError(f"{path}: schema is false")
    if "$ref" in schema:
        validate_schema(value, resolve_ref(schema["$ref"], root), root, path)
        return
    if "type" in schema:
        types = schema["type"] if isinstance(schema["type"], list) else [schema["type"]]
        if not any(json_type_ok(value, t) for t in types):
            raise JoinError(
                f"{path}: expected type {types}, got {type(value).__name__}"
            )
    if "const" in schema and canon_bytes(value) != canon_bytes(schema["const"]):
        raise JoinError(f"{path}: expected const {schema['const']!r}")
    if "enum" in schema:
        if not any(canon_bytes(value) == canon_bytes(item) for item in schema["enum"]):
            raise JoinError(f"{path}: value not in enum")
    if isinstance(value, dict):
        for req in schema.get("required", []):
            if req not in value:
                raise JoinError(f"{path}: missing required property {req!r}")
        props = schema.get("properties", {})
        addl = schema.get("additionalProperties", True)
        for key, child in value.items():
            if key in props:
                validate_schema(child, props[key], root, f"{path}.{key}")
            elif addl is False:
                raise JoinError(f"{path}: unexpected property {key!r}")
            elif isinstance(addl, dict):
                validate_schema(child, addl, root, f"{path}.{key}")
    if isinstance(value, list):
        if "minItems" in schema and len(value) < schema["minItems"]:
            raise JoinError(f"{path}: fewer than {schema['minItems']} items")
        if "maxItems" in schema and len(value) > schema["maxItems"]:
            raise JoinError(f"{path}: more than {schema['maxItems']} items")
        if "items" in schema:
            for idx, item in enumerate(value):
                validate_schema(item, schema["items"], root, f"{path}[{idx}]")
    if isinstance(value, str):
        if "minLength" in schema and len(value) < schema["minLength"]:
            raise JoinError(f"{path}: shorter than {schema['minLength']}")
        if "maxLength" in schema and len(value) > schema["maxLength"]:
            raise JoinError(f"{path}: longer than {schema['maxLength']}")
        if "pattern" in schema and re.search(schema["pattern"], value) is None:
            raise JoinError(f"{path}: does not match pattern {schema['pattern']!r}")
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        if "minimum" in schema and value < schema["minimum"]:
            raise JoinError(f"{path}: below minimum {schema['minimum']}")
        if "maximum" in schema and value > schema["maximum"]:
            raise JoinError(f"{path}: above maximum {schema['maximum']}")
    for sub in schema.get("allOf", []):
        validate_schema(value, sub, root, path)
    if "anyOf" in schema:
        matches = 0
        last_err = None
        for sub in schema["anyOf"]:
            try:
                validate_schema(value, sub, root, path)
                matches += 1
            except JoinError as exc:
                last_err = exc
        if matches == 0:
            raise JoinError(f"{path}: anyOf failed ({last_err})")
    if "oneOf" in schema:
        matches = 0
        for sub in schema["oneOf"]:
            try:
                validate_schema(value, sub, root, path)
                matches += 1
            except JoinError:
                pass
        if matches != 1:
            raise JoinError(f"{path}: oneOf matched {matches} branches")


def check_envelope(obj, meta, what: str):
    if not isinstance(obj, dict):
        raise JoinError(f"{what}: logical envelope must be an object")
    missing = sorted(ENVELOPE_KEYS - set(obj))
    if missing:
        raise JoinError(f"{what}: envelope missing {missing}")
    extra = sorted(set(obj) - ENVELOPE_KEYS)
    if extra:
        raise JoinError(f"{what}: envelope has extra keys {extra}")
    if obj["contract"] != meta["contract"]:
        raise JoinError(f"{what}: contract {obj['contract']!r} != {meta['contract']!r}")
    if obj["version"] != meta["version"]:
        raise JoinError(f"{what}: version {obj['version']!r} != {meta['version']!r}")
    if obj["encoding"] != meta["encoding"]:
        raise JoinError(f"{what}: encoding {obj['encoding']!r} != {meta['encoding']!r}")


# --------------------------------------------------------------------------- processes


def cmd_for(path: Path, extra=None):
    suffix = path.suffix
    if suffix == ".py":
        base = [sys.executable, str(path)]
    elif suffix in (".mjs", ".js"):
        base = [os.environ.get("NODE", "node"), str(path)]
    elif suffix == ".sh":
        base = ["bash", str(path)]
    else:
        base = [str(path)]
    return base + list(extra or [])


def run_process(cmd, data: bytes, cwd: Path, what: str):
    try:
        proc = subprocess.run(
            cmd, input=data, capture_output=True, cwd=str(cwd), timeout=TIMEOUT_S
        )
    except subprocess.TimeoutExpired as exc:
        raise JoinError(f"{what}: timeout after {TIMEOUT_S}s") from exc
    return proc.returncode, proc.stdout, proc.stderr


def run_ok(cmd, data: bytes, cwd: Path, what: str) -> bytes:
    rc, out, err = run_process(cmd, data, cwd, what)
    if rc == 0:
        return out
    if rc == 2:
        text = out.decode("utf-8", errors="replace")
        raise JoinError(f"{what}: unexpected contract rejection: {text[:300]}")
    raise JoinError(
        f"{what}: exit {rc}; stderr={err.decode('utf-8', errors='replace')[-400:]}"
    )


def expect_error(cmd, data: bytes, cwd: Path, what: str, want_code: str):
    rc, out, err = run_process(cmd, data, cwd, what)
    if rc != 2:
        raise JoinError(
            f"{what}: expected rejection {want_code} (exit 2), got exit {rc}; "
            f"stdout={out[:200]!r} stderr={err.decode('utf-8', errors='replace')[-300:]}"
        )
    obj = parse_json(out, what)
    error = obj.get("error") if isinstance(obj, dict) else None
    if not isinstance(error, dict) or not isinstance(error.get("code"), str):
        raise JoinError(f"{what}: malformed error envelope {out[:200]!r}")
    if error["code"] != want_code:
        raise JoinError(
            f"{what}: expected error {want_code}, got {error['code']} "
            f"({error.get('message', '')})"
        )


# --------------------------------------------------------------------------- metadata


def load_contracts(only: str | None = None):
    dirs = sorted(
        path
        for path in ROOT.iterdir()
        if path.is_dir() and re.fullmatch(r"[0-9]{2}-[a-z0-9-]+", path.name)
    )
    metas = []
    for directory in dirs:
        contract_json = directory / "contract.json"
        if not contract_json.is_file():
            raise JoinError(f"{directory.name}: missing contract.json")
        meta = parse_json(contract_json.read_bytes(), f"{directory.name}/contract.json")
        meta["_dir"] = directory
        metas.append(meta)
    if only is not None:
        wanted = [
            meta
            for meta in metas
            if meta.get("_dir", ROOT / "").name == only
            or meta.get("id") == only
            or meta.get("_dir", ROOT / "").name.startswith(only)
        ]
        if len(wanted) != 1:
            raise JoinError(f"--only {only!r} matched {len(wanted)} contracts")
        return wanted, metas
    if len(metas) != EXPECTED_COUNT:
        raise JoinError(f"expected {EXPECTED_COUNT} contracts, found {len(metas)}")
    ids = [meta.get("id") for meta in metas]
    if len(set(ids)) != len(ids):
        raise JoinError("duplicate contract id")
    return metas, metas


def check_converters(meta) -> dict:
    """Return {from_version: converter} or raise PolicyError if the chain is incomplete."""
    contract_id = meta.get("id", "?")
    version = meta.get("version")
    if not isinstance(version, int) or isinstance(version, bool) or version < 1:
        raise PolicyError(f"{contract_id}: version must be a positive integer")
    converters = meta.get("converters", [])
    if not isinstance(converters, list):
        raise PolicyError(f"{contract_id}: converters must be a list")
    if version == 1:
        if converters:
            raise PolicyError(f"{contract_id}: version 1 must not declare converters")
        return {}
    by_from = {}
    for conv in converters:
        if not isinstance(conv, dict):
            raise PolicyError(f"{contract_id}: converter entry must be an object")
        src, dst, script = conv.get("from"), conv.get("to"), conv.get("script")
        if not isinstance(src, int) or not isinstance(dst, int) or dst != src + 1:
            raise PolicyError(
                f"{contract_id}: converter must go from N to N+1, got {src!r}->{dst!r}"
            )
        if not (1 <= src < version):
            raise PolicyError(f"{contract_id}: converter from {src} is outside 1..={version}")
        if not isinstance(script, str) or not script:
            raise PolicyError(f"{contract_id}: converter {src}->{dst} has no script")
        if not (meta["_dir"] / script).is_file():
            raise PolicyError(f"{contract_id}: converter script {script} is missing")
        if src in by_from:
            raise PolicyError(f"{contract_id}: duplicate converter from {src}")
        by_from[src] = conv
    for step in range(1, version):
        if step not in by_from:
            raise PolicyError(
                f"{contract_id}: version {version} changed the contract but has no "
                f"converter from {step} to {step + 1} (bump needs a converter)"
            )
    return by_from


def check_metadata(meta):
    name = meta["_dir"].name
    for key in ("id", "contract", "title", "version", "encoding", "flow", "sides"):
        if key not in meta:
            raise JoinError(f"{name}: contract.json missing {key!r}")
    if meta["contract"] != f"slime.{meta['id']}":
        raise JoinError(f"{name}: contract id {meta['contract']!r} must be slime.{meta['id']}")
    if meta["encoding"] not in ("json", "binary"):
        raise JoinError(f"{name}: encoding must be json or binary")
    if meta["flow"] not in ("oneway", "handshake"):
        raise JoinError(f"{name}: flow must be oneway or handshake")
    if meta["flow"] == "handshake" and meta["encoding"] != "json":
        raise JoinError(f"{name}: handshake flow must use canonical JSON")
    d = meta["_dir"]
    for rel in ("README.md", "schema.json", "example.json"):
        if not (d / rel).is_file():
            raise JoinError(f"{name}: missing {rel}")
    for side in ("a", "b"):
        rel = meta["sides"].get(side) if isinstance(meta["sides"], dict) else None
        if not isinstance(rel, str) or not (d / rel).is_file():
            raise JoinError(f"{name}: missing side {side} script")
    schema = parse_json((d / "schema.json").read_bytes(), f"{name}/schema.json")
    props = schema.get("properties", {}) if isinstance(schema, dict) else {}
    checks = {
        "contract": meta["contract"],
        "version": meta["version"],
        "encoding": meta["encoding"],
    }
    for key, want in checks.items():
        got = props.get(key, {}).get("const") if isinstance(props.get(key), dict) else None
        if got != want:
            raise JoinError(
                f"{name}: schema.json properties.{key}.const is {got!r}, expected {want!r}"
            )
    if meta["encoding"] == "binary":
        magic = meta.get("magic")
        if (
            not isinstance(magic, str)
            or len(magic) != 8
            or not magic.isascii()
        ):
            raise JoinError(f"{name}: binary contract needs an 8-byte ASCII magic")
    try:
        check_converters(meta)
    except PolicyError as exc:
        raise JoinError(str(exc)) from exc


# --------------------------------------------------------------------------- binary


def mutate_binary(wire: bytes, mutation: str) -> bytes:
    buf = bytearray(wire)
    if mutation == "magic":
        if len(buf) < 24:
            raise JoinError("binary wire shorter than 24-byte frame")
        buf[0] ^= 0x20
    elif mutation == "version_bump":
        if len(buf) < 24:
            raise JoinError("binary wire shorter than 24-byte frame")
        version = struct.unpack_from("<H", buf, 8)[0]
        struct.pack_into("<H", buf, 8, (version + 1) & 0xFFFF)
    elif mutation == "truncate":
        if len(buf) < 25:
            raise JoinError("binary wire too short to truncate")
        del buf[-1]
    elif mutation == "flip_last":
        if not buf:
            raise JoinError("empty binary wire")
        buf[-1] ^= 0x01
    else:
        raise JoinError(f"unknown binary mutation {mutation!r}")
    return bytes(buf)


# --------------------------------------------------------------------------- comparison


def compare_equal(actual, expected, what: str):
    if canon_bytes(actual) != canon_bytes(expected):
        raise JoinError(
            f"{what}: result mismatch\n"
            f"  expected={canon_text(expected)[:600]}\n"
            f"  actual={canon_text(actual)[:600]}"
        )


def validate_result_schema(schema, result, what: str):
    result_schema = None
    if isinstance(schema, dict):
        defs = schema.get("$defs")
        if isinstance(defs, dict):
            result_schema = defs.get("result")
    if result_schema is not None:
        try:
            validate_schema(result, result_schema, schema)
        except JoinError as exc:
            raise JoinError(f"{what}: result fails schema.json #/$defs/result: {exc}") from exc


def compare_subset(expected, actual, path: str):
    if isinstance(expected, dict):
        if not isinstance(actual, dict):
            raise JoinError(f"{path}: expected object, got {type(actual).__name__}")
        for key, value in expected.items():
            if key not in actual:
                raise JoinError(f"{path}: missing key {key!r}")
            compare_subset(value, actual[key], f"{path}.{key}")
    elif isinstance(expected, list):
        if not isinstance(actual, list) or len(expected) != len(actual):
            raise JoinError(
                f"{path}: expected list of {len(expected)} items, got {actual!r:.120}"
            )
        for idx, (exp, act) in enumerate(zip(expected, actual)):
            compare_subset(exp, act, f"{path}[{idx}]")
    else:
        if canon_bytes(expected) != canon_bytes(actual):
            raise JoinError(f"{path}: expected {expected!r}, got {actual!r}")


# --------------------------------------------------------------------------- flows


def run_wire_negative_json(b_path, wire_obj, what, patches, expect_code):
    mutated = apply_patch(wire_obj, patches, what)
    expect_error(cmd_for(b_path), canon_bytes(mutated), b_path.parent, what, expect_code)


def run_input_negative(a_path, input_obj, what, patches, expect_code):
    mutated = apply_patch(input_obj, patches, what)
    expect_error(cmd_for(a_path), canon_bytes(mutated), a_path.parent, what, expect_code)


def test_oneway(meta, fixture, a_path, b_path):
    d = meta["_dir"]
    name = meta["_dir"].name
    input_obj = fixture["input"]
    expected = fixture["expected"]
    controls = 0
    schema = parse_json((d / "schema.json").read_bytes(), f"{name}/schema.json")

    wire = run_ok(cmd_for(a_path), canon_bytes(input_obj), d, f"{name} side A")
    if meta["encoding"] == "json":
        wire_obj = parse_json(wire, f"{name} wire")
        if wire != canon_bytes(wire_obj):
            raise JoinError(f"{name}: side A wire is not canonical JSON")
        check_envelope(wire_obj, meta, f"{name} wire")
        validate_schema(wire_obj, schema)

        result = run_ok(cmd_for(b_path), wire, d, f"{name} side B")
        result_obj = parse_json(result, f"{name} result")
        validate_result_schema(schema, result_obj, f"{name} join result")
        compare_equal(result_obj, expected, f"{name} join result")

        for case in fixture.get("extra_cases", []):
            case_name = case["name"]
            mutated = apply_patch(wire_obj, case["patch"], f"{name} case {case_name}")
            validate_schema(mutated, schema)
            case_bytes = run_ok(
                cmd_for(b_path),
                canon_bytes(mutated),
                d,
                f"{name} case {case_name} side B",
            )
            case_obj = parse_json(case_bytes, f"{name} case {case_name} result")
            validate_result_schema(schema, case_obj, f"{name} case {case_name} result")
            compare_equal(case_obj, case["expected"], f"{name} case {case_name} result")
            controls += 1

        auto = [
            ("version_bump", [{"path": ["version"], "value": meta["version"] + 1}], "E_CONTRACT_VERSION"),
            ("contract_mismatch", [{"path": ["contract"], "value": "slime.unknown"}], "E_CONTRACT_ID"),
            ("encoding_mismatch", [{"path": ["encoding"], "value": "binary"}], "E_CONTRACT_ENCODING"),
        ]
        for label, patches, code in auto:
            run_wire_negative_json(b_path, wire_obj, f"{name} control {label}", patches, code)
            controls += 1
        expect_error(
            cmd_for(b_path), wire + b"\n", d, f"{name} control noncanonical", "E_CONTRACT_NONCANONICAL"
        )
        controls += 1
        for neg in fixture.get("negative_wire", []):
            run_wire_negative_json(
                b_path, wire_obj, f"{name} control {neg['name']}", neg["patch"], neg["expect_error"]
            )
            controls += 1
    else:
        magic = meta["magic"].encode("ascii")
        if len(wire) < 24:
            raise JoinError(f"{name}: side A binary wire shorter than 24 bytes")
        if wire[:8] != magic:
            raise JoinError(f"{name}: side A magic {wire[:8]!r} != {magic!r}")
        version = struct.unpack_from("<H", wire, 8)[0]
        if version != meta["version"]:
            raise JoinError(f"{name}: side A version {version} != {meta['version']}")

        result = run_ok(cmd_for(b_path), wire, d, f"{name} side B")
        result_obj = parse_json(result, f"{name} decoded envelope")
        check_envelope(result_obj, meta, f"{name} decoded envelope")
        validate_schema(result_obj, schema)
        compare_equal(result_obj, expected, f"{name} decoded envelope")

        for label, mutation, code in (
            ("bad_magic", "magic", "E_CONTRACT_ID"),
            ("version_bump", "version_bump", "E_CONTRACT_VERSION"),
            ("truncated", "truncate", "E_CONTRACT_TRUNCATED"),
            ("bad_checksum", "flip_last", "E_CONTRACT_CHECKSUM"),
        ):
            expect_error(
                cmd_for(b_path),
                mutate_binary(wire, mutation),
                d,
                f"{name} control {label}",
                code,
            )
            controls += 1
        for neg in fixture.get("negative_wire", []):
            if "fixture" in neg:
                fixture_path = d / neg["fixture"]
                raw = fixture_path.read_bytes()
                if neg["fixture"].endswith(".hex"):
                    try:
                        bad_wire = bytes.fromhex(raw.decode("ascii").strip())
                    except Exception as exc:
                        raise JoinError(f"{name}: bad hex fixture {neg['fixture']}: {exc}") from exc
                else:
                    bad_wire = raw
            else:
                bad_wire = mutate_binary(wire, neg["mutation"])
            expect_error(
                cmd_for(b_path),
                bad_wire,
                d,
                f"{name} control {neg['name']}",
                neg["expect_error"],
            )
            controls += 1

    for neg in fixture.get("negative_input", []):
        run_input_negative(
            a_path, input_obj, f"{name} input control {neg['name']}", neg["patch"], neg["expect_error"]
        )
        controls += 1

    controls += test_conversion(meta, fixture, b_path)
    return controls


def test_conversion(meta, fixture, b_path):
    conversion = fixture.get("conversion")
    if not conversion:
        return 0
    d = meta["_dir"]
    name = d.name
    converters = check_converters(meta)
    raw = (d / conversion["fixture"]).read_bytes()
    if conversion["fixture"].endswith(".hex"):
        try:
            data = bytes.fromhex(raw.decode("ascii").strip())
        except Exception as exc:
            raise JoinError(f"{name}: bad hex conversion fixture: {exc}") from exc
    else:
        data = raw
    controls = 0
    version = 1
    while version < meta["version"]:
        conv = converters[version]
        data = run_ok(
            cmd_for(d / conv["script"]),
            data,
            d,
            f"{name} converter {version}->{conv['to']}",
        )
        version = conv["to"]
    if meta["encoding"] == "json":
        converted_obj = parse_json(data, f"{name} converted wire")
        if data != canon_bytes(converted_obj):
            raise JoinError(f"{name}: converter {version} output is not canonical JSON")
        check_envelope(converted_obj, meta, f"{name} converted wire")
    decoded = parse_json(
        run_ok(cmd_for(b_path), data, d, f"{name} side B on converted wire"),
        f"{name} converted decode",
    )
    schema = parse_json((d / "schema.json").read_bytes(), f"{name}/schema.json")
    if meta["encoding"] == "binary":
        check_envelope(decoded, meta, f"{name} converted decode")
        validate_schema(decoded, schema)
    else:
        validate_result_schema(schema, decoded, f"{name} converted result")
    if conversion.get("expect_same_as_expected"):
        compare_equal(decoded, fixture["expected"], f"{name} converted result")
    if "expect" in conversion:
        compare_subset(conversion["expect"], decoded, f"{name} converted result")
    if conversion.get("bytes_equal_side_a"):
        # Compare against Side A produced wire (only for deterministic encoders).
        wire = run_ok(
            cmd_for(meta["_dir"] / meta["sides"]["a"]),
            canon_bytes(fixture["input"]),
            d,
            f"{name} side A for converter comparison",
        )
        if data != wire:
            raise JoinError(
                f"{name}: converted wire ({len(data)} B) differs from Side A wire ({len(wire)} B)"
            )
    controls += 1
    return controls


def test_handshake(meta, fixture, a_path, b_path):
    d = meta["_dir"]
    name = d.name
    schema = parse_json((d / "schema.json").read_bytes(), f"{name}/schema.json")
    input_obj = fixture["input"]
    expected = fixture["expected"]
    controls = 0

    req_wire = run_ok(
        cmd_for(a_path, ["--mode", "request"]), canon_bytes(input_obj), d, f"{name} side A request"
    )
    req_obj = parse_json(req_wire, f"{name} request wire")
    if req_wire != canon_bytes(req_obj):
        raise JoinError(f"{name}: side A request wire is not canonical JSON")
    check_envelope(req_obj, meta, f"{name} request wire")
    validate_schema(req_obj, schema)

    resp_wire = run_ok(cmd_for(b_path), req_wire, d, f"{name} side B host")
    resp_obj = parse_json(resp_wire, f"{name} response wire")
    if resp_wire != canon_bytes(resp_obj):
        raise JoinError(f"{name}: side B response wire is not canonical JSON")
    check_envelope(resp_obj, meta, f"{name} response wire")
    validate_schema(resp_obj, schema)

    verify_in = canon_bytes({"requests": req_obj, "responses": resp_obj})
    result = run_ok(
        cmd_for(a_path, ["--mode", "verify"]), verify_in, d, f"{name} side A verify"
    )
    result_obj = parse_json(result, f"{name} verify result")
    validate_result_schema(schema, result_obj, f"{name} handshake result")
    compare_equal(result_obj, expected, f"{name} handshake result")

    auto = [
        ("version_bump", [{"path": ["version"], "value": meta["version"] + 1}], "E_CONTRACT_VERSION"),
        ("contract_mismatch", [{"path": ["contract"], "value": "slime.unknown"}], "E_CONTRACT_ID"),
        ("encoding_mismatch", [{"path": ["encoding"], "value": "binary"}], "E_CONTRACT_ENCODING"),
    ]
    for label, patches, code in auto:
        run_wire_negative_json(b_path, req_obj, f"{name} control {label}", patches, code)
        controls += 1
    expect_error(
        cmd_for(b_path), req_wire + b"\n", d, f"{name} control noncanonical", "E_CONTRACT_NONCANONICAL"
    )
    controls += 1
    for neg in fixture.get("negative_wire", []):
        run_wire_negative_json(
            b_path, req_obj, f"{name} control {neg['name']}", neg["patch"], neg["expect_error"]
        )
        controls += 1
    for neg in fixture.get("negative_input", []):
        run_input_negative(
            a_path,
            input_obj,
            f"{name} input control {neg['name']}",
            neg["patch"],
            neg["expect_error"],
            mode="--mode",
        )
        controls += 1
    for neg in fixture.get("negative_verify", []):
        combined = apply_patch(
            {"requests": req_obj, "responses": resp_obj},
            neg["patch"],
            f"{name} verify control {neg['name']}",
        )
        expect_error(
            cmd_for(a_path, ["--mode", "verify"]),
            canon_bytes(combined),
            d,
            f"{name} verify control {neg['name']}",
            neg["expect_error"],
        )
        controls += 1
    return controls


def run_input_negative(a_path, input_obj, what, patches, expect_code, mode=None):
    mutated = apply_patch(input_obj, patches, what)
    extra = [mode, "request"] if mode else []
    expect_error(cmd_for(a_path, extra), canon_bytes(mutated), a_path.parent, what, expect_code)


# --------------------------------------------------------------------------- self-test


def self_test():
    metas, _ = load_contracts()
    meta = copy.deepcopy(metas[0])
    meta["version"] = meta.get("version", 1) + 1
    meta["converters"] = []
    try:
        check_converters(meta)
    except PolicyError as exc:
        print(f"PASS self-test: version bump without converter rejected ({exc})")
        return 0
    print("FAIL self-test: a version bump without a converter was accepted")
    return 1


# --------------------------------------------------------------------------- main


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--only", help="run one contract by directory or id")
    parser.add_argument("--replace-a", help="use this file as Side A for --only")
    parser.add_argument("--replace-b", help="use this file as Side B for --only")
    parser.add_argument("--self-test", action="store_true", help="check the converter policy")
    parser.add_argument("--json", action="store_true", help="emit a JSON summary")
    parser.add_argument("--list", action="store_true", help="list contract directories")
    args = parser.parse_args(argv)

    start = time.monotonic()
    if args.self_test:
        try:
            return self_test()
        except Exception as exc:
            print(f"FAIL self-test: {exc}")
            return 1

    results = []
    try:
        metas, _ = load_contracts(args.only)
    except JoinError as exc:
        if args.json:
            print(json.dumps({"ok": False, "error": str(exc)}, indent=2))
        else:
            print(f"FAIL: {exc}")
        return 1

    if args.list:
        for meta in metas:
            print(f"{meta['_dir'].name}  {meta.get('contract')} v{meta.get('version')}")
        return 0

    if (args.replace_a or args.replace_b) and args.only is None:
        print("FAIL: --replace-a/--replace-b require --only")
        return 1

    for meta in metas:
        name = meta["_dir"].name
        entry = {"dir": name, "id": meta.get("id"), "contract": meta.get("contract"), "version": meta.get("version")}
        try:
            check_metadata(meta)
            d = meta["_dir"]
            a_path = d / meta["sides"]["a"]
            b_path = d / meta["sides"]["b"]
            if args.replace_a:
                a_path = Path(args.replace_a).resolve()
                if not a_path.is_file():
                    raise JoinError(f"replacement side A {args.replace_a} not found")
            if args.replace_b:
                b_path = Path(args.replace_b).resolve()
                if not b_path.is_file():
                    raise JoinError(f"replacement side B {args.replace_b} not found")
            fixture = parse_json((d / "example.json").read_bytes(), f"{name}/example.json")
            if meta["flow"] == "handshake":
                controls = test_handshake(meta, fixture, a_path, b_path)
            else:
                controls = test_oneway(meta, fixture, a_path, b_path)
            entry.update(status="PASS", controls=controls)
            if not args.json:
                print(
                    f"PASS {name}  {meta['contract']} v{meta['version']} "
                    f"({meta['encoding']}, {meta['flow']})  controls={controls}  first_join=ok"
                )
        except Exception as exc:
            entry.update(status="FAIL", error=str(exc))
            if not args.json:
                print(f"FAIL {name}: {exc}")
        results.append(entry)

    passed = sum(1 for item in results if item["status"] == "PASS")
    failed = len(results) - passed
    controls = sum(item.get("controls", 0) for item in results)
    elapsed = time.monotonic() - start
    summary = {
        "ok": failed == 0 and passed == EXPECTED_COUNT,
        "passed": passed,
        "failed": failed,
        "expected": EXPECTED_COUNT,
        "positive_joins": passed,
        "negative_controls": controls,
        "all_on_first_join": failed == 0 and passed == EXPECTED_COUNT,
        "seconds": round(elapsed, 3),
        "contracts": results,
    }
    if args.json:
        print(json.dumps(summary, indent=2, sort_keys=True))
    else:
        verdict = (
            f"PASS {passed}/{EXPECTED_COUNT} contracts joined on the first join; "
            f"{controls} negative controls rejected; {elapsed:.2f}s"
        )
        if failed == 0 and passed == EXPECTED_COUNT and args.only is None:
            print(verdict)
        elif failed == 0:
            print(f"PASS {passed} selected contract(s); {controls} negative controls rejected; {elapsed:.2f}s")
        else:
            print(f"FAIL {passed}/{EXPECTED_COUNT} passed, {failed} failed; {elapsed:.2f}s")
    return 0 if summary["ok"] or (failed == 0 and args.only is not None) else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
