"""Parse and validate the shared runtime C contract header and export set."""
from __future__ import annotations

import json
import os
import pathlib
import re
import shlex
import subprocess

SERVICES = (
    "slime-rt-c",
    "slime-rt-tasks",
    "slime-rt-io",
    "slime-rt-store",
    "slime-rt-record",
    "slime-rt-checkpoint",
    "slime-rt-app",
    "slime-rt-desktop",
    "slime-rt-tls",
    "slime-rt-native",
    "slime-rt-clap",
)

SERVICE_HEADERS = {
    "slime-rt-c": ["runtime/slime-rt-c/slime_rt.h"],
    "slime-rt-tasks": ["runtime/slime-rt-tasks/slime_tasks.h"],
    "slime-rt-io": [
        "runtime/slime-rt-io/slime_io.h",
        "runtime/slime-rt-io/slime_io_v1.h",
        "runtime/slime-rt-io/slime_http_v1.h",
        "runtime/slime-rt-io/lifecycle/slime_lifecycle.h",
        "runtime/slime-rt-io/lifecycle/slime_child_scope.h",
    ],
    "slime-rt-store": ["runtime/slime-rt-store/slime_store.h"],
    "slime-rt-record": ["runtime/slime-rt-record/slime_record.h"],
    "slime-rt-checkpoint": ["runtime/slime-rt-checkpoint/slime_checkpoint.h"],
    "slime-rt-app": ["runtime/slime-rt-app/slime_app_shell.h"],
    "slime-rt-desktop": [
        "runtime/slime-rt-io/slime_io.h",
        "runtime/slime-rt-desktop/slime_desktop_v1.h",
        "runtime/slime-rt-desktop/slime_a11y_v1.h",
        "runtime/slime-rt-desktop/slime_menu_macos.h",
        "runtime/slime-rt-native/slime_window.h",
    ],
    "slime-rt-tls": ["runtime/slime-rt-tls/slime_tls.h"],
    "slime-rt-native": [
        "runtime/slime-rt-native/slime_native_host.h",
        "runtime/slime-rt-native/slime_streams.h",
    ],
    "slime-rt-clap": [],
}

SERVICE_FLAGS = {
    "slime-rt-io": [
        "-DSLIME_STORE_RECORDING",
        "-DSLIME_HAS_TASKS",
        "-pthread",
    ],
    "slime-rt-desktop": [
        "-DSLIME_HAS_SDL3",
        "-DSLIME_HAS_A11Y",
        "-DSLIME_DESKTOP_TEST_HOOKS",
        "-pthread",
    ],
    "slime-rt-tls": ["-DSLIME_USE_OPENSSL", "-pthread"],
    "slime-rt-store": [
        "-DSLIME_STORE_RECORDING",
        "-DSLIME_STORE_FAULT_INJECT",
        "-pthread",
    ],
    "slime-rt-tasks": ["-pthread"],
}

ALLOWED_OWNERSHIP = (
    "value",
    "owned_caller",
    "owned_consumed",
    "owned_out_transfer",
    "owned_to_callback_on_admission",
    "borrowed_static",
    "borrowed_callee",
    "borrowed_in",
    "borrowed_bytes_in",
    "borrowed_cstr_in",
    "borrowed_out",
    "borrowed_out_transfer",
    "borrowed_mut",
    "borrowed_opaque",
    "borrowed_opaque_ctx",
    "borrowed_struct_released",
    "callback",
    "consumed_in",
    "no pointer parameters or return",
)

THREAD_MARKERS = (
    "any thread",
    "single thread",
    "main/UI thread",
    "main thread",
    "owning task/fiber thread",
    "process-global",
    "owner thread",
    "single/main",
    "owner only",
    "caller",
    "SPSC",
    "startup",
    "multiple",
    "test-only",
    "process startup",
)


