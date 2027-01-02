"""Clean-room static semantic checker for Core Slime (Y11 / draft S03).

Reads ONLY docs/spec rules and contracts/v007_ops.toml (NEVER conformance/table.toml).
"""

from __future__ import annotations

import re
import tomllib
from dataclasses import dataclass
from functools import lru_cache
from pathlib import Path

from .lexer import Diagnostic, Token, lex
from .parser import AstItem, parse

ROOT = Path(__file__).resolve().parent.parent.parent

EFFECT_NAMES: frozenset[str] = frozenset(
    {"Clock", "Console", "Fs", "Net", "Random", "Env", "Process", "Gpu", "Window", "Clipboard", "Audio", "Input", "Sql"}
)

EFFECT_CALLS: dict[str, str] = {
    "print": "Console",
    "println": "Console",
    "eprintln": "Console",
    "dbg": "Console",
    "Console": "Console",
    "Fs": "Fs",
    "Net": "Net",
    "Clock": "Clock",
    "Random": "Random",
    "Env": "Env",
    "Process": "Process",
    "Window": "Window",
}

ALLOC_CALLS: frozenset[str] = frozenset({"Vec", "String", "Map", "Set", "Box", "Channel"})

PRIMITIVE_TYPES: frozenset[str] = frozenset(
    {
        "bool", "char", "str", "i8", "i16", "i32", "i64", "i128", "isize",
        "u8", "u16", "u32", "u64", "u128", "usize", "f32", "f64",
    }
)
INT_TYPES: frozenset[str] = frozenset(
    {"i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize"}
)
FLOAT_TYPES: frozenset[str] = frozenset({"f32", "f64"})

BUILTIN_VALUES: frozenset[str] = (
    EFFECT_NAMES
    | PRIMITIVE_TYPES
    | frozenset(
        {
            "self", "Self", "true", "false", "Some", "None", "Ok", "Err", "Option", "Result",
            "Vec", "String", "Map", "Set", "Box", "Channel", "Bytes", "Slice", "Range", "Buffer",
            "Table", "Columns", "Task", "Chan", "Atomic", "Mutex", "RwLock", "Duration", "Instant",
            "SockAddr", "TcpListener", "TcpStream", "UdpSocket", "IoError", "DesktopError",
            "Color", "Path", "Json", "Math", "Bits", "Simd", "Tensor", "Ordering", "Layout",
            "StrSpan", "ByteSpan", "StrSpan64", "Owned",
            "vec2", "vec3", "vec4", "mat2", "mat3", "mat4", "ivec2", "ivec3", "ivec4",
            "uvec2", "uvec3", "uvec4", "fvec2", "fvec3", "fvec4",
            "print", "println", "eprintln", "dbg", "assert", "assert_eq", "panic", "todo",
            "unreachable", "format", "identity", "take", "drop", "swap", "replace", "move",
            "min", "max", "abs", "clamp", "sqrt", "sin", "cos", "tan", "asin", "acos", "atan",
            "atan2", "floor", "ceil", "round", "trunc", "fract", "exp", "exp2", "ln", "log2",
            "log10", "pow", "fma", "mix", "step", "smoothstep", "dot", "cross", "normalize",
            "sign", "div_rn",
            "length", "distance", "reflect", "refract", "select", "size_of", "align_of",
            "len", "range", "spawn", "join", "await", "sleep", "now", "fence", "barrier",
            "workgroup_barrier", "storage_barrier", "black_box", "require", "requires", "ensures",
            "invariant", "decreases", "old", "from", "with", "uses", "tasks", "par", "out",
            "test", "bench", "mod", "pub", "use", "type", "const", "extern", "view", "capability",
            "Hash", "Eq", "Ord", "Clone", "Copy", "Drop", "Default", "Debug", "Display", "From",
            "Into", "Iter", "IntoIter", "Iterator", "Reader", "Writer", "Str", "Chars",
            "Global", "Local", "Workgroup", "Storage", "Uniform", "Texture", "Sampler",
            "Image", "Font", "Canvas", "A11yNode", "MenuItem", "PickedFile", "DesktopEvent",
            "Http", "Tcp", "Udp", "Tls", "Dns", "Uri", "File", "Dir", "Stdio", "Args",
            "Signal", "Timer", "Deadline", "Seed", "Rng", "Trace", "Replay", "Oracle",
            "Pipeline", "Shader", "Command", "Queue", "Device", "Adapter",
            "dyn", "comptime", "var", "columns", "table", "Shared", "Lock", "Secret",
            "u8_max", "i32_min", "i32_max", "u32_max", "i64_min", "i64_max", "u64_max",
        }
    )
)


@lru_cache(maxsize=1)
def _load_v007_builtin_names() -> frozenset[str]:
    """Load declared builtin/stdlib namespaces and function names from contracts/v007_ops.toml."""
    cfg = ROOT / "contracts" / "v007_ops.toml"
    if not cfg.exists():
        return frozenset()
    text = cfg.read_text(encoding="utf-8")
    names: set[str] = set()
    for m in re.finditer(r'^\s*signature\s*=\s*"(?:fn\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*[.(<:]', text, re.MULTILINE):
        names.add(m.group(1))
    for m in re.finditer(r'^\s*(?:pub\s+)?(?:struct|enum|type|fn)\s+([A-Za-z_][A-Za-z0-9_]*)', text, re.MULTILINE):
        names.add(m.group(1))
    for m in re.finditer(r'^\s*name\s*=\s*"([A-Za-z_][A-Za-z0-9_]*)\.', text, re.MULTILINE):
        names.add(m.group(1))
    for m in re.finditer(r'^\s*name\s*=\s*"(?:builtin\.)?([A-Za-z_][A-Za-z0-9_]*)"', text, re.MULTILINE):
        names.add(m.group(1))
    return frozenset(names)


@lru_cache(maxsize=1)
def _load_net_methods() -> frozenset[str]:
    cfg = ROOT / "contracts" / "v007_ops.toml"
    if not cfg.exists():
        return frozenset()
    text = cfg.read_text(encoding="utf-8")
    methods: set[str] = set()
    for m in re.finditer(r'^\s*signature\s*=\s*"Net\.([A-Za-z0-9_]+)\s*\(', text, re.MULTILINE):
        methods.add(m.group(1))
    data = tomllib.loads(text)
    for section in ("builtins", "ops"):
        tbl = data.get(section, {})
        if isinstance(tbl, dict):
            for key in tbl:
                for prefix in ("Net.", "builtin.Net."):
                    if key.startswith(prefix):
                        methods.add(key[len(prefix):].split(".")[0])
    return frozenset(methods)


