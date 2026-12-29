"""Translate Core Slime programs into concrete Slime programs.

The translator is a direct, structural printer.  It never imports compiler
crates or calls compiler internals; the generated source is checked and run
by the ordinary Slime CLI in the differential runner.
"""

from __future__ import annotations

import argparse
from dataclasses import replace
import json
import sys

from core_ast import (
    Assert,
    BinOp,
    BoolLit,
    BufNew,
    Call,
    Clear,
    Clock,
    Do,
    Expr,
    Func,
    Get,
    If,
    IntLit,
    Len,
    Let,
    MView,
    Move,
    Program,
    Push,
    Set,
    Tasks,
    Var,
    View,
    parse_file,
)


def slime_type(ty: str) -> str:
    return {
        "Int": "i32",
        "Bool": "bool",
        "Unit": "()",
        "Buf": "Vec<i32>",
        "View": "[i32]",
        "MView": "[i32]",
    }[ty]


class Emitter:
    def __init__(
        self,
        emit_helpers: bool = True,
        probe_name: str = "probe",
        probe_export: bool = True,
        wrap_clock: bool = True,
    ):
        self.emit_helpers = emit_helpers
        self.probe_name = probe_name
        self.probe_export = probe_export
        self.wrap_clock = wrap_clock
        self.need_idx = False
        self.need_clock = False
        self.sigs = {}
        self.call_types = {}
        self.var_types = {}
        self.capture_aliases: list[dict[int, str]] = []

    def scan(self, program: Program):
        def walk(e):
            if isinstance(e, Clock):
                self.need_clock = True
            elif isinstance(e, (Get, Set)):
                self.need_idx = True
                walk(e.target)
                if isinstance(e, Get):
                    walk(e.index)
                else:
                    walk(e.index)
                    walk(e.value)
            elif isinstance(e, Do):
                for x in e.exprs:
                    walk(x)
            elif isinstance(e, Let):
                walk(e.init)
                walk(e.body)
            elif isinstance(e, If):
                walk(e.cond)
                walk(e.then)
                walk(e.els)
            elif isinstance(e, Assert):
                walk(e.cond)
            elif isinstance(e, BinOp):
                walk(e.left)
                walk(e.right)
            elif isinstance(e, Len):
                walk(e.target)
            elif isinstance(e, Push):
                walk(e.target)
                walk(e.value)
            elif isinstance(e, Clear):
                walk(e.target)
            elif isinstance(e, (View, MView, Move)):
                walk(e.target)
            elif isinstance(e, Call):
                for a in e.args:
                    walk(a)
            elif isinstance(e, Tasks):
                for sp in e.spawns:
                    walk(sp.body)

        for f in program.funcs:
            walk(f.body)
            if f.uses and "Clock" in f.uses:
                self.need_clock = True

    def indent(self, text: str, spaces: int) -> str:
        pad = " " * spaces
        return "\n".join(pad + line if line else line for line in text.splitlines())

    def helper_chunks(self) -> list[str]:
        chunks = []
        if self.need_clock:
            chunks.append(
                "fn __core_clock_tick() -> i32 uses { Clock } {\n"
                "    if Clock.delta_secs() == 0.25f32 { 7i32 } else { 0i32 }\n"
                "}"
            )
        if self.need_idx:
            chunks.append(
                "fn __core_idx(n: usize, i: i32) -> usize {\n"
                "    if i < 0i32 || i >= n.to_i32() {\n"
                "        let small = [0i32]\n"
                "        let out = n + 1usize\n"
                "        return small[out].to_usize()\n"
                "    }\n"
                "    i.to_usize()\n"
                "}"
            )
        return chunks

    def function_chunks(self, program: Program) -> list[str]:
        self.scan(program)
        return [self.emit_func(f) for f in program.funcs]

    def translate(self, program: Program) -> str:
        self.scan(program)
        chunks = []
        if self.emit_helpers:
            chunks.extend(self.helper_chunks())
        for f in program.funcs:
            chunks.append(self.emit_func(f))
        return "\n\n".join(chunks) + "\n"

    def emit_func(self, f: Func) -> str:
        if f.name == "probe":
            params = ""
            if self.probe_export:
                header = f'@export("{self.probe_name}")\npub fn {self.probe_name}() -> i32'
            else:
                header = f"fn {self.probe_name}() -> i32"
            attrs = ""
        else:
            params = []
            for p in f.params:
                prefix = ""
                if p.mode == "mut":
                    prefix = "mut "
                elif p.mode == "take":
                    prefix = "take "
                pty = slime_type(p.ty)
                if p.mode == "read" and p.ty == "Buf":
                    # Read-only Buf parameters become slice views so a child
                    # task can pass a parent view without capturing a Vec.
                    pty = "[i32]"
                params.append(f"{prefix}{p.name}: {pty}")
            params_s = ", ".join(params)
            # A Core function with an explicit uses clause (including the
            # empty row) is emitted pub so Slime enforces the same declared
            # boundary rule with E0315 instead of silently inferring.
            pub = "pub " if (f.public or f.uses is not None) else ""
            ret = slime_type(f.ret)
            header = f"{pub}fn {f.name}({params_s}) -> {ret}"
            if f.ret == "View" and f.from_param:
                header += f" from {f.from_param}"
            if f.uses is not None:
                if f.uses:
                    header += " uses { " + ", ".join(f.uses) + " }"
                else:
                    header += " uses { }"
            attrs = ""
        if f.name == "probe" and f.uses is not None:
            # Check the real entry body against its explicit declaration
            # before installing the fixed provider at the export boundary.
            inner = f"__core_body_{self.probe_name}"
            while inner in self.sigs:
                inner += "_"
            attrs = self.emit_func(replace(f, name=inner)) + "\n\n"
            body = f"    {inner}()"
        else:
            body = self.emit_expr(f.body, 4)
        if f.name == "probe" and self.need_clock and self.wrap_clock:
            body = (
                "    with { Clock.Fixed(0.25f32) } {\n"
                + self.indent(body, 4)
                + "\n    }"
            )
        return f"{attrs}{header} {{\n{body}\n}}"

    def contains_clock(self, e: Expr) -> bool:
        found = [False]

        def walk(x):
            if found[0]:
                return
            if isinstance(x, Clock):
                found[0] = True
            elif isinstance(x, Do):
                for a in x.exprs:
                    walk(a)
            elif isinstance(x, Let):
                walk(x.init)
                walk(x.body)
            elif isinstance(x, If):
                walk(x.cond)
                walk(x.then)
                walk(x.els)
            elif isinstance(x, Assert):
                walk(x.cond)
            elif isinstance(x, BinOp):
                walk(x.left)
                walk(x.right)
            elif isinstance(x, Len):
                walk(x.target)
            elif isinstance(x, Get):
                walk(x.target)
                walk(x.index)
            elif isinstance(x, Set):
                walk(x.target)
                walk(x.index)
                walk(x.value)
            elif isinstance(x, Push):
                walk(x.target)
                walk(x.value)
            elif isinstance(x, Clear):
                walk(x.target)
            elif isinstance(x, (View, MView, Move)):
                walk(x.target)
            elif isinstance(x, Call):
                for a in x.args:
                    walk(a)
            elif isinstance(x, Tasks):
                for sp in x.spawns:
                    walk(sp.body)

        walk(e)
        return found[0]

    def _alias_name(self, node: Expr) -> str | None:
        if isinstance(node, Var) and node.binding is not None:
            bid = node.binding.bid
            for mapping in reversed(self.capture_aliases):
                if bid in mapping:
                    return mapping[bid]
        return None

    def _is_slice_var(self, node: Expr) -> bool:
        if not isinstance(node, Var):
            return False
        if self._alias_name(node) is not None:
            return True
        b = node.binding
        if b is None:
            return False
        return b.ty in ("View", "MView") or (b.ty == "Buf" and b.mode == "read")

    def _collect_task_captures(self, tasks: Tasks):
        """Outer Buf bindings read (never moved or mutated) inside spawns."""
        candidates: dict[int, object] = {}
        unsafe: set[int] = set()
        active: set[int] = set()
        for mapping in self.capture_aliases:
            active.update(mapping.keys())

        def note(node: Expr, safe: bool):
            if not isinstance(node, Var):
                return
            b = node.binding
            if b is None or b.ty != "Buf":
                return
            if b.def_nid >= tasks.nid:
                return  # declared inside this tasks expression
            if b.bid in active:
                return  # already substituted by an outer tasks scope
            if safe:
                candidates.setdefault(b.bid, b)
            else:
                unsafe.add(b.bid)

        def walk(e: Expr, safe: bool = True):
            if isinstance(e, Var):
                note(e, safe)
            elif isinstance(e, Do):
                for x in e.exprs:
                    walk(x, True)
            elif isinstance(e, Let):
                walk(e.init, safe)
                walk(e.body, safe)
            elif isinstance(e, If):
                walk(e.cond, True)
                walk(e.then, safe)
                walk(e.els, safe)
            elif isinstance(e, Assert):
                walk(e.cond, True)
            elif isinstance(e, BinOp):
                walk(e.left, True)
                walk(e.right, True)
            elif isinstance(e, Len):
                walk(e.target, True)
            elif isinstance(e, Get):
                walk(e.target, True)
                walk(e.index, True)
            elif isinstance(e, Set):
                walk(e.target, False)
                walk(e.index, True)
                walk(e.value, True)
            elif isinstance(e, Push):
                walk(e.target, False)
                walk(e.value, True)
            elif isinstance(e, Clear):
                walk(e.target, False)
            elif isinstance(e, View):
                walk(e.target, True)
            elif isinstance(e, MView):
                walk(e.target, False)
            elif isinstance(e, Move):
                walk(e.target, False)
            elif isinstance(e, Call):
                sig = self.sigs.get(e.name)
                for idx, arg in enumerate(e.args):
                    param_mode = (
                        sig.params[idx].mode
                        if sig is not None and idx < len(sig.params)
                        else "mut"
                    )
                    walk(arg, param_mode == "read")
            elif isinstance(e, Tasks):
                for sp in e.spawns:
                    walk(sp.body, True)

        for sp in tasks.spawns:
            walk(sp.body, True)
        return [b for bid, b in candidates.items() if bid not in unsafe]

    # Expressions return Slime code; blocks include their own braces and the
    # first line is at the caller's requested indentation.
    def emit_expr(self, e: Expr, indent: int) -> str:
        pad = " " * indent
        if isinstance(e, IntLit):
            return f"{pad}{e.value}i32"
        if isinstance(e, BoolLit):
            return f"{pad}{'true' if e.value else 'false'}"
        if isinstance(e, Var):
            alias = self._alias_name(e)
            return f"{pad}{alias if alias is not None else e.name}"
        if isinstance(e, Do):
            return self.emit_do(e, indent)
        if isinstance(e, Let):
            return self.emit_let(e, indent)
        if isinstance(e, If):
            cond = self.emit_expr(e.cond, 0)
            then = self.emit_expr(e.then, indent + 4)
            els = self.emit_expr(e.els, indent + 4)
            return (
                f"{pad}if {cond} {{\n{then}\n{pad}}} else {{\n{els}\n{pad}}}"
            )
        if isinstance(e, Assert):
            return self.emit_action_block(
                f"assert {self.emit_expr(e.cond, 0)}", indent
            )
        if isinstance(e, BinOp):
            op = {"add": "+", "sub": "-", "mul": "*", "div": "/", "eq": "==", "lt": "<", "le": "<="}[e.op]
            left = self.emit_expr(e.left, 0)
            right = self.emit_expr(e.right, 0)
            return f"{pad}({left} {op} {right})"
        if isinstance(e, BufNew):
            return f"{pad}Vec.new()"
        if isinstance(e, Len):
            t = self.emit_expr(e.target, 0)
            return f"{pad}{t}.len().to_i32()"
        if isinstance(e, Get):
            if not isinstance(e.target, Var):
                raise ValueError("Get target must be a variable")
            t = self.emit_expr(e.target, 0)
            idx = self.emit_expr(e.index, 0)
            return f"{pad}{t}[__core_idx({t}.len(), {idx})]"
        if isinstance(e, Set):
            return self.emit_action_block(self.emit_set_line(e, 0).strip(), indent)
        if isinstance(e, Push):
            return self.emit_action_block(self.emit_push(e), indent)
        if isinstance(e, Clear):
            target = self.emit_expr(e.target, 0)
            return self.emit_action_block(f"{target}.clear()", indent)
        if isinstance(e, View):
            target = self.emit_expr(e.target, 0)
            if self._is_slice_var(e.target):
                return f"{pad}{target}"
            return f"{pad}{target}.as_slice()"
        if isinstance(e, MView):
            return f"{pad}{self.emit_expr(e.target, 0)}.as_mut_slice()"
        if isinstance(e, Move):
            return f"{pad}{self.emit_expr(e.target, 0)}"
        if isinstance(e, Call):
            return f"{pad}{self.emit_call(e, indent)}"
        if isinstance(e, Clock):
            return f"{pad}__core_clock_tick()"
        if isinstance(e, Tasks):
            return self.emit_tasks(e, indent)
        raise TypeError(type(e))

    def emit_action_block(self, action: str, indent: int) -> str:
        pad = " " * indent
        inner = self.indent(action, 4)
        return f"{pad}{{\n{inner}\n{pad}    ()\n{pad}}}"

    def emit_action_stmt(self, action: str, indent: int) -> str:
        return self.indent(action, indent)

    def emit_push(self, e: Push) -> str:
        target = self.emit_expr(e.target, 0)
        value = self.emit_expr(e.value, 0)
        if isinstance(e.value, IntLit):
            return f"{target}.push({value})"
        # Core finishes reading the argument before mutating the owner.
        # The receiver's exclusive loan in Slime starts at the call site.
        tmp = "__core_push_arg" if target != "__core_push_arg" else "__core_push_arg2"
        return f"{{\n    let {tmp} = {value}\n    {target}.push({tmp})\n}}"

    def emit_set_line(self, e: Set, indent: int) -> str:
        if not isinstance(e.target, Var):
            raise ValueError("Set target must be a variable")
        t = self.emit_expr(e.target, 0)
        idx = self.emit_expr(e.index, 0)
        val = self.emit_expr(e.value, 0)
        return f"{' ' * indent}{t}[__core_idx({t}.len(), {idx})] = {val}"

    def emit_do(self, e: Do, indent: int) -> str:
        if len(e.exprs) == 1:
            return self.emit_expr(e.exprs[0], indent)
        pad = " " * indent
        lines = []
        for idx, x in enumerate(e.exprs):
            last = idx == len(e.exprs) - 1
            if last:
                lines.append(self.emit_expr(x, indent + 4))
            elif isinstance(x, Push):
                lines.append(self.emit_action_stmt(self.emit_push(x), indent + 4))
            elif isinstance(x, Set):
                lines.append(self.emit_set_line(x, indent + 4))
            elif isinstance(x, Clear):
                target = self.emit_expr(x.target, 0)
                lines.append(f"{' ' * (indent + 4)}{target}.clear()")
            elif isinstance(x, Assert):
                lines.append(
                    f"{' ' * (indent + 4)}assert {self.emit_expr(x.cond, 0)}"
                )
            else:
                expr = self.emit_expr(x, indent + 4)
                lines.append(f"{' ' * (indent + 4)}let _ = {expr.lstrip()}")
        return f"{pad}{{\n" + "\n".join(lines) + f"\n{pad}}}"

    def emit_let(self, e: Let, indent: int) -> str:
        pad = " " * indent
        init = self.emit_expr(e.init, 0)
        # Infer the Slime annotation from the Core initializer shape; the
        # source-level expression carries enough information for this small
        # core.
        ty = self.infer_slime_type(e.init, e)
        mut = "mut " if e.mutable else ""
        decl = f"{mut}{e.name}: {ty}" if ty else f"{mut}{e.name}"
        body = self.emit_expr(e.body, indent + 4)
        return (
            f"{pad}{{\n"
            f"{' ' * (indent + 4)}let {decl} = {init}\n"
            f"{body}\n"
            f"{pad}}}"
        )

    def infer_slime_type(self, init: Expr, let: Let) -> str:
        # The checker has already fixed types; for locals we look at the
        # initializer's obvious type.  Type-annotating everything keeps the
        # translation independent of inference details in the compiler.
        if isinstance(init, IntLit):
            return "i32"
        if isinstance(init, BoolLit):
            return "bool"
        if isinstance(init, BufNew):
            return "Vec<i32>"
        if isinstance(init, (View, MView)):
            return "[i32]"
        if isinstance(init, Move):
            return "Vec<i32>"
        if isinstance(init, BinOp):
            return "bool" if init.op in ("eq", "lt", "le") else "i32"
        if isinstance(init, Len):
            return "i32"
        if isinstance(init, Get):
            return "i32"
        if isinstance(init, Clock):
            return "i32"
        if isinstance(init, Assert) or isinstance(init, Push) or isinstance(init, Set) or isinstance(init, Clear):
            return "()"
        if isinstance(init, If):
            return self.infer_slime_type(init.then, let)
        if isinstance(init, Do):
            return self.infer_slime_type(init.exprs[-1], let)
        if isinstance(init, Call):
            # Calls are annotated by a small side table filled after the type
            # checker runs; see annotate().  Fallback i32 keeps plain probes.
            return self.call_types.get(id(init), "i32")
        if isinstance(init, Var):
            return self.var_types.get(id(init), "i32")
        if isinstance(init, Let):
            return self.infer_slime_type(init.body, let)
        if isinstance(init, Tasks):
            return "i32"
        return "i32"

    def emit_call(self, e: Call, indent: int = 0) -> str:
        # Parameter modes are looked up in the signature table attached by
        # annotate().
        sig = self.sigs.get(e.name)
        parts = []
        if sig is None:
            for a in e.args:
                parts.append(self.emit_expr(a, 0))
        else:
            for param, arg in zip(sig.params, e.args):
                if param.mode == "read":
                    parts.append(self.emit_expr(arg, 0))
                elif param.mode == "mut":
                    parts.append("mut " + self.emit_expr(arg, 0))
                elif param.mode == "take":
                    if isinstance(arg, Move):
                        parts.append("take " + self.emit_expr(arg.target, 0))
                    else:
                        parts.append(self.emit_expr(arg, 0))
        return f"{e.name}({', '.join(parts)})"

    def emit_tasks(self, e: Tasks, indent: int) -> str:
        pad = " " * indent
        n = len(e.spawns)
        if n == 0:
            return f"{pad}{{\n{' ' * (indent + 4)}0i32\n{pad}}}"
        captures = self._collect_task_captures(e)
        alias_map: dict[int, str] = {}
        inner = [f"let __core_ch: Chan<i32> = Chan.bounded({n}usize)"]
        for b in captures:
            alias = f"__core_cap_{e.nid}_{b.bid}"
            alias_map[b.bid] = alias
            inner.append(f"let {alias}: [i32] = {b.name}.as_slice()")
        head = "tasks {"
        if e.limit is not None:
            head = f"tasks(max: {e.limit}u32) {{"
        inner.append(head)
        self.capture_aliases.append(alias_map)
        try:
            for sp in e.spawns:
                body = self.emit_expr(sp.body, 0)
                inner.append(
                    "    spawn {\n"
                    f"        let __core_v = {body.lstrip()}\n"
                    "        let _ = __core_ch.send(__core_v)\n"
                    "    }"
                )
        finally:
            self.capture_aliases.pop()
        inner.append("}")
        inner.append("__core_ch.close()")
        for i in range(n):
            inner.append(
                f"let __core_r{i} = match __core_ch.recv() {{ Some(__core_x) => __core_x, None => 0i32 }}"
            )
        total = "__core_r0"
        for i in range(1, n):
            total = f"({total} + __core_r{i})"
        inner.append(total)
        body = "\n".join(inner)
        return f"{pad}{{\n{self.indent(body, 4)}\n{pad}}}"


