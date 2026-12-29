"""Core Slime program generator with independent expected outcomes.

Programs are typed Core Slime ASTs covering arithmetic, moves, views, loans,
effects, traps, tasks and combined forms.  Value programs record their
expected integer by construction; pure expressions are evaluated by
oracle.py, which shares no code with the interpreter.  A second mode plants
one ownership, effect or task error and records the expected rejection
families for Core Slime and for the real Slime checker.
"""

from __future__ import annotations

import argparse
import json
import random
import sys
from dataclasses import dataclass
from typing import Any, Optional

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
    Param,
    Program,
    Push,
    Set,
    Spawn,
    Tasks,
    Var,
    View,
    assign_nids,
    render_program,
)
from oracle import OracleTrap, pure_eval

INT_MAX = 2 ** 31 - 1
INT_MIN = -(2 ** 31)


@dataclass
class Generated:
    seed: int
    family: str
    tags: tuple[str, ...]
    program: Program
    expected: dict[str, Any]
    description: str = ""


def lit(v: int) -> IntLit:
    return IntLit(v)


def b(v: bool) -> BoolLit:
    return BoolLit(v)


def var(n: str) -> Var:
    return Var(n)


def add(a: Expr, c: Expr) -> BinOp:
    return BinOp("add", a, c)


def sub(a: Expr, c: Expr) -> BinOp:
    return BinOp("sub", a, c)


def mul(a: Expr, c: Expr) -> BinOp:
    return BinOp("mul", a, c)


def div(a: Expr, c: Expr) -> BinOp:
    return BinOp("div", a, c)


def eq(a: Expr, c: Expr) -> BinOp:
    return BinOp("eq", a, c)


def lt(a: Expr, c: Expr) -> BinOp:
    return BinOp("lt", a, c)


def le(a: Expr, c: Expr) -> BinOp:
    return BinOp("le", a, c)


def if_(c: Expr, t: Expr, e: Expr) -> If:
    return If(c, t, e)


def call(name: str, *args: Expr) -> Call:
    return Call(name, list(args))


def len_(e: Expr) -> Len:
    return Len(e)


def get(e: Expr, i: int) -> Get:
    return Get(e, IntLit(i))


def push(e: Expr, v: int) -> Push:
    return Push(e, IntLit(v))


def set_(e: Expr, i: int, v: int) -> Set:
    return Set(e, IntLit(i), IntLit(v))


def clock() -> Clock:
    return Clock()


def mk_probe(body: Expr, helpers: list[Func] | None = None, public_probe: bool = False) -> Program:
    funcs = list(helpers or [])
    funcs.append(Func("probe", [], "Int", body, None, public_probe, None))
    prog = Program(funcs)
    assign_nids(prog)
    return prog


def wrap_unique(g: Generated, seed: int) -> Generated:
    """Tag every seed for traceability without changing the probe result.

    The original probe body runs first in the zero-add expression and keeps
    its exact trap order.
    """
    if not (0 <= seed <= INT_MAX):
        raise ValueError(f"generator seed out of i32 range: {seed}")
    program = g.program
    probe = next((f for f in program.funcs if f.name == "probe"), None)
    if probe is None:
        raise ValueError("generated program has no probe")
    zero = BinOp("sub", Var("__core_seed"), Var("__core_seed"))
    wrapped = BinOp("add", probe.body, zero)
    probe.body = Let("__core_seed", False, IntLit(seed), wrapped)
    assign_nids(program)
    return g


def canonical_source(g: Generated) -> str:
    """Render the generated program without its trace-only seed wrapper."""
    probe = next((f for f in g.program.funcs if f.name == "probe"), None)
    if probe is None:
        raise ValueError("generated program has no probe")
    wrapper = probe.body
    if not (isinstance(wrapper, Let) and wrapper.name == "__core_seed"
            and not wrapper.mutable and isinstance(wrapper.init, IntLit)
            and wrapper.init.value == g.seed and isinstance(wrapper.body, BinOp)
            and wrapper.body.op == "add"):
        raise ValueError("generated program has no expected seed wrapper")
    zero = wrapper.body.right
    if not (isinstance(zero, BinOp) and zero.op == "sub"
            and isinstance(zero.left, Var) and zero.left.name == "__core_seed"
            and isinstance(zero.right, Var) and zero.right.name == "__core_seed"):
        raise ValueError("generated seed wrapper is not a no-op")
    probe.body = wrapper.body.left
    try:
        return render_program(g.program)
    finally:
        probe.body = wrapper


def buf_with(vals: list[int], cont: Expr, name: str = "v", mutable: bool = True) -> Expr:
    body = cont
    for v in reversed(vals):
        body = Do([push(var(name), v), body])
    return Let(name, mutable, BufNew(), body)


def wrap_lets(bindings: list[tuple[str, bool, Expr]], body: Expr) -> Expr:
    out = body
    for name, mutable, init in reversed(bindings):
        out = Let(name, mutable, init, out)
    return out


# ---------------------------------------------------------------------------
# Pure arithmetic