def parse_contracts(text: str) -> list[dict]:
    """Return contract entries parsed from SLIME_RT_CONTRACT macro calls."""
    out: list[dict] = []
    token = "SLIME_RT_CONTRACT("
    i = 0
    while True:
        j = text.find(token, i)
        if j < 0:
            break
        line_start = text.rfind("\n", 0, j) + 1
        if text[line_start:j].lstrip().startswith("#define"):
            i = j + len(token)
            continue
        k = j + len(token)
        depth = 1
        cur: list[str] = []
        args: list[str] = []
        in_string = False
        escaped = False
        while k < len(text) and depth > 0:
            ch = text[k]
            if in_string:
                cur.append(ch)
                if escaped:
                    escaped = False
                elif ch == "\\":
                    escaped = True
                elif ch == '"':
                    in_string = False
            else:
                if ch == '"':
                    in_string = True
                    cur.append(ch)
                elif ch == "(":
                    depth += 1
                    cur.append(ch)
                elif ch == ")":
                    depth -= 1
                    if depth == 0:
                        args.append("".join(cur).strip())
                        break
                    cur.append(ch)
                elif ch == "," and depth == 1:
                    args.append("".join(cur).strip())
                    cur = []
                else:
                    cur.append(ch)
            k += 1
        if len(args) != 7:
            raise ValueError(f"malformed SLIME_RT_CONTRACT near byte {j}: {len(args)} args")
        try:
            service = json.loads(args[0])
            ownership = json.loads(args[4])
            errors = json.loads(args[5])
            threads = json.loads(args[6])
        except json.JSONDecodeError as exc:
            raise ValueError(f"invalid quoted string in contract near byte {j}: {exc}") from exc
        out.append(
            {
                "service": service,
                "ret": " ".join(args[1].split()),
                "symbol": args[2],
                "params": " ".join(args[3].split()),
                "ownership": ownership,
                "errors": errors,
                "threads": threads,
            }
        )
        i = k + 1
    return out


def strip_comments(text: str) -> str:
    out: list[str] = []
    i = 0
    n = len(text)
    state = "code"
    while i < n:
        c = text[i]
        if state == "code":
            if c == "/" and i + 1 < n and text[i + 1] == "*":
                state = "block"
                out.extend("  ")
                i += 2
                continue
            if c == "/" and i + 1 < n and text[i + 1] == "/":
                state = "line"
                out.extend("  ")
                i += 2
                continue
            if c == '"':
                state = "str"
                out.append(" ")
                i += 1
                continue
            if c == "'":
                state = "char"
                out.append(" ")
                i += 1
                continue
            out.append(c)
            i += 1
        elif state == "block":
            if c == "*" and i + 1 < n and text[i + 1] == "/":
                out.extend("  ")
                i += 2
                state = "code"
                continue
            out.append("\n" if c == "\n" else " ")
            i += 1
        elif state == "line":
            if c == "\n":
                out.append("\n")
                state = "code"
            else:
                out.append(" ")
            i += 1
        elif state == "str":
            if c == "\\" and i + 1 < n:
                out.append(" ")
                out.append("\n" if text[i + 1] == "\n" else " ")
                i += 2
                continue
            if c == '"':
                out.append(" ")
                state = "code"
            else:
                out.append("\n" if c == "\n" else " ")
            i += 1
        elif state == "char":
            if c == "\\" and i + 1 < n:
                out.append(" ")
                i += 2
                continue
            if c == "'":
                out.append(" ")
                state = "code"
            else:
                out.append(" ")
            i += 1
    return "".join(out)


def _service_for_runtime_path(path: pathlib.Path, runtime: pathlib.Path) -> str | None:
    parts = path.relative_to(runtime).parts
    if not parts:
        return None
    if parts[0] in ("win32-compat",):
        return None
    if len(parts) > 1 and parts[1] in ("parts", "tests"):
        return None
    if path.name.startswith(("test_", "bench_")) or "test" in path.name:
        return None
    if path.name == 'slime_window.h' and parts[0] == 'slime-rt-native':
        return 'slime-rt-desktop'
    return parts[0] if parts[0] in SERVICES else None


def _parse_defs(path: pathlib.Path) -> list[str]:
    text = strip_comments(path.read_text(encoding="utf-8", errors="ignore")).replace("\\\n", " ")
    names: list[str] = []
    for m in re.finditer(
        r"(?m)^[ \t]*([A-Za-z_][A-Za-z0-9_ \t\*\n]*?)\b([A-Za-z_][A-Za-z0-9_]*)\s*\(([^{};]*)\)\s*\{",
        text,
    ):
        pre, name = m.group(1), m.group(2)
        pre = " ".join(pre.split())
        if name in ("if", "for", "while", "switch", "return", "sizeof", "typeof", "_Alignas", "__attribute__", "case"):
            continue
        if any(x in pre for x in ("=", "typedef ", "->", ".", "&&", "||", ";")):
            continue
        if re.search(r"\bstatic\b", pre):
            continue
        names.append(name)
    return names