def _signed64(x: int) -> int:
    x &= (1 << 64) - 1
    return x - (1 << 64) if x >= (1 << 63) else x


def batch_digest(values: list[int]) -> int:
    """Expected probe result for translate_batch, using 64-bit FNV mixing."""
    h = 1469598103934665603
    for value in values:
        v = value & 0xFFFFFFFF
        if v >= (1 << 31):
            v -= 1 << 32
        h = _signed64(h * 1099511628211 + v)
    return h & 0x7FFFFFFF


def translate_batch(programs: list[Program], expected: list[int] | None = None) -> str:
    """Translate many programs into one Slime module with an exact result probe.

    Helper function names in generated programs already carry their seed, so
    only the entry functions need renaming to __core_case_N.
    """
    if expected is not None:
        if len(expected) != len(programs) or not programs:
            raise ValueError("provide one expected value per program")
        if any(type(value) is not int or not -(2**31) <= value < 2**31 for value in expected):
            raise ValueError("expected values must be i32")
    need_clock = False
    need_idx = False
    chunks: list[str] = []
    names: set[str] = set()
    for i, program in enumerate(programs):
        em = Emitter(
            emit_helpers=False,
            probe_name=f"__core_case_{i}",
            probe_export=False,
            wrap_clock=True,
        )
        prepare_emitter(program, em)
        em.scan(program)
        need_clock = need_clock or em.need_clock
        need_idx = need_idx or em.need_idx
        for f in program.funcs:
            origin = f.name
            if origin != "probe":
                if origin in names:
                    raise ValueError(f"duplicate helper name in batch: {origin}")
                names.add(origin)
            chunks.append(em.emit_func(f))
    prelude: list[str] = []
    dummy = Emitter(emit_helpers=False)
    dummy.need_clock = need_clock
    dummy.need_idx = need_idx
    prelude.extend(dummy.helper_chunks())
    if expected is not None:
        # OR cannot cancel a differing bit. Keep the sign bit and check every
        # case in order, without the control flow cost of one branch per case.
        body = ['@export("probe")', "pub fn probe() -> i32 {", "    let mut diff = 0i32"]
        for i, value in enumerate(expected):
            body.append(f"    diff = diff | (__core_case_{i}() ^ ({value}i32))")
        body.extend(["    diff", "}"])
        return "\n\n".join(prelude + chunks + ["\n".join(body)]) + "\n"
    body_lines = [
        "@export(\"probe\")",
        "pub fn probe() -> i32 {",
        "    let mut h: i64 = 1469598103934665603i64",
    ]
    for i in range(len(programs)):
        body_lines.append(
            f"    h = h.wrapping_mul(1099511628211i64).wrapping_add(__core_case_{i}().to_i64())"
        )
    body_lines.append("    (h & 2147483647i64).to_i32()")
    body_lines.append("}")
    return "\n\n".join(prelude + chunks + ["\n".join(body_lines)]) + "\n"


