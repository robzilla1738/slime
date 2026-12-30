#!/usr/bin/env python3
"""Side A for contract 07: lowers the elementwise template into Kernel IR."""
import json
import re
import sys

IDENT = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")
NUMERIC = ("i32", "u32", "f32")
OPS = {"add", "sub", "mul", "div"}


def canon(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def fail(code, message):
    sys.stdout.buffer.write(canon({"error": {"code": code, "message": message}}))
    sys.exit(2)


def check_keys(obj, keys, what):
    if not isinstance(obj, dict) or sorted(obj.keys()) != sorted(keys):
        fail("E_KERNEL_LOWER", f"{what} must have keys {', '.join(sorted(keys))}")


def main():
    try:
        data = json.loads(
            sys.stdin.buffer.read().decode("utf-8"),
            parse_constant=lambda name: (_ for _ in ()).throw(ValueError(name)),
        )
    except Exception as exc:
        fail("E_KERNEL_LOWER", f"invalid input JSON: {exc}")
    check_keys(data, ["buffers", "entry", "stage", "template", "workgroup"], "input")
    entry = data["entry"]
    if not isinstance(entry, str) or not IDENT.match(entry):
        fail("E_KERNEL_LOWER", "entry must be a valid identifier")
    if data["stage"] != "compute":
        fail("E_KERNEL_LOWER", "tiny lowerer supports compute stage only")
    wg = data["workgroup"]
    if (not isinstance(wg, list) or len(wg) != 3 or
            any(not isinstance(v, int) or isinstance(v, bool) or v < 1 or v > 1024 for v in wg) or
            wg[0] * wg[1] * wg[2] > 1024):
        fail("E_KERNEL_LOWER", "workgroup must be three ints with product <= 1024")

    raw_buffers = data["buffers"]
    if not isinstance(raw_buffers, list) or not raw_buffers:
        fail("E_KERNEL_LOWER", "buffers must be a non-empty list")
    buffers = {}
    bindings = []
    seen_slots = set()
    for idx, buf in enumerate(raw_buffers):
        check_keys(buf, ["access", "binding", "elem", "group", "name", "space"], f"buffer {idx}")
        name = buf["name"]
        if not isinstance(name, str) or not IDENT.match(name) or name in buffers:
            fail("E_KERNEL_LOWER", f"buffer {idx}: name must be a unique identifier")
        for field in ("group", "binding"):
            if not isinstance(buf[field], int) or isinstance(buf[field], bool) or buf[field] < 0:
                fail("E_KERNEL_LOWER", f"buffer {name}: {field} must be a non-negative int")
        slot = (buf["group"], buf["binding"])
        if slot in seen_slots:
            fail("E_KERNEL_LOWER", f"buffer {name}: duplicate binding slot {slot}")
        seen_slots.add(slot)
        if buf["space"] != "storage":
            fail("E_KERNEL_LOWER", f"buffer {name}: tiny lowerer supports storage buffers only")
        if buf["access"] not in ("read", "write", "read_write"):
            fail("E_KERNEL_LOWER", f"buffer {name}: invalid storage access")
        if buf["elem"] not in NUMERIC:
            fail("E_KERNEL_LOWER", f"buffer {name}: element type must be i32, u32 or f32")
        buffers[name] = buf
        bindings.append({
            "group": buf["group"],
            "binding": buf["binding"],
            "name": name,
            "space": "storage",
            "access": buf["access"],
            "ty": {"kind": "array", "elem": buf["elem"]},
        })
    bindings.sort(key=lambda b: (b["group"], b["binding"]))

    template = data["template"]
    if not isinstance(template, dict):
        fail("E_KERNEL_LOWER", "template must be an object")
    if set(template.keys()) != {"inputs", "kind", "op", "output"}:
        fail("E_KERNEL_LOWER", "template must have kind, op, inputs, output")
    if template["kind"] != "elementwise_binary":
        fail("E_KERNEL_LOWER", f"unsupported template kind {template['kind']!r}")
    if template["op"] not in OPS:
        fail("E_KERNEL_LOWER", f"unsupported elementwise op {template['op']!r}")
    inputs = template["inputs"]
    output = template["output"]
    if not isinstance(inputs, list) or len(inputs) != 2 or any(not isinstance(n, str) for n in inputs):
        fail("E_KERNEL_LOWER", "elementwise_binary needs two input buffer names")
    if not all(n in buffers for n in inputs) or not isinstance(output, str) or output not in buffers:
        fail("E_KERNEL_LOWER", "template references an unknown buffer")
    if len(set(inputs)) != 2:
        fail("E_KERNEL_LOWER", "elementwise_binary inputs must be distinct")
    for name in inputs:
        if buffers[name]["access"] not in ("read", "read_write"):
            fail("E_KERNEL_LOWER", f"input buffer {name} is not readable")
    if buffers[output]["access"] not in ("write", "read_write"):
        fail("E_KERNEL_LOWER", f"output buffer {output} is not writable")
    elem = buffers[inputs[0]]["elem"]
    if buffers[inputs[1]]["elem"] != elem or buffers[output]["elem"] != elem:
        fail("E_KERNEL_LOWER", "elementwise buffers must share one element type")

    body = [
        {
            "kind": "let",
            "id": 0,
            "name": "idx",
            "expr": {"kind": "component", "expr": {"kind": "param", "name": "gid"}, "component": "x"},
        },
        {"kind": "let", "id": 1, "name": "lhs", "expr": {"kind": "load", "buffer": inputs[0], "index": {"kind": "local", "id": 0}}},
        {"kind": "let", "id": 2, "name": "rhs", "expr": {"kind": "load", "buffer": inputs[1], "index": {"kind": "local", "id": 0}}},
        {
            "kind": "let",
            "id": 3,
            "name": "sum",
            "expr": {
                "kind": "binary",
                "op": template["op"],
                "lhs": {"kind": "local", "id": 1},
                "rhs": {"kind": "local", "id": 2},
            },
        },
        {"kind": "store", "buffer": output, "index": {"kind": "local", "id": 0}, "value": {"kind": "local", "id": 3}},
    ]
    payload = {
        "entry": entry,
        "stage": "compute",
        "workgroup_size": wg,
        "bindings": bindings,
        "params": [{"name": "gid", "builtin": "global_invocation_id", "ty": {"kind": "vector", "size": 3, "scalar": "u32"}}],
        "body": body,
    }
    envelope = {"contract": "slime.kernel", "encoding": "json", "version": 1, "payload": payload}
    sys.stdout.buffer.write(canon(envelope))


if __name__ == "__main__":
    main()