def gen_int_expr(rng: random.Random, names: list[str], depth: int, *, allow_vars: bool = True) -> Expr:
    if depth <= 0:
        if names and allow_vars and rng.random() < 0.45:
            return var(rng.choice(names))
        return lit(rng.randint(-8, 8))
    roll = rng.random()
    if roll < 0.12 and depth >= 1:
        # if expression with a boolean comparison
        c = rng.choice([lt, le, eq])(gen_int_expr(rng, names, depth - 1), gen_int_expr(rng, names, depth - 1))
        return if_(c, gen_int_expr(rng, names, depth - 1), gen_int_expr(rng, names, depth - 1))
    op = rng.choices(["add", "sub", "mul", "div"], weights=[4, 3, 2, 1])[0]
    if op == "div":
        left = gen_int_expr(rng, names, depth - 1)
        right = lit(rng.randint(1, 5))
        return div(left, right)
    fn = {"add": add, "sub": sub, "mul": mul}[op]
    return fn(gen_int_expr(rng, names, depth - 1), gen_int_expr(rng, names, depth - 1))


def gen_pure(seed: int, rng: random.Random) -> Generated:
    nlets = rng.randint(1, 4)
    binds: list[tuple[str, bool, Expr]] = []
    env: dict[str, int] = {}
    names: list[str] = []
    for i in range(nlets):
        e = gen_int_expr(rng, names, rng.randint(1, 2))
        try:
            val = pure_eval(e, env)
        except OracleTrap:
            e = lit(rng.randint(-5, 5))
            val = pure_eval(e, env)
        name = f"x{i}"
        binds.append((name, False, e))
        env[name] = val
        names.append(name)
    final = gen_int_expr(rng, names, rng.randint(1, 3))
    body = wrap_lets(binds, final)
    try:
        val = pure_eval(final, env)
    except OracleTrap as exc:
        return Generated(
            seed,
            "pure",
            ("arith", "trap", "overflow"),
            mk_probe(body),
            {"status": "trap", "trap": exc.kind},
            "random checked i32 arithmetic, booleans, if and lets",
        )
    return Generated(
        seed,
        "pure",
        ("arith",),
        mk_probe(body),
        {"status": "ok", "value": val},
        "random checked i32 arithmetic, booleans, if and lets",
    )


# ---------------------------------------------------------------------------
# Moves


def gen_moves(seed: int, rng: random.Random) -> Generated:
    hname = f"h_mv_{seed}"
    vals_a = [rng.randint(-30, 30) for _ in range(rng.randint(1, 4))]
    vals_c = [rng.randint(-30, 30) for _ in range(rng.randint(1, 3))]
    kind = rng.randrange(3)
    if kind == 0:
        hbody = len_(var("p"))
        hv = len(vals_a)
    elif kind == 1:
        idx = rng.randrange(len(vals_a))
        hbody = Get(var("p"), IntLit(idx))
        hv = vals_a[idx]
    else:
        idx = rng.randrange(len(vals_a))
        hbody = add(len_(var("p")), Get(var("p"), IntLit(idx)))
        hv = len(vals_a) + vals_a[idx]
    helper = Func(hname, [Param("p", "Buf", "take")], "Int", hbody, None, False, None)
    idx_c = rng.randrange(len(vals_c))
    mode = rng.randrange(3)
    if mode == 0:
        tail = add(call(hname, Move(var("b0"))), lit(len(vals_c) + vals_c[idx_c]))
        expected = hv + len(vals_c) + vals_c[idx_c]
    elif mode == 1:
        tail = add(call(hname, Move(var("b0"))), get(var("c"), idx_c))
        expected = hv + vals_c[idx_c]
    else:
        tail = add(call(hname, Move(var("b0"))), len_(var("c")))
        expected = hv + len(vals_c)
    # let mut c = buf vals_c; let b0 = move a0; let r0 = helper(take b0); tail
    inner = wrap_lets(
        [
            ("b0", False, Move(var("a0"))),
            ("r0", False, call(hname, Move(var("b0")))),
        ],
        add(var("r0"), {
            0: lit(len(vals_c) + vals_c[idx_c]),
            1: get(var("c"), idx_c),
            2: len_(var("c")),
        }[0]),
    )
    # rebuild cleanly based on mode
    tail_after = {
        0: lit(len(vals_c) + vals_c[idx_c]),
        1: get(var("c"), idx_c),
        2: len_(var("c")),
    }[mode]
    after_c = Let("r0", False, call(hname, Move(var("b0"))), add(var("r0"), tail_after))
    lets = wrap_lets([("b0", False, Move(var("a0")))], after_c)
    full = buf_with(vals_a, lets, name="a0")
    # Insert c after b0 by rebuilding: simpler nested structure
    full = Let(
        "a0",
        True,
        BufNew(),
        Do(
            [Push(var("a0"), IntLit(v)) for v in vals_a]
            + [
                Let(
                    "b0",
                    False,
                    Move(var("a0")),
                    Let(
                        "r0",
                        False,
                        call(hname, Move(var("b0"))),
                        buf_with(vals_c, add(var("r0"), tail_after), name="c"),
                    ),
                )
            ]
        ),
    )
    return Generated(
        seed,
        "moves",
        ("moves", "take_param", "buf"),
        mk_probe(full, [helper]),
        {"status": "ok", "value": expected},
        "owned buffers moved across locals and into a take parameter",
    )


