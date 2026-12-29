#!/usr/bin/env python3
"""Side A for contract 06: encodes a canonical world snapshot as an SLMSNP01 frame."""
import json
import re
import struct
import sys

MAGIC = b"SLMSNP01"
VERSION = 1
MAX_DEPTH = 256
HEX_F32 = re.compile(r"^0x[0-9a-f]{8}$")
HEX_F64 = re.compile(r"^0x[0-9a-f]{16}$")
DEC_I64 = re.compile(r"^-?[0-9]+$")
DEC_U64 = re.compile(r"^[0-9]+$")
COL_TYPES = ["i32", "i64", "u32", "u64", "f32", "f64", "bool"]
COL_CODES = {name: idx for idx, name in enumerate(COL_TYPES)}
SCALAR_KINDS = set(COL_TYPES)


def canon(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def fail(code, message):
    sys.stdout.buffer.write(canon({"error": {"code": code, "message": message}}))
    sys.exit(2)


def fnv1a64(data):
    h = 0xCBF29CE484222325
    for byte in data:
        h ^= byte
        h = (h * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def u16(v):
    return struct.pack("<H", v)


def u32(v):
    return struct.pack("<I", v)


def enc_str(text):
    raw = text.encode("utf-8")
    return u32(len(raw)) + raw


def check_keys(obj, keys, code, what):
    if not isinstance(obj, dict) or sorted(obj.keys()) != sorted(keys):
        fail(code, f"{what} must have keys {', '.join(sorted(keys))}")


def is_int(v):
    return isinstance(v, int) and not isinstance(v, bool)


def parse_i32(v, what):
    if not is_int(v) or v < -2147483648 or v > 2147483647:
        fail("E_SNAPSHOT_RANGE", f"{what}: i32 out of range")
    return v


def parse_u32(v, what):
    if not is_int(v) or v < 0 or v > 0xFFFFFFFF:
        fail("E_SNAPSHOT_RANGE", f"{what}: u32 out of range")
    return v


def parse_i64_text(v, what):
    if not isinstance(v, str) or not DEC_I64.match(v):
        fail("E_SNAPSHOT_STRUCTURE", f"{what}: i64 must be a decimal string")
    n = int(v, 10)
    if n < -(1 << 63) or n > (1 << 63) - 1:
        fail("E_SNAPSHOT_RANGE", f"{what}: i64 out of range")
    return n


def parse_u64_text(v, what):
    if not isinstance(v, str) or not DEC_U64.match(v):
        fail("E_SNAPSHOT_STRUCTURE", f"{what}: u64 must be an unsigned decimal string")
    n = int(v, 10)
    if n < 0 or n > (1 << 64) - 1:
        fail("E_SNAPSHOT_RANGE", f"{what}: u64 out of range")
    return n


def parse_hex_bits(v, pattern, what, nbytes):
    if not isinstance(v, str) or not pattern.match(v):
        fail("E_SNAPSHOT_STRUCTURE", f"{what}: expected 0x with {nbytes} lowercase hex digits")
    return int(v[2:], 16)


def encode_value(value, depth=0):
    if depth > MAX_DEPTH:
        fail("E_SNAPSHOT_STRUCTURE", "snapshot nesting exceeds depth limit")
    if not isinstance(value, dict) or not isinstance(value.get("kind"), str):
        fail("E_SNAPSHOT_STRUCTURE", "value must be a tagged object")
    kind = value["kind"]
    if kind == "unit":
        check_keys(value, ["kind"], "E_SNAPSHOT_STRUCTURE", "unit")
        return b"\x00"
    if kind == "bool":
        check_keys(value, ["kind", "value"], "E_SNAPSHOT_STRUCTURE", "bool")
        if not isinstance(value["value"], bool):
            fail("E_SNAPSHOT_RANGE", "bool value must be true/false")
        return b"\x01" + (b"\x01" if value["value"] else b"\x00")
    if kind == "i32":
        check_keys(value, ["kind", "value"], "E_SNAPSHOT_STRUCTURE", "i32")
        v = parse_i32(value["value"], "i32")
        return b"\x02" + struct.pack("<i", v)
    if kind == "i64":
        check_keys(value, ["kind", "value"], "E_SNAPSHOT_STRUCTURE", "i64")
        v = parse_i64_text(value["value"], "i64")
        return b"\x03" + struct.pack("<q", v)
    if kind == "u32":
        check_keys(value, ["kind", "value"], "E_SNAPSHOT_STRUCTURE", "u32")
        v = parse_u32(value["value"], "u32")
        return b"\x04" + struct.pack("<I", v)
    if kind == "u64":
        check_keys(value, ["kind", "value"], "E_SNAPSHOT_STRUCTURE", "u64")
        v = parse_u64_text(value["value"], "u64")
        return b"\x05" + struct.pack("<Q", v)
    if kind == "f32":
        check_keys(value, ["kind", "bits"], "E_SNAPSHOT_STRUCTURE", "f32")
        bits = parse_hex_bits(value["bits"], HEX_F32, "f32", 8)
        return b"\x06" + struct.pack("<I", bits)
    if kind == "f64":
        check_keys(value, ["kind", "bits"], "E_SNAPSHOT_STRUCTURE", "f64")
        bits = parse_hex_bits(value["bits"], HEX_F64, "f64", 16)
        return b"\x07" + struct.pack("<Q", bits)
    if kind == "string":
        check_keys(value, ["kind", "value"], "E_SNAPSHOT_STRUCTURE", "string")
        if not isinstance(value["value"], str):
            fail("E_SNAPSHOT_STRUCTURE", "string value must be a string")
        return b"\x08" + enc_str(value["value"])
    if kind in ("vec2", "vec3", "vec4", "mat4"):
        check_keys(value, ["kind", "bits"], "E_SNAPSHOT_STRUCTURE", kind)
        count = {"vec2": 2, "vec3": 3, "vec4": 4, "mat4": 16}[kind]
        bits = value["bits"]
        if not isinstance(bits, list) or len(bits) != count:
            fail("E_SNAPSHOT_STRUCTURE", f"{kind} needs {count} f32 bit strings")
        out = bytearray([{"vec2": 9, "vec3": 10, "vec4": 11, "mat4": 12}[kind]])
        for idx, text in enumerate(bits):
            out += struct.pack("<I", parse_hex_bits(text, HEX_F32, f"{kind}[{idx}]", 8))
        return bytes(out)
    if kind == "array":
        check_keys(value, ["kind", "items"], "E_SNAPSHOT_STRUCTURE", "array")
        items = value["items"]
        if not isinstance(items, list):
            fail("E_SNAPSHOT_STRUCTURE", "array items must be a list")
        out = bytearray(b"\x0d") + u32(len(items))
        for item in items:
            out += encode_value(item, depth + 1)
        return bytes(out)
    if kind == "struct":
        check_keys(value, ["fields", "kind"], "E_SNAPSHOT_STRUCTURE", "struct")
        fields = value["fields"]
        if not isinstance(fields, list):
            fail("E_SNAPSHOT_STRUCTURE", "struct fields must be a list")
        names = []
        for idx, field in enumerate(fields):
            check_keys(field, ["name", "value"], "E_SNAPSHOT_STRUCTURE", f"struct field {idx}")
            if not isinstance(field["name"], str) or not field["name"]:
                fail("E_SNAPSHOT_STRUCTURE", "field name must be a non-empty string")
            names.append(field["name"])
        if names != sorted(set(names)):
            fail("E_SNAPSHOT_CANONICAL", "struct fields must be sorted and unique by name")
        out = bytearray(b"\x0e") + u32(len(fields))
        for field in fields:
            out += enc_str(field["name"]) + encode_value(field["value"], depth + 1)
        return bytes(out)
    fail("E_SNAPSHOT_STRUCTURE", f"unknown value kind {kind!r}")


def encode_table(table):
    check_keys(table, ["columns", "free_list", "generations", "name"], "E_SNAPSHOT_STRUCTURE", "table")
    name = table["name"]
    if not isinstance(name, str) or not name:
        fail("E_SNAPSHOT_STRUCTURE", "table name required")
    columns = table["columns"]
    if not isinstance(columns, list) or not columns:
        fail("E_SNAPSHOT_TABLE", f"table {name}: columns required")
    col_names = []
    cell_count = None
    out = bytearray(enc_str(name)) + u32(len(columns))
    for idx, column in enumerate(columns):
        check_keys(column, ["cells", "name", "ty"], "E_SNAPSHOT_STRUCTURE", f"table {name} column {idx}")
        cname = column["name"]
        if not isinstance(cname, str) or not cname:
            fail("E_SNAPSHOT_STRUCTURE", f"table {name}: column name required")
        col_names.append(cname)
        ty = column["ty"]
        if ty not in COL_CODES:
            fail("E_SNAPSHOT_TABLE", f"table {name}: unknown column type {ty!r}")
        cells = column["cells"]
        if not isinstance(cells, list):
            fail("E_SNAPSHOT_STRUCTURE", f"table {name}: cells must be a list")
        if cell_count is None:
            cell_count = len(cells)
        elif len(cells) != cell_count:
            fail("E_SNAPSHOT_TABLE", f"table {name}: columns have different cell counts")
        out += enc_str(cname) + bytes([COL_CODES[ty]]) + u32(len(cells))
        for cell_idx, cell in enumerate(cells):
            if not isinstance(cell, dict) or cell.get("kind") not in SCALAR_KINDS:
                fail("E_SNAPSHOT_TABLE", f"table {name}: cell {cell_idx} must be a scalar value")
            if cell.get("kind") != ty:
                fail("E_SNAPSHOT_TABLE", f"table {name}: cell {cell_idx} kind {cell.get('kind')!r} != column {ty}")
            out += encode_value(cell, 1)
    if col_names != sorted(set(col_names)):
        fail("E_SNAPSHOT_CANONICAL", f"table {name}: columns must be sorted and unique by name")
    generations = table["generations"]
    free_list = table["free_list"]
    if not isinstance(generations, list) or not isinstance(free_list, list):
        fail("E_SNAPSHOT_STRUCTURE", f"table {name}: generations/free_list must be lists")
    for idx, gen in enumerate(generations):
        if not is_int(gen) or gen < 0 or gen > 0xFFFFFFFF:
            fail("E_SNAPSHOT_RANGE", f"table {name}: generation {idx} out of u32 range")
    for idx, slot in enumerate(free_list):
        if not is_int(slot) or slot < 0 or slot > 0xFFFFFFFF:
            fail("E_SNAPSHOT_RANGE", f"table {name}: free_list entry {idx} out of u32 range")
    if any(free_list[i] >= free_list[i + 1] for i in range(len(free_list) - 1)):
        fail("E_SNAPSHOT_TABLE", f"table {name}: free_list must be strictly increasing")
    if any(slot >= len(generations) for slot in free_list):
        fail("E_SNAPSHOT_TABLE", f"table {name}: free_list entry outside generations")
    if len(generations) != cell_count + len(free_list):
        fail("E_SNAPSHOT_TABLE", f"table {name}: generations must equal cells + free slots")
    out += u32(len(generations)) + b"".join(struct.pack("<I", g) for g in generations)
    out += u32(len(free_list)) + b"".join(struct.pack("<I", s) for s in free_list)
    return bytes(out)


def main():
    try:
        env = json.loads(
            sys.stdin.buffer.read().decode("utf-8"),
            parse_constant=lambda name: (_ for _ in ()).throw(ValueError(name)),
        )
    except Exception as exc:
        fail("E_SNAPSHOT_STRUCTURE", f"invalid input JSON: {exc}")
    check_keys(env, ["contract", "encoding", "payload", "version"], "E_SNAPSHOT_STRUCTURE", "envelope")
    if env["contract"] != "slime.snapshot":
        fail("E_CONTRACT_ID", f"unexpected contract {env['contract']!r}")
    if env["version"] != 1:
        fail("E_CONTRACT_VERSION", f"expected version 1, got {env['version']!r}")
    if env["encoding"] != "binary":
        fail("E_CONTRACT_ENCODING", "expected binary encoding")
    payload = env["payload"]
    check_keys(payload, ["tables", "value", "world_type"], "E_SNAPSHOT_STRUCTURE", "payload")
    world_type = payload["world_type"]
    if not isinstance(world_type, str) or not world_type:
        fail("E_SNAPSHOT_STRUCTURE", "world_type required")
    value_bytes = encode_value(payload["value"])
    tables = payload["tables"]
    if not isinstance(tables, list):
        fail("E_SNAPSHOT_STRUCTURE", "tables must be a list")
    names = []
    table_bytes = []
    for idx, table in enumerate(tables):
        if not isinstance(table, dict) or not isinstance(table.get("name"), str):
            fail("E_SNAPSHOT_STRUCTURE", f"table {idx} malformed")
        names.append(table["name"])
        table_bytes.append(encode_table(table))
    if names != sorted(set(names)):
        fail("E_SNAPSHOT_CANONICAL", "tables must be sorted and unique by name")

    body = bytearray()
    body += enc_str(world_type)
    body += value_bytes
    body += u32(len(tables))
    for raw_table in table_bytes:
        body += raw_table
    if len(body) > 0xFFFFFFFF:
        fail("E_SNAPSHOT_STRUCTURE", "payload exceeds u32 frame limit")
    header = MAGIC + u16(VERSION) + u16(0) + u32(len(body))
    frame_body = header + bytes(body)
    sys.stdout.buffer.write(frame_body + struct.pack("<Q", fnv1a64(frame_body)))


if __name__ == "__main__":
    main()
