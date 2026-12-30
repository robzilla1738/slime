"""Generate the Slime-side bindings from runtime/slime_runtime_contracts.h."""
from __future__ import annotations

import argparse
import json
import pathlib
import re
import subprocess
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from contract_parser import (  # noqa: E402
    SERVICES,
    SERVICE_FLAGS,
    SERVICE_HEADERS,
    parse_contracts,
    service_probe_source,
)

RESERVED = {
    "as", "break", "continue", "const", "else", "enum", "extern", "false",
    "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "mut",
    "pub", "return", "self", "Self", "struct", "trait", "true", "type",
    "use", "where", "while", "capability",
}

BUILTIN = {
    "void": "()",
    "_Bool": "bool",
    "bool": "bool",
    "char": "u8",
    "signed char": "i8",
    "unsigned char": "u8",
    "short": "i16",
    "unsigned short": "u16",
    "int": "i32",
    "unsigned int": "u32",
    "long": "isize",
    "unsigned long": "usize",
    "long long": "i64",
    "unsigned long long": "u64",
    "float": "f32",
    "double": "f64",
    "size_t": "usize",
    "ssize_t": "isize",
    "ptrdiff_t": "isize",
    "int8_t": "i8",
    "uint8_t": "u8",
    "int16_t": "i16",
    "uint16_t": "u16",
    "int32_t": "i32",
    "uint32_t": "u32",
    "int64_t": "i64",
    "uint64_t": "u64",
    "intptr_t": "isize",
    "uintptr_t": "usize",
}


def _sanitize(name: str) -> str:
    name = re.sub(r"[^A-Za-z0-9_]", "_", name)
    if not name or name[0].isdigit():
        return "p_" + name
    if name in RESERVED:
        return name + "_"
    return name


def _collect_ast(root: pathlib.Path, service: str, entries: list[dict]) -> dict:
    with tempfile.TemporaryDirectory(prefix="slime-contract-ast-") as td:
        src = pathlib.Path(td) / "api.c"
        src.write_text(service_probe_source(root, service, entries), encoding="utf-8")
        flags = list(SERVICE_FLAGS.get(service, []))
        if service in ("slime-rt-io", "slime-rt-desktop"):
            flags.append("-I" + str(root / "runtime/win32-compat"))
        if service == "slime-rt-desktop":
            flags.extend(
                subprocess.check_output(["pkg-config", "--cflags", "sdl3"], text=True).split()
            )
        cmd = [
            "clang", "-Xclang", "-ast-dump=json", "-fsyntax-only", "-std=c11",
            "-Wno-everything", *flags, str(src),
        ]
        proc = subprocess.run(cmd, capture_output=True, text=True)
        if proc.returncode != 0:
            raise RuntimeError(f"clang AST failed for {service}:\n{proc.stderr}")
        return json.loads(proc.stdout)


class Types:
    def __init__(self) -> None:
        self.records: dict[str, dict] = {}
        self.typedefs: dict[str, dict] = {}

    def add_ast(self, doc: dict) -> None:
        def walk(node: object) -> None:
            if not isinstance(node, dict):
                return
            kind = node.get("kind")
            if kind == "RecordDecl" and node.get("completeDefinition"):
                self.records[node.get("id", "")] = node
            elif kind == "TypedefDecl":
                name = node.get("name")
                if not name:
                    return
                def unwrap_type(node_obj: dict) -> tuple[str | None, bool]:
                    rid_inner = None
                    enum_inner = False
                    for child in node_obj.get("inner", []) or []:
                        if not isinstance(child, dict):
                            continue
                        ck = child.get("kind")
                        if ck == "RecordType":
                            rid_inner = child.get("decl", {}).get("id")
                        elif ck == "EnumType":
                            enum_inner = True
                        elif ck in ("ElaboratedType", "AttributedType", "ParenType"):
                            sub_rid, sub_enum = unwrap_type(child)
                            rid_inner = rid_inner or sub_rid
                            enum_inner = enum_inner or sub_enum
                    return rid_inner, enum_inner

                rid, is_enum = unwrap_type(node)
                self.typedefs[name] = {
                    "type": node.get("type", {}).get("qualType", ""),
                    "record_id": rid,
                    "enum": is_enum,
                }
            for child in node.get("inner", []) or []:
                walk(child)

        for child in doc.get("inner", []) or []:
            walk(child)


