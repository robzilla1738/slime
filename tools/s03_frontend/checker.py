"""Clean-room static semantic checker for Core Slime (Y11 / draft S03).

Reads ONLY docs/spec rules and contracts/v007_ops.toml (NEVER conformance/table.toml).
"""

from __future__ import annotations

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


@lru_cache(maxsize=1)
def _load_net_methods() -> frozenset[str]:
    cfg = ROOT / "contracts" / "v007_ops.toml"
    if not cfg.exists():
        return frozenset()
    data = tomllib.loads(cfg.read_text(encoding="utf-8"))
    methods: set[str] = set()
    for section in ("builtins", "ops"):
        tbl = data.get(section, {})
        if isinstance(tbl, dict):
            for key in tbl:
                for prefix in ("Net.", "builtin.Net."):
                    if key.startswith(prefix):
                        methods.add(key[len(prefix):].split(".")[0])
    return frozenset(methods)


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
    mut_borrowed: set[str] = set()
    non_copy_locals: set[str] = set()
    view_loans: dict[str, list[str]] = {}  # loan_var -> list of parent paths (e.g. ["stock", "stock.product"])
    int_lit_vals: dict[str, int] = {}

    for pname, pty, pmut in item.params:
        if not pmut and pname != "self":
            immutable_locals.add(pname)
        base_ty = pty.split("<")[0].strip()
        if base_ty in structs and structs[base_ty].is_linear:
            linear_locals.add(pname)
        if base_ty in structs and not structs[base_ty].is_copy:
            non_copy_locals.add(pname)
        if base_ty in ("Vec", "String", "Map", "Set", "Box", "Channel"):
            non_copy_locals.add(pname)

    # Track GPU binding aliases & divergent barriers
    if_depth = 0
    brace_stack: list[str] = []
    with_provided: set[str] = set()

    def _is_effect_allowed(eff: str, is_console_free: bool) -> bool:
        if eff in item.uses or eff in with_provided:
            return True
        if is_console_free and not item.has_uses:
            return True
        return False

    i = 0
    while i < n:
        t = toks[i]

        # Track conditional depth for GPU divergent barrier & early-return linear checks
        if t.kind == "KW" and t.text == "if":
            brace_stack.append("if")
        elif t.kind == "KW" and t.text == "with" and i + 1 < n and toks[i + 1].text == "{":
            j = i + 2
            while j < n and toks[j].text != "}":
                if toks[j].kind == "IDENT" and toks[j].text in EFFECT_NAMES:
                    with_provided.add(toks[j].text)
                j += 1
            brace_stack.append("with_hdr")
        elif t.kind == "OP" and t.text == "{":
            if brace_stack and brace_stack[-1] == "if":
                if_depth += 1
                brace_stack[-1] = "if_body"
            elif brace_stack and brace_stack[-1] == "with_hdr":
                brace_stack[-1] = "with_spec"
            elif brace_stack and brace_stack[-1] == "with_spec_done":
                brace_stack[-1] = "with_body"
            else:
                brace_stack.append("{")
        elif t.kind == "OP" and t.text == "}":
            if brace_stack:
                top = brace_stack.pop()
                if top == "if_body":
                    if_depth = max(0, if_depth - 1)
                elif top == "with_spec":
                    brace_stack.append("with_spec_done")
                elif top == "with_body":
                    with_provided.clear()

        # @no_alloc check for heap allocations
        if item.is_no_alloc and t.kind == "IDENT" and t.text in ALLOC_CALLS:
            if i + 1 < n and toks[i + 1].kind == "OP" and toks[i + 1].text == ".":
                diags.append(Diagnostic("E_ALLOC_IN_NO_ALLOC", f"allocation `{t.text}` inside `@no_alloc`", t.line, t.col))

        # GPU divergent barrier
        if item.is_gpu and t.kind == "IDENT" and t.text in ("barrier", "workgroup_barrier", "storage_barrier"):
            if i + 1 < n and toks[i + 1].text == "(" and if_depth > 0:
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

        # Direct effect checks inside pub fn
        if item.kind == "fn" and item.is_pub and t.kind == "IDENT" and t.text in EFFECT_CALLS:
            if i == 0 or toks[i - 1].text != ".":
                eff = EFFECT_CALLS[t.text]
                is_free = t.text in ("print", "println", "eprintln", "dbg")
                is_call = i + 1 < n and toks[i + 1].text == ("(" if is_free else ".")
                if is_call and not _is_effect_allowed(eff, is_free):
                    diags.append(Diagnostic("E0315", f"effect `{eff}` not declared in `uses`", t.line, t.col))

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
                        if after_rhs != ".":
                            moved_locals[rhs.text] = rhs.line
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
        if t.kind == "IDENT" and t.text in moved_locals and (i == 0 or toks[i - 1].text not in ("let", "mut", ".")):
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