@lru_cache(maxsize=1)
def _load_handle_methods() -> dict[str, dict[str, tuple[int, int]]]:
    """Load declared builtin handle method arities from contracts/v007_ops.toml."""
    cfg = ROOT / "contracts" / "v007_ops.toml"
    if not cfg.exists():
        return {}
    data = tomllib.loads(cfg.read_text(encoding="utf-8"))
    handles: dict[str, dict[str, tuple[int, int]]] = {}
    for entry in data.get("builtins", ()):
        if not isinstance(entry, dict) or entry.get("kind") != "handle":
            continue
        receiver = entry.get("receiver")
        method = entry.get("method")
        if not isinstance(receiver, str) or not isinstance(method, str):
            continue
        params = entry.get("params", ())
        n_params = len(params) if isinstance(params, list) else 0
        min_a = entry.get("min_args", n_params)
        max_a = entry.get("max_args", n_params)
        handles.setdefault(receiver, {})[method] = (int(min_a), int(max_a))
    return handles


def _count_call_args(toks: list[Token], open_paren: int) -> int:
    n = len(toks)
    j = open_paren + 1
    if j < n and toks[j].text == ")":
        return 0
    depth = 1
    count = 1
    has_item = False
    while j < n and depth > 0:
        tx = toks[j].text
        if tx in ("(", "[", "{"):
            depth += 1
            has_item = True
        elif tx in (")", "]", "}"):
            depth -= 1
            if depth == 0:
                return count if has_item else max(0, count - 1)
        elif depth == 1 and tx == ",":
            count += 1
            has_item = False
        else:
            has_item = True
        j += 1
    return count if has_item else 0


def _skip_balanced(toks: list[Token], open_idx: int) -> int:
    """Return index of the matching closing delimiter for toks[open_idx], or len(toks)."""
    pairs = {"(": ")", "[": "]", "{": "}"}
    open_tx = toks[open_idx].text
    close_tx = pairs[open_tx]
    depth = 1
    j = open_idx + 1
    while j < len(toks) and depth > 0:
        if toks[j].text == open_tx:
            depth += 1
        elif toks[j].text == close_tx:
            depth -= 1
            if depth == 0:
                return j
        j += 1
    return len(toks)


def _is_desktop_open_at(toks: list[Token], idx: int) -> bool:
    return (
        idx + 3 < len(toks)
        and toks[idx].kind == "IDENT"
        and toks[idx].text == "Desktop"
        and toks[idx + 1].text == "."
        and toks[idx + 2].text == "open"
        and toks[idx + 3].text == "("
    )


def _is_unwrapped_desktop_open(toks: list[Token], idx: int) -> bool:
    if not _is_desktop_open_at(toks, idx):
        return False
    close_idx = _skip_balanced(toks, idx + 3)
    return close_idx + 1 < len(toks) and toks[close_idx + 1].text == "?"


def _find_match_arm_arrow(toks: list[Token], idx: int) -> int | None:
    n = len(toks)
    if idx >= n or toks[idx].text in (",", "}", ";", "=>"):
        return None
    if idx > 0 and toks[idx - 1].text not in ("{", ",", ";", "}") and toks[idx].line == toks[idx - 1].line:
        return None
    start_line = toks[idx].line
    depth = 0
    j = idx
    while j < n:
        tx = toks[j].text
        if tx in ("(", "[", "{"):
            depth += 1
        elif tx in (")", "]", "}"):
            if depth == 0:
                return None
            depth -= 1
        elif depth == 0:
            if tx == "=>":
                return j
            if tx in (",", ";") or toks[j].line > start_line:
                return None
        j += 1
    return None


def _ok_single_binding(toks: list[Token], start: int, arrow_idx: int) -> str | None:
    if (
        start + 3 <= arrow_idx
        and toks[start].kind == "IDENT"
        and toks[start].text == "Ok"
        and toks[start + 1].text == "("
    ):
        vi = start + 2 + (1 if toks[start + 2].kind == "KW" and toks[start + 2].text == "mut" else 0)
        if vi + 1 == arrow_idx - 1 and toks[vi].kind == "IDENT" and toks[vi + 1].text == ")":
            return toks[vi].text
    return None


def _pattern_bound_names(toks: list[Token], start: int, arrow_idx: int) -> dict[str, str | None]:
    names: dict[str, str | None] = {}
    j = start
    while j < arrow_idx:
        tk = toks[j]
        if tk.kind == "KW" and tk.text == "if":
            break
        nxt = toks[j + 1].text if j + 1 < arrow_idx else ""
        if tk.kind == "IDENT" and tk.text != "_" and nxt not in ("(", "{", ":", "."):
            names[tk.text] = None
        j += 1
    return names


def _match_desktop_open_returns_handle(toks: list[Token], match_idx: int) -> bool:
    """Return True iff `match Desktop.open(...) { ... }` has Ok(v) arms yielding bare `v`."""
    if not _is_desktop_open_at(toks, match_idx + 1):
        return False
    close_call = _skip_balanced(toks, match_idx + 4)
    open_brace = close_call + 1
    if open_brace >= len(toks) or toks[open_brace].text != "{":
        return False
    close_brace = _skip_balanced(toks, open_brace)
    saw_ok = False
    j = open_brace + 1
    while j < close_brace:
        if toks[j].text == "{":
            j = _skip_balanced(toks, j) + 1
            continue
        if toks[j].text == "(":
            j = _skip_balanced(toks, j) + 1
            continue
        arrow = _find_match_arm_arrow(toks, j)
        if arrow is None:
            j += 1
            continue
        ok_var = _ok_single_binding(toks, j, arrow)
        if ok_var is not None:
            saw_ok = True
            body_start = arrow + 1
            if body_start >= close_brace:
                return False
            if toks[body_start].text == "{":
                body_end = _skip_balanced(toks, body_start)
                inner = [tk for tk in toks[body_start + 1:body_end] if tk.text != ";"]
                if len(inner) != 1 or inner[0].kind != "IDENT" or inner[0].text != ok_var:
                    return False
                j = body_end + 1
                continue
            after = body_start + 1
            is_bare_var = (
                toks[body_start].kind == "IDENT"
                and toks[body_start].text == ok_var
                and (
                    after >= close_brace
                    or toks[after].text in (",", ";", "}")
                    or (
                        toks[after].line > toks[body_start].line
                        and toks[after].text not in (".", "(", "[", "+", "-", "*", "/", "%", "==", "!=", "<", "<=", ">", ">=", "&&", "||", "as", "?")
                    )
                )
            )
            if not is_bare_var:
                return False
            j = after
            continue
        j = arrow + 1
    return saw_ok