def _func_type(qt: str) -> tuple[str, list[str]]:
    qt = " ".join(qt.strip().split())
    start = qt.find("(")
    if start < 0:
        raise ValueError(f"not a function type: {qt!r}")
    ret = qt[:start].strip()
    depth = 0
    end = start
    for i in range(start, len(qt)):
        if qt[i] == "(":
            depth += 1
        elif qt[i] == ")":
            depth -= 1
            if depth == 0:
                end = i
                break
    params = qt[start + 1 : end].strip()
    if params in ("", "void"):
        return ret, []
    parts: list[str] = []
    cur: list[str] = []
    depth = 0
    for ch in params:
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
        if ch == "," and depth == 0:
            parts.append("".join(cur).strip())
            cur = []
        else:
            cur.append(ch)
    if "".join(cur).strip():
        parts.append("".join(cur).strip())
    return ret, parts


def _split_params(params: str) -> list[str]:
    text = params.strip()
    if text.startswith("(") and text.endswith(")"):
        text = text[1:-1].strip()
    if text in ("", "void"):
        return []
    out: list[str] = []
    cur: list[str] = []
    depth = 0
    for ch in text:
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
        if ch == "," and depth == 0:
            out.append("".join(cur).strip())
            cur = []
        else:
            cur.append(ch)
    if "".join(cur).strip():
        out.append("".join(cur).strip())
    return out


def _record_for_name(types: Types, name: str) -> dict | None:
    td = types.typedefs.get(name)
    if td and td.get("record_id") in types.records:
        return types.records[td["record_id"]]
    if name in types.records:
        return types.records[name]
    for rec in types.records.values():
        if rec.get("name") == name:
            return rec
    return None


def _map_type(types: Types, qt: str, depth: int = 0) -> str:
    qt = " ".join(qt.strip().split())
    if depth > 24:
        raise RuntimeError(f"type nesting too deep: {qt}")
    if re.search(r"\(\s*\*\s*\)", qt):
        return "Ptr<u8>"
    arr = re.match(r"^(.*)\[(\d+)\]$", qt)
    if arr:
        inner = _map_type(types, arr.group(1), depth + 1)
        return f"[{inner}; {arr.group(2)}]"
    if "*" in qt:
        star = qt.rfind("*")
        pointee = qt[:star].strip()
        # Only a `const` qualifier belonging to the outermost pointer level
        # (after any earlier `*`) makes this pointer itself read-only.
        prev_star = pointee.rfind("*")
        if prev_star >= 0:
            head = pointee[: prev_star + 1]
            tail = pointee[prev_star + 1 :]
            const = bool(re.search(r"\bconst\b", tail))
            tail = re.sub(r"\b(const|volatile|restrict|__restrict)\b", "", tail).strip()
            pointee = f"{head} {tail}".strip() if tail else head
        else:
            const = bool(re.search(r"\bconst\b", pointee))
            pointee = re.sub(r"\b(const|volatile|restrict|__restrict)\b", "", pointee).strip()
        inner = _map_type(types, pointee, depth + 1)
        if inner == "()":
            inner = "u8"
        return f"{'Ptr' if const else 'MutPtr'}<{inner}>"
    if qt.startswith("const "):
        qt = qt[6:].strip()
    if qt.endswith(" const"):
        qt = qt[:-6].strip()
    qt = re.sub(r"^_Atomic\s*\((.*)\)$", r"\1", qt)
    qt = re.sub(r"\b(volatile|restrict|__restrict)\b", "", qt).strip()
    if qt in BUILTIN:
        return BUILTIN[qt]
    m = re.match(r"^(struct|enum|union)\s+(\w+)$", qt)
    if m:
        if m.group(1) == "enum":
            return "i32"
        for tn, td in types.typedefs.items():
            if td.get("type") == qt:
                return tn
        return m.group(2)
    if qt in types.typedefs:
        td = types.typedefs[qt]
        if td["enum"]:
            return "i32"
        if td.get("record_id") in types.records:
            return qt
        return _map_type(types, td["type"], depth + 1)
    raise RuntimeError(f"unmapped C type: {qt!r}")


