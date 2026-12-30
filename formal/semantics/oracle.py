"""Independent arithmetic oracle for randomly generated pure expressions.

This is deliberately separate from core_interp.py: it has no heap, no views,
no environment mutation and no trap machinery beyond returning an outcome.
Structured move/view/loan/effect/task programs compute their expected answer
by construction in generate.py.
"""

from __future__ import annotations

from core_ast import BinOp, BoolLit, If, INT_MAX, INT_MIN, IntLit, Var

class OracleTrap(Exception):
    def __init__(self, kind: str):
        super().__init__(kind)
        self.kind = kind


def checked(v: int) -> int:
    if v < INT_MIN or v > INT_MAX:
        raise OracleTrap("Overflow")
    return v


def pure_eval(e, env: dict[str, int]):
    if isinstance(e, IntLit):
        return e.value
    if isinstance(e, BoolLit):
        return e.value
    if isinstance(e, Var):
        if e.name not in env:
            raise ValueError(f"oracle: unbound {e.name}")
        return env[e.name]
    if isinstance(e, If):
        c = pure_eval(e.cond, env)
        if not isinstance(c, bool):
            raise ValueError("oracle: if condition not Bool")
        return pure_eval(e.then if c else e.els, env)
    if isinstance(e, BinOp):
        a = pure_eval(e.left, env)
        b = pure_eval(e.right, env)
        if e.op == "add":
            return checked(a + b)
        if e.op == "sub":
            return checked(a - b)
        if e.op == "mul":
            return checked(a * b)
        if e.op == "div":
            if b == 0:
                raise OracleTrap("DivByZero")
            if a == INT_MIN and b == -1:
                raise OracleTrap("Overflow")
            q = abs(a) // abs(b)
            if (a < 0) != (b < 0):
                q = -q
            return checked(q)
        if e.op == "eq":
            return a == b
        if e.op == "lt":
            return a < b
        if e.op == "le":
            return a <= b
    raise ValueError(f"oracle: unsupported expression {type(e).__name__}")