# A clean final generator for views without overly clever depth tracking:
def gen_views(seed: int, rng: random.Random) -> Generated:
    """Generate a valid views/mviews program using an explicit accumulator."""
    vals = [rng.randint(-30, 30) for _ in range(rng.randint(2, 5))]
    model = list(vals)
    helpers: list[Func] = []
    # accumulator starts from two shared views
    i1 = rng.randrange(len(model))
    acc_expr: Expr = add(len_(var("s0")), get(var("s1"), i1))
    acc_val = len(model) + model[i1]
    # Each instruction appends a let that computes a new acc binding `rK`.
    acc_name = "r0"
    binds: list[tuple[str, bool, Expr]] = []  # in execution order
    steps: list[tuple[str, bool, Expr]] = []
    stage_idx = 0

    def new_acc(init: Expr, val: int):
        nonlocal acc_expr, acc_val, acc_name
        stage_idx = len([x for x in steps if not x[0].startswith("__")])
        name = f"r{len([x for x in binds if not x[0].startswith('__')])}"
        # We'll build sequentially after collecting; for now use placeholder
        raise RuntimeError("not used")

    # We construct a nested chain bottom-up instead: start from tail expression
    # and wrap backwards according to a list of actions whose expected values
    # we record by simulation over a model.
    actions: list[tuple] = []
    if rng.random() < 0.35:
        actions.append(("returned",))
    if rng.random() < 0.55:
        actions.append(("mview",))
    actions.append((rng.choice(["push", "set", "clear", "none"]),))
    actions.append((rng.choice(["len", "get", "none"]),))
    # Simulate forward with an accumulator list of variable names and values.
    # Each action adds one new binding to `acc` so final value is sum.
    sim_model = list(model)
    contributions: list[tuple[str, Expr, int]] = []  # read bindings
    locals_to_add: list[tuple[str, bool, Expr]] = []  # e.g., w, r, mutations order
    # We need correct order of statements: returned/mview read bindings before
    # direct mutation; then final read. Build source-order list of (let or action)
    # statements; then wrap final expression.
    stmt_plan: list[tuple] = [("r0", False, add(len_(var("s0")), get(var("s1"), i1)))]
    acc_names = ["r0"]
    acc_val_total = len(sim_model) + sim_model[i1]
    for act in actions:
        kind = act[0]
        if kind == "returned":
            hname = f"h_rv_{seed}"
            helpers.append(
                Func(hname, [Param("x", "Buf", "read")], "View", View(var("x")), None, False, "x")
            )
            idx = rng.randrange(len(sim_model))
            val = sim_model[idx]
            rname = f"rv{len(stmt_plan)}"
            bname = f"b{len(stmt_plan)}"
            stmt_plan.append((rname, False, call(hname, var("v"))))
            stmt_plan.append((bname, False, Get(var(rname), IntLit(idx))))
            acc_names.append(bname)
            acc_val_total += val
        elif kind == "mview":
            widx = rng.randrange(len(sim_model))
            wval = rng.randint(-40, 40)
            sim_model[widx] = wval
            ridx = rng.randrange(len(sim_model))
            val = sim_model[ridx]
            wname = f"wm{len(stmt_plan)}"
            bname = f"b{len(stmt_plan)}"
            stmt_plan.append((wname, True, MView(var("v"))))
            stmt_plan.append((f"__set__{wname}", False, Set(var(wname), IntLit(widx), IntLit(wval))))
            stmt_plan.append((bname, False, Get(var(wname), IntLit(ridx))))
            acc_names.append(bname)
            acc_val_total += val
        elif kind == "push":
            val = rng.randint(-40, 40)
            sim_model.append(val)
            stmt_plan.append((f"__push__{len(stmt_plan)}", False, Push(var("v"), IntLit(val))))
        elif kind == "set":
            idx = rng.randrange(len(sim_model))
            val = rng.randint(-40, 40)
            sim_model[idx] = val
            stmt_plan.append((f"__setv__{len(stmt_plan)}", False, Set(var("v"), IntLit(idx), IntLit(val))))
        elif kind == "clear":
            sim_model.clear()
            stmt_plan.append((f"__clear__{len(stmt_plan)}", False, Clear(var("v"))))
        elif kind == "len":
            val = len(sim_model)
            bname = f"b{len(stmt_plan)}"
            stmt_plan.append((bname, False, len_(var("v"))))
            acc_names.append(bname)
            acc_val_total += val
        elif kind == "get":
            if not sim_model:
                # clearing leaves no element; use len instead
                val = 0
                bname = f"b{len(stmt_plan)}"
                stmt_plan.append((bname, False, len_(var("v"))))
                acc_names.append(bname)
            else:
                idx = rng.randrange(len(sim_model))
                val = sim_model[idx]
                bname = f"b{len(stmt_plan)}"
                stmt_plan.append((bname, False, Get(var("v"), IntLit(idx))))
                acc_names.append(bname)
                acc_val_total += val
    # Sum accumulators
    total_expr: Expr = var(acc_names[0])
    for nm in acc_names[1:]:
        total_expr = add(total_expr, var(nm))
    # Build nested Lets from reversed stmt_plan; names starting "__" are actions
    # (Set/Push/Clear) whose result is Unit and must be sequenced with Do.
    def wrap_plan(idx: int) -> Expr:
        if idx == len(stmt_plan):
            return total_expr
        name, mutable, init = stmt_plan[idx]
        if name.startswith("__"):
            return Do([init, wrap_plan(idx + 1)])
        # The last let expression can directly be init
        return Let(name, mutable, init, wrap_plan(idx + 1))

    inner = wrap_plan(0)
    # Attach two shared views around it
    inner = Let(
        "s0",
        False,
        View(var("v")),
        Let("s1", False, View(var("v")), inner),
    )
    body = buf_with(vals, inner)
    tags = ["views", "loans"]
    if any(a[0] == "mview" for a in actions):
        tags.append("mviews")
    if any(a[0] == "returned" for a in actions):
        tags.append("returned_view")
    return Generated(
        seed,
        "views",
        tuple(tags),
        mk_probe(body, helpers),
        {"status": "ok", "value": acc_val_total},
        "shared views, optional mutable/returned views, mutation after last use",
    )