def _norm_base_ty(ty: str) -> str:
    t = ty.strip()
    if t.startswith("(") and t.endswith(")"):
        return t
    return t.split("<")[0].split()[0].strip() if t else ""


def _literal_kind_matches(lit_kind: str, lit_text: str, target_ty: str) -> bool:
    t = _norm_base_ty(target_ty)
    if not t or t in ("Self", "T", "U", "A", "B", "C", "()") or t.startswith("("):
        return True
    if lit_kind == "FLOAT":
        return t in FLOAT_TYPES
    if lit_kind == "INT":
        if any(lit_text.endswith(suf) for suf in ("f32", "f64")):
            return t in FLOAT_TYPES
        return t in INT_TYPES
    if lit_kind == "STR":
        return t in ("str", "String")
    if lit_kind == "KW" and lit_text in ("true", "false"):
        return t == "bool"
    return True


def _scalar_types_compatible(actual: str, expected: str) -> bool:
    a = _norm_base_ty(actual)
    e = _norm_base_ty(expected)
    if not a or not e:
        return True
    if a == e:
        return True
    if a == "str" and e == "String":
        return True
    if a in PRIMITIVE_TYPES and e in PRIMITIVE_TYPES:
        if a in INT_TYPES and e in INT_TYPES:
            return True
        if a in FLOAT_TYPES and e in FLOAT_TYPES:
            return True
        return False
    return True


def _infer_single_tok_or_expr_ty(expr_toks: list[Token], local_tys: dict[str, str], all_items: dict[str, AstItem]) -> str:
    if not expr_toks:
        return ""
    # Strip trailing semicolons / wrapping parens
    s = 0
    e = len(expr_toks)
    while s < e and expr_toks[e - 1].text == ";":
        e -= 1
    while e - s >= 2 and expr_toks[s].text == "(" and expr_toks[e - 1].text == ")":
        depth = 0
        wraps = True
        for k in range(s, e - 1):
            if expr_toks[k].text == "(":
                depth += 1
            elif expr_toks[k].text == ")":
                depth -= 1
                if depth == 0:
                    wraps = False
                    break
        if wraps:
            s += 1
            e -= 1
        else:
            break
    sub = expr_toks[s:e]
    if len(sub) == 1:
        tk = sub[0]
        if tk.kind == "STR":
            return "str"
        if tk.kind == "FLOAT":
            return "f32" if tk.text.endswith("f32") else "f64"
        if tk.kind == "INT":
            for suf in ("u8", "u16", "u32", "u64", "usize", "i8", "i16", "i32", "i64", "isize"):
                if tk.text.endswith(suf):
                    return suf
            return "i32"
        if tk.kind == "KW" and tk.text in ("true", "false"):
            return "bool"
        if tk.kind == "IDENT":
            return local_tys.get(tk.text, "")
    if len(sub) >= 3 and sub[0].kind == "IDENT" and sub[1].text == "(" and sub[-1].text == ")":
        callee = all_items.get(sub[0].text)
        if callee is not None and callee.kind == "fn":
            return _norm_base_ty(callee.ret_ty)
    return ""


@dataclass(frozen=True)
class CheckResult:
    accepted: bool
    diagnostics: list[Diagnostic]


def _check_balanced_delims(tokens: list[Token]) -> list[Diagnostic]:
    diags: list[Diagnostic] = []
    stack: list[tuple[str, int, int]] = []
    match = {")": "(", "]": "[", "}": "{"}
    for t in tokens:
        if t.kind == "OP" and t.text in ("(", "[", "{"):
            stack.append((t.text, t.line, t.col))
        elif t.kind == "OP" and t.text in match:
            if not stack or stack[-1][0] != match[t.text]:
                diags.append(Diagnostic("E0101", f"unmatched `{t.text}`", t.line, t.col))
            else:
                stack.pop()
    for op, line, col in stack:
        diags.append(Diagnostic("E0101", f"unclosed `{op}`", line, col))
    return diags


def _compute_transitive_effects(all_items: dict[str, AstItem]) -> dict[str, set[str]]:
    effs: dict[str, set[str]] = {}
    aliases: dict[str, dict[str, str]] = {}
    for name, it in all_items.items():
        if it.kind != "fn":
            continue
        cur = set(it.uses)
        toks = it.body_tokens
        m: dict[str, str] = {}
        for i, t in enumerate(toks):
            if t.kind == "IDENT" and t.text in EFFECT_CALLS and (i == 0 or toks[i - 1].text != "."):
                is_call = i + 1 < len(toks) and toks[i + 1].text in ("(", ".")
                if is_call:
                    cur.add(EFFECT_CALLS[t.text])
            if t.kind == "KW" and t.text == "let" and i + 3 < len(toks) and toks[i + 1].kind == "IDENT" and toks[i + 2].text == "=" and toks[i + 3].kind == "IDENT":
                if toks[i + 3].text in all_items:
                    m[toks[i + 1].text] = toks[i + 3].text
        effs[name] = cur
        aliases[name] = m
    changed = True
    while changed:
        changed = False
        for name, it in all_items.items():
            if it.kind != "fn":
                continue
            toks = it.body_tokens
            cur = effs[name]
            amap = aliases.get(name, {})
            for i, t in enumerate(toks):
                if t.kind == "IDENT" and i + 1 < len(toks) and toks[i + 1].text == "(":
                    target = amap.get(t.text, t.text)
                    if target in effs:
                        before = len(cur)
                        cur.update(effs[target])
                        if len(cur) > before:
                            changed = True
    return effs