def _parse_decls(path: pathlib.Path) -> list[str]:
    text = strip_comments(path.read_text(encoding="utf-8", errors="ignore")).replace("\\\n", " ")
    names: list[str] = []
    for m in re.finditer(
        r"(?m)^[ \t]*([A-Za-z_][A-Za-z0-9_ \t\*\n]*?)\b([A-Za-z_][A-Za-z0-9_]*)\s*\(([^{};]*)\)\s*;",
        text,
    ):
        pre, name = m.group(1), m.group(2)
        pre = " ".join(pre.split())
        if name in ("if", "for", "while", "switch", "return", "sizeof", "typedef"):
            continue
        if any(x in pre for x in ("=", "->", "typedef")):
            continue
        if re.search(r"\b(static|inline|SLIME_PRIM_INLINE|return|__asm__|__asm)\b", pre):
            continue
        names.append(name)
    return names


def scan_exported_functions(root: pathlib.Path) -> dict[str, set[str]]:
    """Return every exported C function per service from runtime sources/headers."""
    runtime = root / "runtime"
    exported: dict[str, set[str]] = {s: set() for s in SERVICES}
    for p in sorted(runtime.rglob("*")):
        if p.suffix not in (".c", ".m"):
            continue
        service = _service_for_runtime_path(p, runtime)
        if not service:
            continue
        exported[service].update(_parse_defs(p))
    for p in sorted(runtime.rglob("*.h")):
        service = _service_for_runtime_path(p, runtime)
        if not service or service == "slime-rt-clap":
            continue
        exported[service].update(_parse_decls(p))
    return exported


def split_params(params: str) -> list[str]:
    text = params.strip()
    if text.startswith("(") and text.endswith(")"):
        text = text[1:-1].strip()
    if text in ("", "void"):
        return []
    out: list[str] = []
    cur: list[str] = []
    depth = 0
    for ch in text:
        if ch in "([<":
            depth += 1
        elif ch in ")]>":
            depth -= 1
        if ch == "," and depth == 0:
            out.append("".join(cur).strip())
            cur = []
        else:
            cur.append(ch)
    if "".join(cur).strip():
        out.append("".join(cur).strip())
    return out


def pointer_params(params: str) -> list[str]:
    names: list[str] = []
    for raw in split_params(params):
        p = " ".join(raw.split())
        if p in ("void", "") or "..." in p:
            continue
        if re.search(r"\(\s*\*\s*([A-Za-z_]\w*)\s*\)", p):
            m = re.search(r"\(\s*\*\s*([A-Za-z_]\w*)\s*\)", p)
            names.append(m.group(1))
            continue
        arr = re.search(r"([A-Za-z_]\w*)\s*(\[[^\]]*\])\s*$", p)
        if arr:
            names.append(arr.group(1))
            continue
        m = re.search(r"([A-Za-z_]\w*)\s*$", p)
        if not m:
            continue
        name = m.group(1)
        before = p[: m.start()]
        if "*" in before:
            names.append(name)
    return names


def service_probe_flags(root: pathlib.Path, service: str) -> list[str]:
    """Use the same headers for declaration checks and generated bindings."""
    flags = list(SERVICE_FLAGS.get(service, []))
    if service in ("slime-rt-io", "slime-rt-desktop"):
        flags.append("-I" + str(root / "runtime/win32-compat"))
    if service == "slime-rt-desktop":
        sdk = os.environ.get("SLIME_WINDOWS_SDL3_DIR")
        if sdk:
            include = pathlib.Path(sdk) / "include"
            if not (include / "SDL3/SDL.h").is_file():
                raise FileNotFoundError(f"missing SDL3/SDL.h under {include}")
            flags.append("-I" + str(include))
        else:
            output = subprocess.check_output(["pkg-config", "--cflags", "sdl3"], text=True)
            flags.extend(shlex.split(output))
    return flags


def service_probe_source(root: pathlib.Path, service: str, entries: list[dict]) -> str:
    """Build a C source that includes the public headers and contract prototypes."""
    tags: set[str] = set()
    for e in entries:
        for text in (e["ret"], e["params"]):
            tags.update(re.findall(r"\bstruct\s+([A-Za-z_]\w*)", text))
    lines = ["#include <stdint.h>"]
    for tag in sorted(tags):
        lines.append(f"struct {tag};")
    for rel in SERVICE_HEADERS[service]:
        lines.append(f'#include "{root / rel}"')
    lines.append("#define SLIME_RT_EMIT_DECLARATIONS")
    lines.append(
        "#define SLIME_RT_CONTRACT(service, ret, name, params, ownership, errors, threads) ret name params;"
    )
    for e in entries:
        lines.append(f"SLIME_RT_CONTRACT({json.dumps(e['service'])}, {e['ret']}, {e['symbol']}, {e['params']}, \"\", \"\", \"\")")
    return "\n".join(lines) + "\n"