# ---------------------------------------------------------------------------
# Effects


def gen_effects(seed: int, rng: random.Random) -> Generated:
    ticker = f"h_tk_{seed}"
    public = f"h_pub_{seed}"
    chain = f"h_chain_{seed}"
    c1 = rng.randint(1, 9)
    c2 = rng.randint(1, 9)
    if rng.random() < 0.3:
        # No Clock expression appears in this program; only the declared
        # `uses Clock` row exists, so the translator's Clock provider must
        # be driven by declared uses as well as literal clock operations.
        decl = f"h_decl_{seed}"
        helpers = [
            Func(decl, [], "Int", add(lit(c1), lit(c2)), ["Clock"], False, None)
        ]
        return Generated(
            seed,
            "effects",
            ("effects", "clock", "declared_uses"),
            mk_probe(call(decl), helpers),
            {"status": "ok", "value": c1 + c2},
            "explicit uses Clock with no literal Clock node",
        )
    helpers = [
        Func(ticker, [], "Int", add(clock(), lit(c1)), None, False, None),
        Func(public, [], "Int", add(clock(), lit(c2)), ["Clock"], True, None),
    ]
    use_chain = rng.random() < 0.5
    if use_chain:
        helpers.append(
            Func(chain, [], "Int", add(call(ticker), lit(c2)), None, False, None)
        )
    calls: list[Expr] = [call(ticker), call(public)]
    expected = (7 + c1) + (7 + c2)
    if use_chain:
        calls.append(call(chain))
        expected += (7 + c1) + c2
    if rng.random() < 0.5:
        calls.append(call(ticker))
        expected += 7 + c1
    # add a pure constant offset
    offset = rng.randint(-10, 10)
    expected += offset
    expr: Expr = lit(offset)
    for c in calls:
        expr = add(expr, c)
    # Bind calls in sequence to vary structure.
    binds = [(f"e{i}", False, c) for i, c in enumerate(calls)]
    sum_expr: Expr = var("e0")
    for i in range(1, len(binds)):
        sum_expr = add(sum_expr, var(f"e{i}"))
    sum_expr = add(sum_expr, lit(offset))
    body = wrap_lets(binds, sum_expr)
    return Generated(
        seed,
        "effects",
        ("effects", "clock"),
        mk_probe(body, helpers),
        {"status": "ok", "value": expected},
        "explicit Clock effect through private helpers and a declared public boundary",
    )


# ---------------------------------------------------------------------------
# Tasks