def _by_value_type(types: Types, qt: str) -> str | None:
    qt = " ".join(qt.strip().split())
    if re.search(r"\(\s*\*\s*\)", qt):
        return None
    if qt.startswith("const "):
        qt = qt[6:].strip()
    if qt.endswith(" const"):
        qt = qt[:-6].strip()
    if "[" in qt or "*" in qt:
        return None
    m = re.match(r"^(struct|enum|union)\s+(\w+)$", qt)
    if m:
        if m.group(1) != "struct":
            return None
        for tn, td in types.typedefs.items():
            if td.get("type") == qt and td.get("record_id") in types.records:
                return tn
        return m.group(2)
    if qt in types.typedefs:
        td = types.typedefs[qt]
        if td["enum"]:
            return None
        if td.get("record_id") in types.records:
            return qt
        return _by_value_type(types, td["type"])
    return None


def generate(root: pathlib.Path, contract_path: pathlib.Path) -> tuple[str, str]:
    entries = parse_contracts(contract_path.read_text(encoding="utf-8"))
    by_service: dict[str, list[dict]] = {}
    for entry in entries:
        by_service.setdefault(entry["service"], []).append(entry)

    types = Types()
    func_types: dict[str, str] = {}
    for service in SERVICES:
        if service not in by_service:
            continue
        ast = _collect_ast(root, service, by_service[service])
        types.add_ast(ast)

        def walk(node: object) -> None:
            if not isinstance(node, dict):
                return
            if node.get("kind") == "FunctionDecl" and node.get("name"):
                qt = node.get("type", {}).get("qualType")
                if qt and node["name"] not in func_types:
                    func_types[node["name"]] = qt
            for child in node.get("inner", []) or []:
                walk(child)

        walk(ast)

    def note(qt: str, out: set[str]) -> None:
        qt = " ".join(qt.strip().split())
        if re.search(r"\(\s*\*\s*\)", qt):
            return
        if qt.startswith("const "):
            qt = qt[6:].strip()
        if qt.endswith(" const"):
            qt = qt[:-6].strip()
        arr = re.match(r"^(.*)\[(\d+)\]$", qt)
        if arr:
            note(arr.group(1), out)
            return
        if "*" in qt:
            note(qt[: qt.rfind("*")], out)
            return
        m = re.match(r"^(struct|enum|union)\s+(\w+)$", qt)
        if m:
            if m.group(1) == "struct":
                for tn, td in types.typedefs.items():
                    if td.get("type") == qt:
                        out.add(tn)
                        return
                out.add(m.group(2))
            return
        if qt in types.typedefs:
            td = types.typedefs[qt]
            if td.get("record_id") in types.records:
                out.add(qt)
            elif not td["enum"]:
                note(td["type"], out)

    parsed_funcs: dict[tuple[str, str], tuple[str, list[str]]] = {}
    needed: set[str] = set()
    by_value: set[str] = set()
    for service in SERVICES:
        for entry in by_service.get(service, []):
            sym = entry["symbol"]
            qt = func_types.get(sym)
            if not qt:
                raise RuntimeError(f"no C declaration found for {service}:{sym}")
            ret, params = _func_type(qt)
            parsed_funcs[(service, sym)] = (ret, params)
            note(ret, needed)
            for p in params:
                note(p, needed)
            for t in [ret, *params]:
                bv = _by_value_type(types, t)
                if bv:
                    by_value.add(bv)

    expanded: set[str] = set()

    def expand(name: str) -> None:
        if name in expanded:
            return
        expanded.add(name)
        rec = _record_for_name(types, name)
        if not rec:
            raise RuntimeError(f"missing record definition for {name}")
        for field in rec.get("inner", []) or []:
            if not isinstance(field, dict) or field.get("kind") != "FieldDecl":
                continue
            ft = field.get("type", {}).get("qualType", "")
            note(ft, needed)
            bv = _by_value_type(types, ft)
            if bv:
                by_value.add(bv)
                expand(bv)

    for name in sorted(by_value):
        expand(name)
    needed |= by_value

    out: list[str] = [
        "// Auto-generated from runtime/slime_runtime_contracts.h by",
        "// runtime/contracts/gen_slime_binding.py. Do not edit by hand.",
        "// Each function carries the ownership, error and thread contract from the",
        "// shared C header; regenerate after any contract change.",
        "",
    ]
    for name in sorted(needed):
        rec = _record_for_name(types, name)
        if rec is None:
            if name in types.typedefs and not types.typedefs[name].get("enum"):
                out.append(f"// opaque C struct {name}")
                out.append(f"pub struct {name} {{}}")
            continue
        if name in by_value:
            out.append("@copy")
            out.append(f"pub struct {name} {{")
            for field in rec.get("inner", []) or []:
                if not isinstance(field, dict) or field.get("kind") != "FieldDecl":
                    continue
                if field.get("isBitfield"):
                    raise RuntimeError(f"bitfield in by-value struct {name}")
                fname = _sanitize(field.get("name") or "field")
                ft = _map_type(types, field.get("type", {}).get("qualType", ""))
                out.append(f"    {fname}: {ft}")
            out.append("}")
        else:
            out.append(f"// opaque C struct {name}")
            out.append(f"pub struct {name} {{}}")
    out.append("")

    for service in SERVICES:
        entries = by_service.get(service, [])
        if not entries:
            continue
        out.append(f"// ===== service: {service} =====")
        out.append('extern "c" {')
        for entry in entries:
            sym = entry["symbol"]
            if sym == "main":
                continue
            ret, params = parsed_funcs[(service, sym)]
            rtype = _map_type(types, ret)
            ptypes = [_map_type(types, p) for p in params]
            cparams = _split_params(entry["params"])
            names = []
            for p in cparams:
                m = re.search(r"([A-Za-z_]\w*)\s*$", p)
                names.append(m.group(1) if m else f"arg{len(names)}")
            if len(names) != len(ptypes):
                names = [f"arg{i}" for i in range(len(ptypes))]
            rendered = ", ".join(f"{_sanitize(n)}: {t}" for n, t in zip(names, ptypes))
            suffix = "" if rtype == "()" else f" -> {rtype}"
            out.append(f"    // ownership: {entry['ownership']}")
            out.append(f"    // errors: {entry['errors']}")
            out.append(f"    // threads: {entry['threads']}")
            out.append(f"    pub fn {sym}({rendered}){suffix}")
        out.append("}")
        out.append("")
    lib_slime = "\n".join(out)
    manifest = (
        "[package]\n"
        'name = "slime_rt_bindings"\n'
        'version = "0.1.0"\n'
        'edition = "0.5"\n'
        "trusted = true\n\n"
        "[lib]\n"
        'path = "src/lib.slime"\n'
    )
    return manifest, lib_slime


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--write", action="store_true")
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--root", type=pathlib.Path, default=pathlib.Path(__file__).resolve().parents[2])
    args = parser.parse_args()
    if not args.write and not args.check:
        parser.error("pass --write or --check")
    root = args.root.resolve()
    contract_path = root / "runtime/slime_runtime_contracts.h"
    pkg = root / "runtime/slime-rt-bindings"
    manifest, lib_slime = generate(root, contract_path)
    wanted = {
        pkg / "slime.toml": manifest,
        pkg / "src/lib.slime": lib_slime,
    }
    stale = []
    for path, text in wanted.items():
        if args.write:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
        elif not path.is_file() or path.read_text(encoding="utf-8") != text:
            stale.append(path.relative_to(root).as_posix())
    if stale:
        print("stale generated Slime binding:", ", ".join(stale), file=sys.stderr)
        print("run: python3 runtime/contracts/gen_slime_binding.py --write", file=sys.stderr)
        return 1
    if args.check:
        print(f"Slime binding fresh: {len(parse_contracts(contract_path.read_text(encoding='utf-8'))) - 2} functions")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