def prepare_emitter(program: Program, emitter: Emitter, checker=None) -> None:
    # Build type information using the Core checker's resolved bindings.
    # The checker mutates AST nodes (Var.binding) and Binding.ty, which is the
    # most reliable source for let annotations.
    if checker is None:
        from core_check import Checker

        checker = Checker(program)
        checker.check()
    emitter.sigs = {
        f.name: type("S", (), {"params": f.params, "ret": f.ret})()
        for f in program.funcs
    }
    emitter.call_types = {}
    emitter.var_types = {}

    # Index the checker's binding objects by node id: Var.binding is set on
    # the AST itself during checking.
    def annotate(e: Expr, let_types: dict[int, str]):
        if isinstance(e, Var) and e.binding is not None:
            emitter.var_types[id(e)] = slime_type(e.binding.ty)
        elif isinstance(e, Call):
            sig = emitter.sigs.get(e.name)
            if sig is not None:
                emitter.call_types[id(e)] = slime_type(sig.ret)
            for a in e.args:
                annotate(a, let_types)
        elif isinstance(e, Do):
            for x in e.exprs:
                annotate(x, let_types)
        elif isinstance(e, Let):
            init_ty = expr_type(e.init)
            let_types[id(e)] = slime_type(init_ty) if init_ty else "i32"
            annotate(e.init, let_types)
            annotate(e.body, let_types)
        elif isinstance(e, If):
            annotate(e.cond, let_types)
            annotate(e.then, let_types)
            annotate(e.els, let_types)
        elif isinstance(e, Assert):
            annotate(e.cond, let_types)
        elif isinstance(e, BinOp):
            annotate(e.left, let_types)
            annotate(e.right, let_types)
        elif isinstance(e, Len):
            annotate(e.target, let_types)
        elif isinstance(e, Get):
            annotate(e.target, let_types)
            annotate(e.index, let_types)
        elif isinstance(e, Set):
            for x in (e.target, e.index, e.value):
                annotate(x, let_types)
        elif isinstance(e, Push):
            annotate(e.target, let_types)
            annotate(e.value, let_types)
        elif isinstance(e, Clear):
            annotate(e.target, let_types)
        elif isinstance(e, (View, MView, Move)):
            annotate(e.target, let_types)
        elif isinstance(e, Tasks):
            for sp in e.spawns:
                annotate(sp.body, let_types)

    def expr_type(e: Expr):
        if isinstance(e, IntLit):
            return "Int"
        if isinstance(e, BoolLit):
            return "Bool"
        if isinstance(e, Var):
            return e.binding.ty if e.binding is not None else None
        if isinstance(e, View):
            return "View"
        if isinstance(e, MView):
            return "MView"
        if isinstance(e, Move):
            return "Buf"
        if isinstance(e, BufNew):
            return "Buf"
        if isinstance(e, Call):
            sig = emitter.sigs.get(e.name)
            return sig.ret if sig is not None else None
        if isinstance(e, BinOp):
            return "Bool" if e.op in ("eq", "lt", "le") else "Int"
        if isinstance(e, Len):
            return "Int"
        if isinstance(e, Get):
            return "Int"
        if isinstance(e, Clock):
            return "Int"
        if isinstance(e, Tasks):
            return "Int"
        if isinstance(e, If):
            return expr_type(e.then)
        if isinstance(e, Do):
            return expr_type(e.exprs[-1]) if e.exprs else "Unit"
        if isinstance(e, Let):
            return expr_type(e.body)
        if isinstance(e, (Push, Set, Clear, Assert)):
            return "Unit"
        return None

    let_types: dict[int, str] = {}
    for f in program.funcs:
        annotate(f.body, let_types)

    # Monkey-patch emitter's let annotation lookup cleanly.
    orig_infer = emitter.infer_slime_type

    def infer(init: Expr, let: Let):
        if isinstance(init, MView):
            return None
        if id(let) in let_types:
            return let_types[id(let)]
        return orig_infer(init, let)

    emitter.infer_slime_type = infer  # type: ignore[assignment]


def translate(program: Program, checker=None) -> str:
    emitter = Emitter()
    prepare_emitter(program, emitter, checker)
    return emitter.translate(program)


def translate_file(path: str) -> str:
    return translate(parse_file(path))


def main(argv=None):
    parser = argparse.ArgumentParser(description="Translate Core Slime to Slime")
    parser.add_argument("file")
    parser.add_argument("-o", "--out")
    parser.add_argument("--check-only", action="store_true")
    args = parser.parse_args(argv)
    from core_check import check_program

    prog = parse_file(args.file)
    diags = check_program(prog)
    errors = [d for d in diags if d.code.startswith("C")]
    if args.check_only:
        print(json.dumps([d.as_dict() for d in errors], indent=2))
        return 1 if errors else 0
    if errors:
        for d in errors:
            print(f"{d.code} {d.func}: {d.message}", file=sys.stderr)
        return 1
    src = translate(prog)
    if args.out:
        with open(args.out, "w", encoding="utf-8") as fh:
            fh.write(src)
    else:
        sys.stdout.write(src)
    return 0


if __name__ == "__main__":
    sys.exit(main())