def gen_tasks(seed: int, rng: random.Random) -> Generated:
    helpers: list[Func] = []
    mode = rng.choices(["plain", "view", "outer_buf"], weights=[30, 35, 35])[0]
    nspawn = rng.randint(1, 4)
    limit = rng.choice([None, None, 1, 2, 3])
    bodies: list[Expr] = []
    expected = 0
    pure_const = rng.randint(1, 9)
    pure_name = f"h_pu_{seed}"
    helpers.append(
        Func(pure_name, [], "Int", add(lit(pure_const), lit(seed % 7)), None, False, None)
    )
    pure_val = pure_const + (seed % 7)
    k0_val = rng.randint(-10, 10)
    outer = [("k0", False, lit(k0_val))]
    vals = [rng.randint(-20, 20) for _ in range(rng.randint(1, 4))]
    model = list(vals)
    read_helper = f"h_rd_{seed}"
    helpers.append(
        Func(
            read_helper,
            [Param("b", "Buf", "read")],
            "Int",
            add(len_(var("b")), Get(var("b"), IntLit(0))),
            None,
            False,
            None,
        )
    )
    read_value = len(model) + model[0]
    if mode == "view":
        w = True
        for i in range(nspawn):
            choice = rng.randrange(4)
            if choice == 0:
                v = rng.randint(-20, 20)
                bodies.append(lit(v))
                expected += v
            elif choice == 1:
                bodies.append(add(var("k0"), lit(i)))
                expected += k0_val + i
            elif choice == 2:
                idx = rng.randrange(len(model))
                bodies.append(add(Get(var("w"), IntLit(idx)), var("k0")))
                expected += model[idx] + k0_val
            else:
                bodies.append(add(call(pure_name), len_(var("w"))))
                expected += pure_val + len(model)
        tasks_expr = Tasks(limit, [Spawn(e) for e in bodies])
        post_mutate = rng.random() < 0.7
        if post_mutate:
            newval = rng.randint(-20, 20)
            model.append(newval)
            expected += len(model)
            tail = Let(
                "sum",
                False,
                tasks_expr,
                Do([Push(var("v"), IntLit(newval)), add(var("sum"), len_(var("v")))]),
            )
        else:
            tail = Let("sum", False, tasks_expr, var("sum"))
        tail = Let("w", False, View(var("v")), tail)
        body = wrap_lets(outer, buf_with(vals, tail))
        tags = ("tasks", "views", "loans") if post_mutate else ("tasks", "views")
        desc = "scoped spawn children joined before the parent reuses a borrowed view"
    elif mode == "outer_buf":
        mk = f"h_mk_{seed}"
        push_body = Move(var("m"))
        for v in reversed(vals):
            push_body = Do([Push(var("m"), IntLit(v)), push_body])
        helpers.append(
            Func(
                mk,
                [],
                "Buf",
                Let("m", True, BufNew(), push_body),
                None,
                False,
                None,
            )
        )
        for i in range(nspawn):
            choice = rng.randrange(5)
            if choice == 0:
                bodies.append(len_(var("v")))
                expected += len(model)
            elif choice == 1:
                idx = rng.randrange(len(model))
                bodies.append(Get(var("v"), IntLit(idx)))
                expected += model[idx]
            elif choice == 2:
                idx = rng.randrange(len(model))
                bodies.append(
                    Let("s", False, View(var("v")), Get(var("s"), IntLit(idx)))
                )
                expected += model[idx]
            elif choice == 3:
                bodies.append(call(read_helper, var("v")))
                expected += read_value
            else:
                bodies.append(add(len_(var("v")), var("k0")))
                expected += len(model) + k0_val
        tasks_expr = Tasks(limit, [Spawn(e) for e in bodies])
        tail = Let("sum", False, tasks_expr, var("sum"))
        body = wrap_lets(outer, Let("v", False, call(mk), tail))
        tags = ("tasks", "loans")
        desc = "children read an outer immutable Buf owner directly, via views, and through read helpers"
    else:
        for i in range(nspawn):
            choice = rng.randrange(2)
            if choice == 0:
                v = rng.randint(-20, 20)
                bodies.append(lit(v))
                expected += v
            else:
                bodies.append(add(var("k0"), lit(i)))
                expected += k0_val + i
        body = wrap_lets(outer, Tasks(limit, [Spawn(e) for e in bodies]))
        tags = ("tasks", "tasks_only")
        desc = "plain scoped spawn children with scalar captures"
    return Generated(
        seed,
        "tasks",
        tags,
        mk_probe(body, helpers),
        {"status": "ok", "value": expected},
        desc,
    )


# ---------------------------------------------------------------------------
# Mixed


def gen_mixed(seed: int, rng: random.Random) -> Generated:
    vals = [rng.randint(-20, 20) for _ in range(rng.randint(2, 4))]
    model = list(vals)
    helpers: list[Func] = []
    tick = f"h_mx_tk_{seed}"
    helpers.append(Func(tick, [], "Int", add(clock(), lit(seed % 5)), None, False, None))
    tick_val = 7 + (seed % 5)
    i0 = rng.randrange(len(model))
    i1 = rng.randrange(len(model))
    nspawn = rng.randint(1, 3)
    bodies: list[Expr] = []
    expected = 0
    for i in range(nspawn):
        if i % 2 == 0:
            bodies.append(add(Get(var("w"), IntLit(i0)), call(tick)))
            expected += model[i0] + tick_val
        else:
            bodies.append(add(len_(var("w")), call(tick)))
            expected += len(model) + tick_val
    tasks_expr = Tasks(None, [Spawn(e) for e in bodies])
    # After join: mview write/read, then direct push, then final combine.
    widx = rng.randrange(len(model))
    wval = rng.randint(-30, 30)
    model[widx] = wval
    ridx = rng.randrange(len(model))
    rval = model[ridx]
    expected += rval
    final_add_val = rng.randint(-10, 10)
    model.append(final_add_val)
    expected += len(model)
    tail = Let(
        "sum",
        False,
        tasks_expr,
        Let(
            "wm",
            True,
            MView(var("v")),
            Do(
                [
                    Set(var("wm"), IntLit(widx), IntLit(wval)),
                    Let(
                        "b1",
                        False,
                        Get(var("wm"), IntLit(ridx)),
                        Do(
                            [
                                Push(var("v"), IntLit(final_add_val)),
                                add(add(var("sum"), var("b1")), len_(var("v"))),
                            ]
                        ),
                    ),
                ]
            ),
        ),
    )
    body = buf_with(vals, Let("w", False, View(var("v")), tail))
    return Generated(
        seed,
        "mixed",
        ("moves", "views", "mviews", "loans", "effects", "tasks"),
        mk_probe(body, helpers),
        {"status": "ok", "value": expected},
        "views captured by tasks, Clock effects in children, mutation after join",
    )


# ---------------------------------------------------------------------------
# Traps


