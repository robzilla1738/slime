#!/usr/bin/env python3
"""Convert canonical MIR 1 wire to canonical MIR 2 wire (contract 01)."""
import json
import sys


def canon(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def fail(code, message):
    sys.stdout.buffer.write(canon({"error": {"code": code, "message": message}}))
    sys.exit(2)


def key(obj, keys, what):
    if not isinstance(obj, dict) or sorted(obj.keys()) != sorted(keys):
        fail("E_CONVERT_MALFORMED", f"{what} must have keys {', '.join(keys)}")


def span():
    return {"file": 0, "start": 0, "end": 0}


def main():
    raw = sys.stdin.buffer.read()
    text = raw.decode("utf-8")
    try:
        env = json.loads(text)
    except Exception as exc:
        fail("E_CONVERT_MALFORMED", f"invalid JSON: {exc}")
    if canon(env) != raw:
        fail("E_CONVERT_MALFORMED", "input wire is not canonical JSON")
    if not isinstance(env, dict) or env.get("contract") != "slime.mir":
        fail("E_CONTRACT_ID", "not a slime.mir document")
    if env.get("version") != 1:
        fail("E_CONTRACT_VERSION", f"converter expects MIR 1, got version {env.get('version')}")
    if env.get("encoding") != "json":
        fail("E_CONTRACT_ENCODING", "MIR 1 converter expects JSON encoding")
    payload = env.get("payload")
    key(payload, ["module", "functions"], "v1 payload")
    if not isinstance(payload["module"], str) or not payload["module"]:
        fail("E_CONVERT_MALFORMED", "v1 module name required")
    if not isinstance(payload["functions"], list) or not payload["functions"]:
        fail("E_CONVERT_MALFORMED", "v1 functions required")
    s = span()
    functions = []
    sigs = []
    for idx, fn in enumerate(payload["functions"]):
        key(fn, ["id", "name", "locals", "blocks", "ret"], f"v1 function {idx}")
        if fn["id"] != idx:
            fail("E_CONVERT_MALFORMED", "v1 function ids must be dense")
        if fn["ret"] not in ("unit", "bool", "i32", "i64", "u32", "u64", "f32", "f64"):
            fail("E_CONVERT_MALFORMED", "v1 function ret must be a scalar type")
        sigs.append({"params": [], "ret": fn["ret"]})
        locals_v2 = []
        for loc in fn["locals"]:
            key(loc, ["id", "name", "ty"], "v1 local")
            locals_v2.append({"id": loc["id"], "name": loc["name"], "ty": loc["ty"]})
        blocks_v2 = []
        for block in fn["blocks"]:
            key(block, ["id", "stmts", "return_local"], "v1 block")
            stmts_v2 = []
            for stmt in block["stmts"]:
                key(stmt, ["dst", "const"], "v1 statement")
                stmts_v2.append(
                    {
                        "kind": "assign",
                        "place": {"local": stmt["dst"], "projections": []},
                        "rvalue": {
                            "kind": "use",
                            "operand": {
                                "kind": "const",
                                "value": {"kind": fn["ret"], "value": stmt["const"]},
                            },
                        },
                        "span": s,
                    }
                )
            blocks_v2.append(
                {
                    "id": block["id"],
                    "statements": stmts_v2,
                    "terminator": {
                        "kind": "return",
                        "value": {"kind": "copy", "place": {"local": block["return_local"], "projections": []}},
                        "span": s,
                    },
                }
            )
        functions.append(
            {
                "id": fn["id"],
                "sig": idx,
                "name": fn["name"],
                "is_pub": False,
                "capabilities": [],
                "param_count": 0,
                "locals": locals_v2,
                "blocks": blocks_v2,
                "entry_block": 0,
                "ret_ty": fn["ret"],
                "span": s,
            }
        )
    v2 = {
        "contract": "slime.mir",
        "encoding": "json",
        "version": 2,
        "payload": {
            "name": payload["module"],
            "structs": [],
            "enums": [],
            "func_sigs": sigs,
            "functions": functions,
            "entry_points": [0],
        },
    }
    sys.stdout.buffer.write(canon(v2))


if __name__ == "__main__":
    main()
