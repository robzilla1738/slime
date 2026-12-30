#!/usr/bin/env python3
"""Side A for contract 01 (MIR 2): tiny expression lowerer to canonical MIR 2."""
import json
import sys


def canon(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def fail(code, message):
    sys.stdout.buffer.write(canon({"error": {"code": code, "message": message}}))
    sys.exit(2)


def parse_input():
    try:
        return json.loads(
            sys.stdin.buffer.read().decode("utf-8"),
            parse_constant=lambda name: (_ for _ in ()).throw(ValueError(name)),
        )
    except Exception as exc:
        fail("E_MIR_LOWER", f"invalid input JSON: {exc}")


def span():
    return {"file": 0, "start": 0, "end": 0}


SCALARS = {"unit", "bool", "i32", "i64", "u32", "u64", "f32", "f64"}
OPS = {"add", "sub", "mul"}


def main():
    data = parse_input()
    if not isinstance(data, dict):
        fail("E_MIR_LOWER", "input must be an object")
    module = data.get("module")
    fn = data.get("function")
    if not isinstance(module, str) or not module:
        fail("E_MIR_LOWER", "module name must be a non-empty string")
    if not isinstance(fn, dict):
        fail("E_MIR_LOWER", "function must be an object")
    name = fn.get("name")
    params = fn.get("params", [])
    ret = fn.get("ret")
    expr = fn.get("expr")
    if not isinstance(name, str) or not name:
        fail("E_MIR_LOWER", "function name must be a non-empty string")
    if not isinstance(params, list) or any(p not in SCALARS for p in params):
        fail("E_MIR_LOWER", "params must be scalar type names")
    if ret not in SCALARS:
        fail("E_MIR_LOWER", "ret must be a scalar type name")
    if not isinstance(expr, dict) or expr.get("kind") not in OPS:
        fail("E_MIR_LOWER", "expr.kind must be add, sub or mul")
    lhs, rhs = expr.get("lhs"), expr.get("rhs")
    if not isinstance(lhs, int) or isinstance(lhs, bool) or not isinstance(rhs, int) or isinstance(rhs, bool):
        fail("E_MIR_LOWER", "expr operands must be integers")
    if ret not in ("i32", "i64", "u32", "u64"):
        fail("E_MIR_LOWER", "tiny lowerer supports integer results only")

    s = span()
    local = lambda idx, lname, ty: {"id": idx, "name": lname, "ty": ty}
    place = lambda idx: {"local": idx, "projections": []}
    constant = lambda value: {"kind": "const", "value": {"kind": ret, "value": value}}
    copy = lambda idx: {"kind": "copy", "place": place(idx)}

    statements = [
        {"kind": "assign", "place": place(1), "rvalue": {"kind": "use", "operand": constant(lhs)}, "span": s},
        {"kind": "assign", "place": place(2), "rvalue": {"kind": "use", "operand": constant(rhs)}, "span": s},
        {
            "kind": "assign",
            "place": place(0),
            "rvalue": {"kind": "binary", "op": expr["kind"], "lhs": copy(1), "rhs": copy(2)},
            "span": s,
        },
    ]
    payload = {
        "name": module,
        "structs": [],
        "enums": [],
        "func_sigs": [{"params": params, "ret": ret}],
        "functions": [
            {
                "id": 0,
                "sig": 0,
                "name": name,
                "is_pub": False,
                "capabilities": [],
                "param_count": len(params),
                "locals": [
                    local(0, "r", ret),
                    local(1, "lhs", ret),
                    local(2, "rhs", ret),
                ],
                "blocks": [
                    {
                        "id": 0,
                        "statements": statements,
                        "terminator": {"kind": "return", "value": copy(0), "span": s},
                    }
                ],
                "entry_block": 0,
                "ret_ty": ret,
                "span": s,
            }
        ],
        "entry_points": [0],
    }
    envelope = {"contract": "slime.mir", "encoding": "json", "version": 2, "payload": payload}
    sys.stdout.buffer.write(canon(envelope))


if __name__ == "__main__":
    main()