def gen_trap(seed: int, rng: random.Random) -> Generated:
    variant = rng.randrange(6)
    if variant == 0:
        # Addition overflow via local expression
        a = rng.randint(1, 20)
        b = 8 + rng.randint(0, 20)
        body = Let("a", False, add(lit(INT_MAX - a), lit(a)), add(var("a"), lit(b)))
        return Generated(seed, "trap", ("trap", "overflow", "arith"), mk_probe(body),
                         {"status": "trap", "trap": "Overflow"}, "checked i32 add overflow")
    if variant == 1:
        # Multiplication overflow
        f = 46341 + rng.randint(0, 100)
        body = Let("a", False, lit(f), Let("b", False, lit(f + rng.randint(0, 50)), mul(var("a"), var("b"))))
        return Generated(seed, "trap", ("trap", "overflow", "arith"), mk_probe(body),
                         {"status": "trap", "trap": "Overflow"}, "checked i32 mul overflow")
    if variant == 2:
        # Division by zero computed from a local
        c = rng.randint(1, 9)
        num = rng.randint(-100, 100)
        body = Let("d", False, sub(lit(c), lit(c)), div(lit(num), var("d")))
        return Generated(seed, "trap", ("trap", "divzero", "arith"), mk_probe(body),
                         {"status": "trap", "trap": "DivByZero"}, "division by zero")
    if variant == 3:
        # Bounds trap
        vals = [rng.randint(-20, 20) for _ in range(rng.randint(1, 4))]
        bad = len(vals) + rng.randint(0, 5)
        body = buf_with(vals, Get(var("v"), IntLit(bad)))
        return Generated(seed, "trap", ("trap", "bounds", "views"), mk_probe(body),
                         {"status": "trap", "trap": "Bounds"}, "index past end of owned Buf")
    if variant == 4:
        # Assert failure
        x = rng.randint(0, 10)
        y = x + rng.randint(1, 5)
        body = Do([Assert(le(lit(x), lit(y))), Do([Assert(lt(lit(y), lit(x))), lit(1)])])
        return Generated(seed, "trap", ("trap", "assert"), mk_probe(body),
                         {"status": "trap", "trap": "AssertFailed"}, "failed assertion")
    # Task child trap -> scope joins and propagates Panic
    n = rng.randint(1, 3)
    badpos = rng.randrange(n)
    spawns = []
    kind = rng.randrange(3)
    for i in range(n):
        if i == badpos:
            if kind == 0:
                d = rng.randint(1, 5)
                spawns.append(Spawn(div(lit(rng.randint(1, 9)), sub(lit(d), lit(d)))))
            elif kind == 1:
                spawns.append(Spawn(add(lit(INT_MAX), lit(rng.randint(1, 5)))))
            else:
                spawns.append(Spawn(Do([Assert(lt(lit(5), lit(3))), lit(0)])))
        else:
            spawns.append(Spawn(lit(rng.randint(-9, 9))))
    limit = rng.choice([None, 1, 2])
    body = Tasks(limit, spawns)
    return Generated(seed, "trap", ("trap", "task_trap", "tasks"), mk_probe(body),
                     {"status": "trap", "trap": "TaskPanic"},
                     "child task trap cancels siblings, joins and propagates Panic")


# ---------------------------------------------------------------------------
# Rejected programs (mode = reject)


REJECT_VARIANTS = [
    ("move_use", ["C0201"], ["E0407"]),
    ("double_move", ["C0201"], ["E0407"]),
    ("borrow_move", ["C0202"], ["E0404", "E0409"]),
    ("mutate_live_view", ["C0202"], ["E0404", "E0409"]),
    ("clear_live_view", ["C0202"], ["E0404", "E0409"]),
    ("mview_overlap", ["C0202"], ["E0404", "E0409", "E_ALIAS_CONFLICT"]),
    ("not_mutable_push", ["C0103"], ["E0405", "E0406"]),
    ("not_mutable_set", ["C0103"], ["E0405", "E0406"]),
    ("not_mutable_call", ["C0103"], ["E0405", "E0406"]),
    ("missing_effect", ["C0301"], ["E0315"]),
    ("task_move_outer", ["C0401"], ["E0421", "E0409"]),
    ("task_mutate_outer", ["C0401"], ["E0421", "E0409"]),
    ("view_escape", ["C0203"], ["E0409"]),
    ("tasks_max_zero", ["C0402"], ["E0424"]),
    ("move_borrowed_param", ["C0104"], ["E_MOVE_OUT_OF_BORROW", "E0407", "E0301"]),
    ("underdeclared_uses", ["C0302"], ["E0315"]),
    ("read_owner_mview", ["C0202"], ["E0404", "E0409", "E_ALIAS_CONFLICT"]),
    ("unsupported_fs", ["C0303"], ["E0315"]),
    ("unsupported_fs_probe", ["C0303"], ["E0315"]),
]