def _check_body_semantics(
    item: AstItem,
    structs: dict[str, AstItem],
    net_methods: frozenset[str],
    all_items: dict[str, AstItem],
    fn_effects: dict[str, set[str]],
) -> list[Diagnostic]:
    diags: list[Diagnostic] = []
    toks = item.body_tokens
    n = len(toks)

    # Track local mutability, move state, linear consumption, active borrows, int literals
    immutable_locals: set[str] = set()
    linear_locals: set[str] = set()
    consumed_linear: set[str] = set()
    moved_locals: dict[str, int] = {}
    skip_move_check_idx = -1
    mut_borrowed: set[str] = set()
    non_copy_locals: set[str] = set()
    view_loans: dict[str, list[str]] = {}  # loan_var -> list of parent paths (e.g. ["stock", "stock.product"])
    int_lit_vals: dict[str, int] = {}
    local_tys: dict[str, str] = {}
    handle_locals: dict[str, str] = {}
    handle_scopes: list[tuple[dict[str, str], tuple[int, int, dict[str, str | None]] | None]] = []
    pending_arm_bindings: dict[str, str | None] | None = None
    arm_expr_bindings: tuple[int, int, dict[str, str | None]] | None = None
    match_delim_depths: list[int] = []
    delim_depth = 0
    handle_methods = _load_handle_methods()
    str_view_params: set[str] = set()
    declared_locals: set[str] = set(all_items.keys()) | set(BUILTIN_VALUES) | set(_load_v007_builtin_names())
    for st in structs.values():
        declared_locals.update(st.fields)
    for it_other in all_items.values():
        if it_other.kind == "enum":
            declared_locals.update(it_other.variants)
        elif it_other.kind == "struct":
            declared_locals.update(it_other.fields)
        elif it_other.kind == "use":
            # Harvest imported item names from `use mod.sub.{A, B as C}` / `use mod.sub.Name`
            btoks = it_other.body_tokens
            for bi, bt in enumerate(btoks):
                if bt.kind == "IDENT":
                    nxt = btoks[bi + 1].text if bi + 1 < len(btoks) else ""
                    if nxt in (",", "}", ";", ""):
                        declared_locals.add(bt.text)
            if it_other.name:
                declared_locals.add(it_other.name)

    for pname, pty, pmut in item.params:
        declared_locals.add(pname)
        if not pmut and pname != "self":
            immutable_locals.add(pname)
        base_ty = _norm_base_ty(pty)
        if base_ty:
            local_tys[pname] = base_ty
        if base_ty == "str":
            str_view_params.add(pname)
        if base_ty in structs and structs[base_ty].is_linear:
            linear_locals.add(pname)
        if base_ty in structs and not structs[base_ty].is_copy:
            non_copy_locals.add(pname)
        if base_ty in ("Vec", "String", "Map", "Set", "Box", "Channel"):
            non_copy_locals.add(pname)

    # Pre-scan local bindings (`let`, `for`, `par for`, closure `|...|`, `match` pattern vars)
    # so forward/shadowed bindings inside nested blocks don't false-positive on E0211.
    for k_idx, tk in enumerate(toks):
        if tk.kind in ("KW", "IDENT") and tk.text in ("let", "var") and k_idx + 1 < n:
            m = k_idx + 1
            if toks[m].kind == "KW" and toks[m].text == "mut":
                m += 1
            if m < n and toks[m].kind == "IDENT":
                if m + 1 < n and toks[m + 1].text in ("{", "("):
                    open_ch, close_ch = toks[m + 1].text, ("}" if toks[m + 1].text == "{" else ")")
                    depth = 1
                    q = m + 2
                    while q < n and depth > 0:
                        if toks[q].text == open_ch:
                            depth += 1
                        elif toks[q].text == close_ch:
                            depth -= 1
                        elif toks[q].kind == "IDENT":
                            declared_locals.add(toks[q].text)
                        q += 1
                else:
                    declared_locals.add(toks[m].text)
            elif m < n and toks[m].text == "(":
                depth = 1
                q = m + 1
                while q < n and depth > 0:
                    if toks[q].text == "(":
                        depth += 1
                    elif toks[q].text == ")":
                        depth -= 1
                    elif toks[q].kind == "IDENT":
                        declared_locals.add(toks[q].text)
                    q += 1
        elif tk.kind == "KW" and tk.text in ("struct", "enum", "type", "const", "mod", "use") and k_idx + 1 < n:
            q = k_idx + 1
            while q < n and toks[q].text not in (";", "{", "=", "("):
                if toks[q].kind == "IDENT":
                    declared_locals.add(toks[q].text)
                q += 1
        elif tk.kind == "KW" and tk.text == "for" and k_idx + 1 < n:
            q = k_idx + 1
            while q < n and not (toks[q].kind == "KW" and toks[q].text == "in"):
                if toks[q].kind == "IDENT":
                    declared_locals.add(toks[q].text)
                q += 1
        elif tk.kind == "OP" and tk.text == "|":
            q = k_idx + 1
            c_names: list[str] = []
            ok_closure = False
            while q < n and q <= k_idx + 24:
                if toks[q].text == "|":
                    ok_closure = True
                    break
                if toks[q].text in (";", "{", "}", "="):
                    break
                if toks[q].kind == "IDENT":
                    prev_s = toks[q - 1].text if q > 0 else ""
                    if prev_s in ("|", ",", "mut", "take"):
                        c_names.append(toks[q].text)
                q += 1
            if ok_closure:
                declared_locals.update(c_names)
        elif tk.kind == "OP" and tk.text == "=>" and k_idx > 0:
            q = k_idx - 1
            p_depth = 0
            while q >= 0:
                qt = toks[q].text
                if qt in (")", "]", "}"):
                    p_depth += 1
                elif qt in ("(", "[", "{"):
                    if p_depth == 0:
                        break
                    p_depth -= 1
                elif p_depth == 0 and qt in (",", "=>", ";"):
                    break
                if toks[q].kind == "IDENT":
                    declared_locals.add(toks[q].text)
                q -= 1
        elif tk.kind == "KW" and tk.text == "fn" and k_idx + 1 < n and toks[k_idx + 1].kind == "IDENT":
            declared_locals.add(toks[k_idx + 1].text)
        elif tk.kind == "OP" and tk.text == ":" and k_idx > 0 and toks[k_idx - 1].kind == "IDENT":
            # Struct field initializer keys (`Foo { bar: 1 }`) or labeled loops
            pass

    # Track GPU binding aliases & divergent barriers
    if_depth = 0
    brace_stack: list[str] = []
    with_provided: set[str] = set()
    spawn_depth = 0

    def _is_effect_allowed(eff: str, is_console_free: bool) -> bool:
        if eff in item.uses or eff in with_provided:
            return True
        if is_console_free and not item.has_uses:
            return True
        return False

    i = 0
    while i < n:
        t = toks[i]

        if t.kind == "OP" and t.text in ("(", "["):
            delim_depth += 1
        elif t.kind == "OP" and t.text in (")", "]"):
            delim_depth = max(0, delim_depth - 1)

        # Track conditional depth for GPU divergent barrier & early-return linear checks
        if t.kind == "KW" and t.text == "if":
            brace_stack.append("if")
        elif t.kind == "KW" and t.text == "match":
            brace_stack.append("desktop_match" if _is_desktop_open_at(toks, i + 1) else "match")
        elif t.text == "spawn" and i + 1 < n and toks[i + 1].text == "{":
            brace_stack.append("spawn")
        elif t.kind == "KW" and t.text == "with" and i + 1 < n and toks[i + 1].text == "{":
            j = i + 2
            while j < n and toks[j].text != "}":
                if toks[j].kind == "IDENT" and toks[j].text in EFFECT_NAMES:
                    with_provided.add(toks[j].text)
                j += 1
            brace_stack.append("with_hdr")
        elif t.kind == "OP" and t.text == "{":
            handle_scopes.append((handle_locals.copy(), arm_expr_bindings))
            if pending_arm_bindings is not None:
                for bname, bkind in pending_arm_bindings.items():
                    if bkind is None:
                        handle_locals.pop(bname, None)
                    else:
                        handle_locals[bname] = bkind
                pending_arm_bindings = None
                arm_expr_bindings = None
            if brace_stack and brace_stack[-1] == "if":
                if_depth += 1
                brace_stack[-1] = "if_body"
            elif brace_stack and brace_stack[-1] == "desktop_match":
                brace_stack[-1] = "desktop_match_body"
                match_delim_depths.append(delim_depth)
            elif brace_stack and brace_stack[-1] == "match":
                brace_stack[-1] = "match_body"
                match_delim_depths.append(delim_depth)
            elif brace_stack and brace_stack[-1] == "spawn":
                spawn_depth += 1
                brace_stack[-1] = "spawn_body"
            elif brace_stack and brace_stack[-1] == "with_hdr":
                brace_stack[-1] = "with_spec"
            elif brace_stack and brace_stack[-1] == "with_spec_done":
                brace_stack[-1] = "with_body"
            else:
                brace_stack.append("{")
        elif t.kind == "OP" and t.text == "}":
            if handle_scopes:
                handle_locals, arm_expr_bindings = handle_scopes.pop()
            if brace_stack:
                top = brace_stack.pop()
                if top == "if_body":
                    if_depth = max(0, if_depth - 1)
                elif top in ("desktop_match_body", "match_body") and match_delim_depths:
                    match_delim_depths.pop()
                elif top == "spawn_body":
                    spawn_depth = max(0, spawn_depth - 1)
                elif top == "with_spec":
                    brace_stack.append("with_spec_done")
                elif top == "with_body":
                    with_provided.clear()

        # Borrowed `str` escaping into `spawn { ... }` (E0409)
        if spawn_depth > 0 and t.kind == "IDENT" and t.text in str_view_params:
            if i == 0 or toks[i - 1].text != ".":
                diags.append(Diagnostic("E0409", f"borrowed `str` view `{t.text}` cannot escape into `spawn`", t.line, t.col))

        # Undeclared value-position identifier check (E0211)
        if (
            item.kind == "fn"
            and t.kind == "IDENT"
            and t.text not in declared_locals
            and not t.text.startswith("_")
        ):
            prev_t = toks[i - 1] if i > 0 else None
            next_t = toks[i + 1] if i + 1 < n else None
            prev_txt = prev_t.text if prev_t is not None else ""
            next_txt = next_t.text if next_t is not None else ""
            is_member_or_path = prev_txt in (".", "::", "@", "'")
            is_struct_field_key = next_txt == ":" and prev_txt in ("{", ",")
            is_type_pos = prev_txt in (":", "->", "as", "impl", "where", "struct", "enum", "trait", "type", "mod", "use", "from")
            is_named_arg = next_txt == ":" and prev_txt in ("(", ",")
            is_generic_arg = prev_txt in ("<", ",") and next_txt in (">", ",", ">>")
            if not (is_member_or_path or is_struct_field_key or is_type_pos or is_named_arg or is_generic_arg):
                diags.append(Diagnostic("E0211", f"cannot find value `{t.text}` in this scope", t.line, t.col))

        # @no_alloc check for heap allocations
        if item.is_no_alloc and t.kind == "IDENT" and t.text in ALLOC_CALLS:
            if i + 1 < n and toks[i + 1].kind == "OP" and toks[i + 1].text == ".":
                diags.append(Diagnostic("E_ALLOC_IN_NO_ALLOC", f"allocation `{t.text}` inside `@no_alloc`", t.line, t.col))

        # GPU barriers: divergent inside @gpu OR disallowed outside @gpu (E0331)
        if t.kind == "IDENT" and t.text in ("workgroup_barrier", "storage_barrier") and i + 1 < n and toks[i + 1].text == "(":
            if not item.is_gpu:
                diags.append(Diagnostic("E0331", f"`{t.text}` is only allowed inside `@gpu` functions", t.line, t.col))
            elif if_depth > 0:
                diags.append(Diagnostic("E_GPU_DIVERGENT_BARRIER", "barrier inside conditional branch", t.line, t.col))
        elif item.is_gpu and t.kind == "IDENT" and t.text == "barrier" and i + 1 < n and toks[i + 1].text == "(" and if_depth > 0:
            diags.append(Diagnostic("E_GPU_DIVERGENT_BARRIER", "barrier inside conditional branch", t.line, t.col))

        # Gpu.dispatch duplicate buffer aliasing (`Gpu.dispatch(k, grid, buf, buf)`)
        if t.kind == "IDENT" and t.text == "Gpu" and i + 3 < n and toks[i + 1].text == "." and toks[i + 2].text == "dispatch" and toks[i + 3].text == "(":
            depth = 1
            j = i + 4
            buf_args: list[str] = []
            arg_idx = 0
            cur_toks: list[Token] = []
            while j < n and depth > 0:
                tk = toks[j]
                if tk.text in ("(", "[", "{"):
                    depth += 1
                    cur_toks.append(tk)
                elif tk.text in (")", "]", "}"):
                    depth -= 1
                    if depth == 0:
                        if arg_idx >= 2 and len(cur_toks) == 1 and cur_toks[0].kind == "IDENT":
                            buf_args.append(cur_toks[0].text)
                        break
                    cur_toks.append(tk)
                elif depth == 1 and tk.text == ",":
                    if arg_idx >= 2 and len(cur_toks) == 1 and cur_toks[0].kind == "IDENT":
                        buf_args.append(cur_toks[0].text)
                    arg_idx += 1
                    cur_toks = []
                else:
                    cur_toks.append(tk)
                j += 1
            if len(buf_args) != len(set(buf_args)):
                diags.append(Diagnostic("E_GPU_BINDING_ALIAS", "aliased buffer arguments passed to `Gpu.dispatch`", t.line, t.col))

        # Clock.Fixed expects f32 dt
        if t.kind == "IDENT" and t.text == "Clock" and i + 3 < n and toks[i + 1].text == "." and toks[i + 2].text == "Fixed" and toks[i + 3].text == "(":
            j = i + 4
            while j < n and toks[j].text != ")":
                if toks[j].kind == "FLOAT" and toks[j].text.endswith("f64"):
                    diags.append(Diagnostic("E0301", "Clock.Fixed expects `f32`, found `f64`", toks[j].line, toks[j].col))
                j += 1

        # Unknown Net.<method>
        if t.kind == "IDENT" and t.text == "Net" and i + 2 < n and toks[i + 1].text == "." and toks[i + 2].kind == "IDENT":
            meth = toks[i + 2].text
            if net_methods and meth not in net_methods and not meth.startswith("_"):
                diags.append(Diagnostic("E0310", f"unknown method `Net.{meth}`", toks[i + 2].line, toks[i + 2].col))

        # Match arm bindings & shadowing (only at the match body's paren/bracket depth)
        if (
            brace_stack
            and brace_stack[-1] in ("desktop_match_body", "match_body")
            and match_delim_depths
            and delim_depth == match_delim_depths[-1]
        ):
            arrow_idx = _find_match_arm_arrow(toks, i)
            if arrow_idx is not None:
                if arm_expr_bindings is not None and len(brace_stack) == arm_expr_bindings[0]:
                    arm_expr_bindings = None
                ok_var = _ok_single_binding(toks, i, arrow_idx) if brace_stack[-1] == "desktop_match_body" else None
                bindings: dict[str, str | None] = (
                    {ok_var: "DesktopWindow"}
                    if ok_var is not None
                    else _pattern_bound_names(toks, i, arrow_idx)
                )
                if arrow_idx + 1 < n and toks[arrow_idx + 1].text == "{":
                    pending_arm_bindings = bindings
                else:
                    arm_expr_bindings = (len(brace_stack), delim_depth, bindings)

        if (
            t.kind == "OP"
            and t.text == ","
            and arm_expr_bindings is not None
            and len(brace_stack) == arm_expr_bindings[0]
            and delim_depth == arm_expr_bindings[1]
        ):
            arm_expr_bindings = None

        # Known builtin handle method name & arity check (from contracts/v007_ops.toml)
        active_hk: str | None = None
        if t.kind == "IDENT":
            if arm_expr_bindings is not None and t.text in arm_expr_bindings[2]:
                active_hk = arm_expr_bindings[2][t.text]
            else:
                active_hk = handle_locals.get(t.text)
        if (
            active_hk is not None
            and i + 3 < n
            and toks[i + 1].text == "."
            and toks[i + 2].kind == "IDENT"
            and toks[i + 3].text == "("
            and (i == 0 or toks[i - 1].text != ".")
        ):
            meth = toks[i + 2].text
            table = handle_methods.get(active_hk, {})
            argc = _count_call_args(toks, i + 3)
            bounds = table.get(meth)
            if table and (bounds is None or argc < bounds[0] or argc > bounds[1]):
                diags.append(
                    Diagnostic(
                        "E0310",
                        f"unknown method `{meth}` (or wrong argument count {argc}) on handle `{active_hk}`",
                        toks[i + 2].line,
                        toks[i + 2].col,
                    )
                )

        # Direct effect checks inside pub fn
        if item.kind == "fn" and item.is_pub and t.kind == "IDENT" and t.text in EFFECT_CALLS:
            if i == 0 or toks[i - 1].text != ".":
                eff = EFFECT_CALLS[t.text]
                is_free = t.text in ("print", "println", "eprintln", "dbg")
                is_call = i + 1 < n and toks[i + 1].text == ("(" if is_free else ".")
                if is_call and not _is_effect_allowed(eff, is_free):
                    diags.append(Diagnostic("E0315", f"effect `{eff}` not declared in `uses`", t.line, t.col))

        # Explicit `return <expr>` type check against `item.ret_ty`
        if item.kind == "fn" and spawn_depth == 0 and item.ret_ty.strip() and t.kind == "KW" and t.text == "return":
            ret_end = i + 1
            while ret_end < n and toks[ret_end].text not in (";", "}") and toks[ret_end].line == t.line:
                ret_end += 1
            ret_toks = toks[i + 1:ret_end]
            if len(ret_toks) == 1 and not _literal_kind_matches(ret_toks[0].kind, ret_toks[0].text, item.ret_ty):
                diags.append(Diagnostic("E0301", f"return type mismatch: expected `{item.ret_ty}`, found `{ret_toks[0].text}`", ret_toks[0].line, ret_toks[0].col))
            else:
                inferred_r = _infer_single_tok_or_expr_ty(ret_toks, local_tys, all_items)
                if inferred_r and not _scalar_types_compatible(inferred_r, item.ret_ty):
                    diags.append(Diagnostic("E0301", f"return type mismatch: expected `{item.ret_ty}`, found `{inferred_r}`", t.line, t.col))

        # Early `return` before linear locals are consumed
        if t.kind == "KW" and t.text == "return" and if_depth > 0:
            for lname in sorted(linear_locals):
                if lname not in consumed_linear:
                    diags.append(Diagnostic("E_LINEAR_UNCONSUMED", f"linear value `{lname}` unconsumed on early return", t.line, t.col))

        # Local `let [mut] ... = expr`
        if t.kind == "KW" and t.text == "let" and i + 1 < n:
            j = i + 1
            is_mut = False
            if toks[j].kind == "KW" and toks[j].text == "mut":
                is_mut = True
                j += 1
            # Linear destructuring: `let StructName { ... } = var`
            if j + 1 < n and toks[j].kind == "IDENT" and toks[j].text in structs and toks[j + 1].text == "{":
                k = j + 2
                depth = 1
                while k < n and depth > 0:
                    if toks[k].text == "{":
                        depth += 1
                    elif toks[k].text == "}":
                        depth -= 1
                    k += 1
                if k + 1 < n and toks[k].text == "=" and toks[k + 1].kind == "IDENT":
                    consumed_linear.add(toks[k + 1].text)
            elif j < n and toks[j].kind == "IDENT":
                vname = toks[j].text
                if not is_mut:
                    immutable_locals.add(vname)
                else:
                    immutable_locals.discard(vname)
                k = j + 1
                ty_tok = ""
                if k < n and toks[k].text == ":":
                    k += 1
                    ty_tok = toks[k].text if k < n else ""
                    if ty_tok in structs and structs[ty_tok].is_linear:
                        linear_locals.add(vname)
                    if ty_tok in structs and not structs[ty_tok].is_copy:
                        non_copy_locals.add(vname)
                    if ty_tok in ("Vec", "String", "Map", "Set", "Box", "Channel"):
                        non_copy_locals.add(vname)
                eq_i = k
                while eq_i < n and toks[eq_i].text not in ("=", ";"):
                    eq_i += 1
                if eq_i + 1 < n and toks[eq_i].text == "=":
                    rhs = toks[eq_i + 1]
                    if _is_unwrapped_desktop_open(toks, eq_i + 1) or (
                        rhs.kind == "KW"
                        and rhs.text == "match"
                        and _match_desktop_open_returns_handle(toks, eq_i + 1)
                    ):
                        handle_locals[vname] = "DesktopWindow"
                    elif rhs.kind == "IDENT" and rhs.text in handle_locals and (
                        eq_i + 2 >= n or toks[eq_i + 2].text != "."
                    ):
                        handle_locals[vname] = handle_locals[rhs.text]
                    else:
                        handle_locals.pop(vname, None)
                    # Track struct construction `let a = Owned { ... }`
                    if rhs.kind == "IDENT" and rhs.text in structs:
                        if structs[rhs.text].is_linear:
                            linear_locals.add(vname)
                        if not structs[rhs.text].is_copy:
                            non_copy_locals.add(vname)
                    # Track integer literal flowing through simple call (`let start = identity(256)`)
                    if rhs.kind == "IDENT" and eq_i + 3 < n and toks[eq_i + 2].text == "(" and toks[eq_i + 3].kind == "INT" and toks[eq_i + 4].text == ")":
                        try:
                            int_lit_vals[vname] = int(toks[eq_i + 3].text.replace("_", ""), 0)
                        except ValueError:
                            pass
                    # Track view borrow chain `let label = stock.product.name.as_str()`
                    if rhs.kind == "IDENT":
                        p_parts = [rhs.text]
                        q = eq_i + 2
                        while q + 1 < n and toks[q].text == "." and toks[q + 1].kind == "IDENT":
                            if toks[q + 1].text == "as_str" and q + 2 < n and toks[q + 2].text == "(":
                                if len(p_parts) >= 2:
                                    prefixes = [".".join(p_parts[:m]) for m in range(1, len(p_parts))]
                                    view_loans[vname] = prefixes
                                break
                            p_parts.append(toks[q + 1].text)
                            q += 2
                    if ty_tok:
                        local_tys[vname] = _norm_base_ty(ty_tok)
                    else:
                        rhs_end = eq_i + 1
                        while rhs_end < n and toks[rhs_end].text != ";" and toks[rhs_end].line == rhs.line:
                            rhs_end += 1
                        inf_l = _infer_single_tok_or_expr_ty(toks[eq_i + 1:rhs_end], local_tys, all_items)
                        if inf_l:
                            local_tys[vname] = inf_l
                    # Explicit literal type mismatches
                    if ty_tok:
                        if rhs.kind == "FLOAT" and ty_tok in ("i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "usize", "bool", "str"):
                            diags.append(Diagnostic("E0301", f"expected `{ty_tok}`, found float literal", rhs.line, rhs.col))
                        elif rhs.kind == "INT" and ty_tok in ("f32", "f64", "bool", "str"):
                            diags.append(Diagnostic("E0301", f"expected `{ty_tok}`, found integer literal", rhs.line, rhs.col))
                        elif rhs.kind == "STR" and ty_tok in ("i32", "i64", "u32", "u64", "f32", "f64", "bool"):
                            diags.append(Diagnostic("E0301", f"expected `{ty_tok}`, found string literal", rhs.line, rhs.col))
                        elif rhs.kind == "KW" and rhs.text in ("true", "false") and ty_tok in ("i32", "i64", "u32", "u64", "f32", "f64", "str"):
                            diags.append(Diagnostic("E0301", f"expected `{ty_tok}`, found bool literal", rhs.line, rhs.col))
                    # Move tracking: `let b = a` where `a` is non-@copy
                    if rhs.kind == "IDENT" and rhs.text in non_copy_locals:
                        after_rhs = toks[eq_i + 2].text if eq_i + 2 < n else ""
                        if after_rhs != "." and rhs.text not in moved_locals:
                            moved_locals[rhs.text] = rhs.line
                            skip_move_check_idx = eq_i + 1
                    elif rhs.kind == "KW" and rhs.text == "take" and eq_i + 2 < n and toks[eq_i + 2].kind == "IDENT":
                        moved_locals[toks[eq_i + 2].text] = rhs.line
                        consumed_linear.add(toks[eq_i + 2].text)

        # Check literal width overflow for `u8` return (`identity(start + 0)`)
        if item.ret_ty.strip() == "u8" and t.kind == "IDENT" and t.text in int_lit_vals:
            val = int_lit_vals[t.text]
            if val < 0 or val > 255:
                diags.append(Diagnostic("E0319", f"literal `{val}` out of range for `u8`", t.line, t.col))

        # Track `take x` consumption & `finish(tx)` linear arg consumption
        if t.kind == "KW" and t.text == "take" and i + 1 < n and toks[i + 1].kind == "IDENT":
            vname = toks[i + 1].text
            if vname in moved_locals:
                diags.append(Diagnostic("E0407", f"use of moved value `{vname}`", toks[i + 1].line, toks[i + 1].col))
            moved_locals[vname] = t.line
            consumed_linear.add(vname)
            i += 2
            continue

        # Calling a function whose parameter takes linear type consumes the passed local
        if t.kind == "IDENT" and t.text in all_items and i + 2 < n and toks[i + 1].text == "(":
            callee = all_items[t.text]
            if callee.kind == "fn":
                arg_k = i + 2
                for _, pty, _ in callee.params:
                    base_p = pty.split("<")[0].strip()
                    if base_p in structs and structs[base_p].is_linear and arg_k < n and toks[arg_k].kind == "IDENT":
                        consumed_linear.add(toks[arg_k].text)
                    while arg_k < n and toks[arg_k].text not in (",", ")"):
                        arg_k += 1
                    arg_k += 1

        # Reassignment to borrowed parent path (`stock.product = ...` while `label` borrows `stock.product.name`)
        if t.kind == "IDENT" and view_loans:
            p_parts = [t.text]
            q = i + 1
            while q + 1 < n and toks[q].text == "." and toks[q + 1].kind == "IDENT":
                p_parts.append(toks[q + 1].text)
                q += 2
            if q < n and toks[q].kind == "OP" and toks[q].text == "=":
                lhs_path = ".".join(p_parts)
                for lvar, parents in view_loans.items():
                    if lhs_path in parents:
                        # Only flag if `lvar` is referenced again after this assignment
                        if any(toks[r].kind == "IDENT" and toks[r].text == lvar for r in range(q + 1, n)):
                            diags.append(Diagnostic("E0404", f"cannot mutate `{lhs_path}` while borrowed by `{lvar}`", t.line, t.col))

        # Direct immutable assignment `x = ...`
        if t.kind == "IDENT" and t.text in immutable_locals and i + 1 < n and toks[i + 1].kind == "OP" and toks[i + 1].text in ("=", "+=", "-=", "*=", "/=", "%="):
            prev_t = toks[i - 1].text if i > 0 else ""
            if prev_t not in ("let", "mut", ".", ","):
                diags.append(Diagnostic("E0405", f"cannot assign to immutable local `{t.text}`", t.line, t.col))

        # Use-after-move check (now includes `a.s` field access, ignoring only `let`/`mut` declarations)
        if t.kind == "IDENT" and t.text in moved_locals and i != skip_move_check_idx and (i == 0 or toks[i - 1].text not in ("let", "mut", ".")):
            diags.append(Diagnostic("E0407", f"use of moved value `{t.text}`", t.line, t.col))

        # Track `mut` borrow exclusivity
        if t.kind == "KW" and t.text == "mut" and i + 1 < n and toks[i + 1].kind == "IDENT":
            prev_t = toks[i - 1].text if i > 0 else ""
            if prev_t != "let":
                bname = toks[i + 1].text
                if bname in mut_borrowed:
                    diags.append(Diagnostic("E0404", f"overlapping mutable borrow of `{bname}`", t.line, t.col))
                mut_borrowed.add(bname)
                if i + 2 < n and toks[i + 2].text == ")":
                    mut_borrowed.discard(bname)
        if t.kind == "OP" and t.text == ";":
            mut_borrowed.clear()

        # Transitive private-helper effect check on pub fn
        if item.kind == "fn" and item.is_pub and t.kind == "IDENT" and t.text in fn_effects:
            if i + 1 < n and toks[i + 1].text == "(":
                for eff in fn_effects[t.text]:
                    if not _is_effect_allowed(eff, False):
                        diags.append(Diagnostic("E0315", f"callee `{t.text}` requires effect `{eff}`", t.line, t.col))

        i += 1

    # Check implicit tail expression type against `item.ret_ty`
    if item.kind == "fn" and item.ret_ty.strip() and toks:
        tail_start = 0
        depth_b = 0
        for idx_t in range(n - 1, -1, -1):
            tk = toks[idx_t]
            if tk.text in ("}", ")", "]"):
                depth_b += 1
            elif tk.text in ("{", "(", "["):
                depth_b -= 1
            elif depth_b == 0 and tk.text == ";":
                tail_start = idx_t + 1
                break
        tail_toks = toks[tail_start:]
        if tail_toks and tail_toks[0].kind == "KW" and tail_toks[0].text == "let":
            # Statement on a new line without explicit semicolon: take tokens from the last line.
            last_line = tail_toks[-1].line
            tail_toks = [x for x in tail_toks if x.line == last_line and x.text != ";"]
        if tail_toks and not (tail_toks[0].kind == "KW" and tail_toks[0].text in ("let", "if", "match", "while", "for", "loop", "return", "assert", "tasks", "with")):
            last_line = tail_toks[-1].line
            tail_line_toks = [x for x in tail_toks if x.line == last_line and x.text != ";"]
            if len(tail_line_toks) == 1 and not _literal_kind_matches(tail_line_toks[0].kind, tail_line_toks[0].text, item.ret_ty):
                diags.append(Diagnostic("E0301", f"return type mismatch: expected `{item.ret_ty}`, found `{tail_line_toks[0].text}`", tail_line_toks[0].line, tail_line_toks[0].col))
            else:
                inferred_t = _infer_single_tok_or_expr_ty(tail_line_toks, local_tys, all_items)
                if inferred_t and not _scalar_types_compatible(inferred_t, item.ret_ty):
                    diags.append(Diagnostic("E0301", f"return type mismatch: expected `{item.ret_ty}`, found `{inferred_t}`", tail_line_toks[0].line, tail_line_toks[0].col))

    # Check @linear params/locals consumed on return
    for lname in sorted(linear_locals):
        if lname not in consumed_linear:
            diags.append(Diagnostic("E_LINEAR_UNCONSUMED", f"linear value `{lname}` not consumed", item.line, item.col))

    return diags


def check_source(source: str) -> CheckResult:
    tokens, lex_diags = lex(source)
    diags = list(lex_diags)
    diags.extend(_check_balanced_delims(tokens))
    mod = parse(tokens)
    diags.extend(mod.diagnostics)

    structs: dict[str, AstItem] = {}
    all_items: dict[str, AstItem] = {}
    for it in mod.items:
        if it.kind == "struct":
            structs[it.name] = it
        if it.name:
            all_items[it.name] = it

    net_methods = _load_net_methods()
    fn_effects = _compute_transitive_effects(all_items)
    for it in mod.items:
        if it.kind in ("fn", "test"):
            diags.extend(_check_body_semantics(it, structs, net_methods, all_items, fn_effects))

    return CheckResult(accepted=(len(diags) == 0), diagnostics=diags)