def gen_reject(seed: int, rng: random.Random) -> Generated:
    variant, core_codes, slime_codes = REJECT_VARIANTS[seed % len(REJECT_VARIANTS)]
    v = rng.randint(1, 9)
    hi = f"{seed}"
    if variant == "move_use":
        body = Let(
            "a",
            True,
            BufNew(),
            Do(
                [
                    Push(var("a"), IntLit(v)),
                    Let("b", False, Move(var("a")), add(len_(var("b")), len_(var("a")))),
                ]
            ),
        )
    elif variant == "double_move":
        body = Let(
            "a",
            True,
            BufNew(),
            Do(
                [
                    Push(var("a"), IntLit(v)),
                    Let(
                        "b",
                        False,
                        Move(var("a")),
                        Let("c", False, Move(var("a")), add(len_(var("b")), len_(var("c")))),
                    ),
                ]
            ),
        )
    elif variant == "borrow_move":
        body = Let(
            "a",
            True,
            BufNew(),
            Do(
                [
                    Push(var("a"), IntLit(v)),
                    Let(
                        "s",
                        False,
                        View(var("a")),
                        Do(
                            [
                                Let("b", False, Move(var("a")), add(len_(var("s")), len_(var("b")))),
                            ]
                        ),
                    ),
                ]
            ),
        )
    elif variant == "mutate_live_view":
        body = Let(
            "a",
            True,
            BufNew(),
            Do(
                [
                    Push(var("a"), IntLit(v)),
                    Let(
                        "s",
                        False,
                        View(var("a")),
                        Do([Push(var("a"), IntLit(v + 1)), len_(var("s"))]),
                    ),
                ]
            ),
        )
    elif variant == "clear_live_view":
        body = Let(
            "a",
            True,
            BufNew(),
            Do(
                [
                    Push(var("a"), IntLit(v)),
                    Let(
                        "s",
                        False,
                        View(var("a")),
                        Do([Clear(var("a")), len_(var("s"))]),
                    ),
                ]
            ),
        )
    elif variant == "mview_overlap":
        body = Let(
            "a",
            True,
            BufNew(),
            Do(
                [
                    Push(var("a"), IntLit(v)),
                    Let(
                        "w1",
                        True,
                        MView(var("a")),
                        Let(
                            "w2",
                            True,
                            MView(var("a")),
                            Do(
                                [
                                    Set(var("w1"), IntLit(0), IntLit(v + 1)),
                                    Get(var("w2"), IntLit(0)),
                                ]
                            ),
                        ),
                    ),
                ]
            ),
        )
    elif variant == "not_mutable_push":
        body = Let("a", False, BufNew(), Do([Push(var("a"), IntLit(v)), len_(var("a"))]))
    elif variant == "not_mutable_set":
        body = Let(
            "a",
            False,
            BufNew(),
            Do([Set(var("a"), IntLit(0), IntLit(v)), len_(var("a"))]),
        )
    elif variant == "not_mutable_call":
        h = f"h_bump_{hi}"
        helper = Func(
            h,
            [Param("b", "Buf", "mut")],
            "Int",
            Do([Push(var("b"), IntLit(v)), len_(var("b"))]),
            None,
            False,
            None,
        )
        body = wrap_lets([("a", False, BufNew())], call(h, var("a")))
        return Generated(seed, "reject", ("reject", variant), mk_probe(body, [helper]),
                         {"status": "reject", "core_codes": core_codes, "slime_codes": slime_codes},
                         "mut argument is immutable")
    elif variant == "missing_effect":
        tk = f"h_rj_tk_{hi}"
        pb = f"h_rj_pb_{hi}"
        helpers = [
            Func(tk, [], "Int", clock(), None, False, None),
            Func(pb, [], "Int", call(tk), None, True, None),
        ]
        body = call(pb)
        return Generated(seed, "reject", ("reject", variant), mk_probe(body, helpers),
                         {"status": "reject", "core_codes": core_codes, "slime_codes": slime_codes},
                         "public boundary omits uses Clock")
    elif variant == "task_move_outer":
        body = Let(
            "a",
            True,
            BufNew(),
            Do(
                [
                    Push(var("a"), IntLit(v)),
                    Tasks(None, [Spawn(Let("b", False, Move(var("a")), len_(var("b"))))]),
                ]
            ),
        )
    elif variant == "task_mutate_outer":
        body = Let(
            "a",
            True,
            BufNew(),
            Do(
                [
                    Push(var("a"), IntLit(v)),
                    Tasks(None, [Spawn(Do([Push(var("a"), IntLit(v)), len_(var("a"))]))]),
                ]
            ),
        )
    elif variant == "view_escape":
        h = f"h_escape_{hi}"
        helper = Func(
            h,
            [],
            "View",
            Let("a", True, BufNew(), Do([Push(var("a"), IntLit(v)), View(var("a"))])),
            None,
            False,
            None,
        )
        body = Let("s", False, call(h), len_(var("s")))
        return Generated(seed, "reject", ("reject", variant), mk_probe(body, [helper]),
                         {"status": "reject", "core_codes": core_codes, "slime_codes": slime_codes},
                         "borrowed view escapes local owner")
    elif variant == "tasks_max_zero":
        body = Tasks(0, [Spawn(lit(v))])
    elif variant == "move_borrowed_param":
        h = f"h_steal_{hi}"
        helper = Func(
            h,
            [Param("b", "Buf", "read")],
            "Int",
            Let("c", False, Move(var("b")), len_(var("c"))),
            None,
            False,
            None,
        )
        body = Let(
            "a",
            True,
            BufNew(),
            Do([Push(var("a"), IntLit(v)), call(h, var("a"))]),
        )
        return Generated(seed, "reject", ("reject", variant), mk_probe(body, [helper]),
                         {"status": "reject", "core_codes": core_codes, "slime_codes": slime_codes},
                         "moves a read-only borrowed Buf parameter")
    elif variant == "read_owner_mview":
        body = Let(
            "v",
            True,
            BufNew(),
            Do(
                [
                    Push(var("v"), IntLit(v)),
                    Let(
                        "w",
                        True,
                        MView(var("v")),
                        Let(
                            "n",
                            False,
                            len_(var("v")) if rng.getrandbits(1) else Get(var("v"), IntLit(0)),
                            Do(
                                [
                                    Set(var("w"), IntLit(0), IntLit(v + 4)),
                                    add(var("n"), Get(var("w"), IntLit(0))),
                                ]
                            ),
                        ),
                    ),
                ]
            ),
        )
    elif variant == "unsupported_fs":
        hh = f"h_rj_fs_{hi}"
        helpers = [
            Func(hh, [], "Int", lit(v), ["Fs"], bool(rng.getrandbits(1)), None)
        ]
        body = call(hh)
        return Generated(
            seed,
            "reject",
            ("reject", variant),
            mk_probe(body, helpers),
            {"status": "reject", "core_codes": core_codes, "slime_codes": slime_codes},
            "unsupported Fs declaration on helper",
        )
    elif variant == "unsupported_fs_probe":
        body = lit(v)
        prog = Program([Func("probe", [], "Int", body, ["Fs"], False, None)])
        assign_nids(prog)
        return Generated(
            seed,
            "reject",
            ("reject", variant),
            prog,
            {"status": "reject", "core_codes": core_codes, "slime_codes": slime_codes},
            "unsupported Fs declaration on probe",
        )
    elif variant == "underdeclared_uses":
        tk = f"h_rj_tk2_{hi}"
        hh = f"h_rj_h2_{hi}"
        helpers = [
            Func(tk, [], "Int", clock(), None, False, None),
            Func(hh, [], "Int", call(tk), [], False, None),
        ]
        body = call(hh)
        return Generated(
            seed,
            "reject",
            ("reject", variant),
            mk_probe(body, helpers),
            {"status": "reject", "core_codes": core_codes, "slime_codes": slime_codes},
            "private explicit empty uses clause misses transitive Clock",
        )
    else:
        raise AssertionError(variant)
    return Generated(
        seed,
        "reject",
        ("reject", variant),
        mk_probe(body),
        {"status": "reject", "core_codes": core_codes, "slime_codes": slime_codes},
        f"planted ownership/effect/task error: {variant}",
    )


# ---------------------------------------------------------------------------
# Selection and API


ACCEPT_FAMILIES = ("pure", "moves", "views", "effects", "tasks", "mixed", "trap")
# Weights sum to 100.
FAMILY_WEIGHTS = {
    "pure": 28,
    "moves": 16,
    "views": 18,
    "effects": 10,
    "tasks": 13,
    "mixed": 9,
    "trap": 6,
}


def choose_family(rng: random.Random) -> str:
    names = list(FAMILY_WEIGHTS)
    weights = [FAMILY_WEIGHTS[n] for n in names]
    return rng.choices(names, weights=weights)[0]


def make_rng(seed: int) -> random.Random:
    return random.Random((seed * 0x9E3779B97F4A7C15) ^ 0xD1B54A32D192ED03)


def generate_accept(seed: int, family: Optional[str] = None) -> Generated:
    rng = make_rng(seed)
    if family is None:
        family = choose_family(rng)
    if family == "pure":
        g = gen_pure(seed, rng)
    elif family == "moves":
        g = gen_moves(seed, rng)
    elif family == "views":
        g = gen_views(seed, rng)
    elif family == "effects":
        g = gen_effects(seed, rng)
    elif family == "tasks":
        g = gen_tasks(seed, rng)
    elif family == "mixed":
        g = gen_mixed(seed, rng)
    elif family == "trap":
        g = gen_trap(seed, rng)
    else:
        raise ValueError(f"unknown family {family}")
    return wrap_unique(g, seed)


def generate_reject(seed: int) -> Generated:
    rng = make_rng(seed ^ 0xA5A5A5A5)
    return wrap_unique(gen_reject(seed, rng), seed)


def generate(seed: int, mode: str = "accept", family: Optional[str] = None) -> Generated:
    if mode == "reject":
        return generate_reject(seed)
    return generate_accept(seed, family)


def main(argv=None):
    parser = argparse.ArgumentParser(description="Generate Core Slime programs")
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--count", type=int, default=1)
    parser.add_argument("--mode", choices=["accept", "reject"], default="accept")
    parser.add_argument("--family")
    parser.add_argument("--format", choices=["core", "json"], default="core")
    args = parser.parse_args(argv)
    g = generate(args.seed, args.mode, args.family)
    if args.format == "json":
        print(json.dumps({
            "seed": g.seed,
            "family": g.family,
            "tags": g.tags,
            "expected": g.expected,
            "description": g.description,
            "core": render_program(g.program) if args.count == 1 else None,
        }, indent=2))
    else:
        if args.count != 1:
            print("--format core needs --count 1", file=sys.stderr)
            return 2
        sys.stdout.write(render_program(g.program))
    return 0


if __name__ == "__main__":
    sys.exit(main())
