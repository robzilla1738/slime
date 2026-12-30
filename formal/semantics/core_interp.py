"""Plain, slow reference interpreter for Core Slime.

No code is shared with the Slime compiler or its backends.  The interpreter
keeps an explicit heap, move state, view epochs and effect trace so that a
use-after-move or stale view is a trap, not an accidental read.
"""

from __future__ import annotations

import argparse
import json
import sys
from dataclasses import dataclass, field
from typing import Any, Optional

from core_ast import (
    Assert,
    BinOp,
    BoolLit,
    BufNew,
    Call,
    Clear,
    Clock,
    CoreSyntaxError,
    Do,
    Expr,
    Get,
    If,
    INT_MAX,
    INT_MIN,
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
from core_check import check_program


class Trap(Exception):
    def __init__(self, kind: str, detail: str = ""):
        super().__init__(kind)
        self.kind = kind
        self.detail = detail


class _Moved:
    pass


MOVED = _Moved()
UNIT = object()


class BufObj:
    __slots__ = ("id", "elems", "alive", "epoch")

    def __init__(self, oid: int):
        self.id = oid
        self.elems: list[int] = []
        self.alive = True
        self.epoch = 0


@dataclass
class ViewVal:
    obj: BufObj
    epoch: int
    kind: str  # view | mview


class Cell:
    __slots__ = ("value", "mutable", "owns", "writable", "func", "depth")

    def __init__(self, value, mutable=False, owns=False, writable=False, func="", depth=0):
        self.value = value
        self.mutable = mutable
        self.owns = owns
        self.writable = writable
        self.func = func
        self.depth = depth


def check_i32(v: int, detail: str) -> int:
    if v < INT_MIN or v > INT_MAX:
        raise Trap("Overflow", detail)
    return v


class Interpreter:
    def __init__(self, program: Program, effect_clock: int = 7, step_limit: int = 2_000_000):
        self.program = program
        self.funcs = program.by_name()
        self.next_obj = 0
        self.effects: list[str] = []
        self.steps = 0
        self.step_limit = step_limit
        self.effect_clock = effect_clock
        self.call_depth = 0
        self.scopes: list[dict[str, Cell]] = []

    # ------------------------------------------------------------------ heap

    def new_buf(self) -> BufObj:
        obj = BufObj(self.next_obj)
        self.next_obj += 1
        return obj

    def lookup(self, name: str) -> Cell:
        for scope in reversed(self.scopes):
            if name in scope:
                return scope[name]
        raise RuntimeError(f"unbound name {name}")

    def cell_value(self, cell: Cell):
        if cell.value is MOVED:
            raise Trap("UseAfterMove", "read of moved binding")
        v = cell.value
        if isinstance(v, BufObj) and not v.alive:
            raise Trap("UseAfterFree", "owner was dropped")
        return v

    def owned_buf(self, cell: Cell) -> BufObj:
        v = self.cell_value(cell)
        if not isinstance(v, BufObj):
            raise Trap("TypeError", "expected Buf")
        return v

    def live_container(self, target: Expr) -> tuple[Any, Optional[Cell]]:
        """Return a BufObj for target, checking view liveness."""
        if isinstance(target, Var):
            cell = self.lookup(target.name)
            v = self.cell_value(cell)
            if isinstance(v, BufObj):
                return v, cell
            if isinstance(v, ViewVal):
                self.live_view(v)
                return v.obj, cell
            raise Trap("TypeError", "expected container")
        v = self.eval(target)
        if isinstance(v, BufObj):
            if not v.alive:
                raise Trap("UseAfterFree", "owner dropped")
            return v, None
        if isinstance(v, ViewVal):
            self.live_view(v)
            return v.obj, None
        raise Trap("TypeError", "expected container")

    def live_view(self, view: ViewVal):
        if not view.obj.alive:
            raise Trap("UseAfterFree", "view owner dropped")
        if view.epoch != view.obj.epoch:
            raise Trap("StaleView", "view used after owner changed or moved")

    def drop_cell(self, cell: Cell):
        if cell.owns and isinstance(cell.value, BufObj):
            obj = cell.value
            if obj.alive:
                obj.alive = False
                obj.epoch += 1
            cell.value = MOVED
        cell.owns = False

    def drop_scope(self, scope: dict[str, Cell]):
        for cell in reversed(list(scope.values())):
            self.drop_cell(cell)

    # ------------------------------------------------------------------ eval

    def tick(self):
        self.steps += 1
        if self.steps > self.step_limit:
            raise Trap("StepLimit", "interpreter step limit")

    def eval(self, e: Expr):
        self.tick()
        if isinstance(e, IntLit):
            return e.value
        if isinstance(e, BoolLit):
            return e.value
        if isinstance(e, Var):
            cell = self.lookup(e.name)
            v = self.cell_value(cell)
            if isinstance(v, ViewVal):
                # Merely binding/copying a view does not read its owner yet;
                # liveness is checked when it is used.
                return v
            return v
        if isinstance(e, Do):
            out = UNIT
            for x in e.exprs:
                out = self.eval(x)
            return out
        if isinstance(e, Let):
            return self.eval_let(e)
        if isinstance(e, If):
            cond = self.eval(e.cond)
            if not isinstance(cond, bool):
                raise Trap("TypeError", "if condition not Bool")
            return self.eval(e.then if cond else e.els)
        if isinstance(e, Assert):
            cond = self.eval(e.cond)
            if cond is not True:
                raise Trap("AssertFailed", "assertion failed")
            return UNIT
        if isinstance(e, BinOp):
            return self.eval_binop(e)
        if isinstance(e, BufNew):
            return self.new_buf()
        if isinstance(e, Len):
            obj, _ = self.live_container(e.target)
            return len(obj.elems)
        if isinstance(e, Get):
            obj, _ = self.live_container(e.target)
            idx = self.eval(e.index)
            if not isinstance(idx, int) or isinstance(idx, bool):
                raise Trap("TypeError", "index not Int")
            if idx < 0 or idx >= len(obj.elems):
                raise Trap("Bounds", f"index {idx} >= len {len(obj.elems)}")
            return obj.elems[idx]
        if isinstance(e, Set):
            return self.eval_set(e)
        if isinstance(e, Push):
            return self.eval_push(e)
        if isinstance(e, Clear):
            return self.eval_clear(e)
        if isinstance(e, View):
            if not isinstance(e.target, Var):
                raise Trap("TypeError", "view target must be variable")
            obj = self.owned_buf(self.lookup(e.target.name))
            return ViewVal(obj, obj.epoch, "view")
        if isinstance(e, MView):
            if not isinstance(e.target, Var):
                raise Trap("TypeError", "mview target must be variable")
            cell = self.lookup(e.target.name)
            if not cell.mutable:
                raise Trap("NotMutable", "mview needs mutable binding")
            obj = self.owned_buf(cell)
            return ViewVal(obj, obj.epoch, "mview")
        if isinstance(e, Move):
            return self.eval_move(e)
        if isinstance(e, Call):
            return self.eval_call(e)
        if isinstance(e, Clock):
            self.effects.append("Clock")
            return self.effect_clock
        if isinstance(e, Tasks):
            return self.eval_tasks(e)
        raise Trap("TypeError", f"unknown expression {type(e).__name__}")

    def eval_binop(self, e: BinOp):
        a = self.eval(e.left)
        b = self.eval(e.right)
        if not isinstance(a, int) or isinstance(a, bool) or not isinstance(b, int) or isinstance(b, bool):
            raise Trap("TypeError", "arithmetic operands must be Int")
        op = e.op
        if op == "add":
            return check_i32(a + b, "add overflow")
        if op == "sub":
            return check_i32(a - b, "sub overflow")
        if op == "mul":
            return check_i32(a * b, "mul overflow")
        if op == "div":
            if b == 0:
                raise Trap("DivByZero", "division by zero")
            if a == INT_MIN and b == -1:
                raise Trap("Overflow", "div overflow")
            q = abs(a) // abs(b)
            if (a < 0) != (b < 0):
                q = -q
            return check_i32(q, "div overflow")
        if op == "eq":
            return a == b
        if op == "lt":
            return a < b
        if op == "le":
            return a <= b
        raise Trap("TypeError", f"unknown op {op}")

    def eval_let(self, e: Let):
        init = e.init
        depth = self.current_depth()
        if isinstance(init, Move):
            value = self.eval_move(init)
            cell = Cell(value, e.mutable, True, e.mutable, "", depth)
        elif isinstance(init, View):
            if not isinstance(init.target, Var):
                raise Trap("TypeError", "view target must be variable")
            obj = self.owned_buf(self.lookup(init.target.name))
            value = ViewVal(obj, obj.epoch, "view")
            cell = Cell(value, e.mutable, False, False, "", depth)
        elif isinstance(init, MView):
            if not isinstance(init.target, Var):
                raise Trap("TypeError", "mview target must be variable")
            target_cell = self.lookup(init.target.name)
            if not target_cell.mutable:
                raise Trap("NotMutable", "mview needs mutable binding")
            obj = self.owned_buf(target_cell)
            value = ViewVal(obj, obj.epoch, "mview")
            cell = Cell(value, e.mutable, False, False, "", depth)
        elif isinstance(init, Call) and self.funcs.get(init.name) is not None and self.funcs[init.name].ret == "View":
            value = self.eval_call(init)
            if not isinstance(value, ViewVal):
                raise Trap("TypeError", "expected View")
            cell = Cell(value, e.mutable, False, False, "", depth)
        elif isinstance(init, Var):
            src = self.lookup(init.name)
            v = self.cell_value(src)
            if isinstance(v, BufObj):
                raise Trap("CopyOwned", f"owned Buf {init.name} must be moved")
            cell = Cell(v, e.mutable, False, False, "", depth)
        else:
            value = self.eval(init)
            owns = isinstance(value, BufObj)
            mutable = e.mutable
            writable = e.mutable and owns
            cell = Cell(value, mutable, owns, writable, "", depth)
        self.scopes.append({e.name: cell})
        try:
            return self.eval(e.body)
        finally:
            scope = self.scopes.pop()
            self.drop_scope(scope)

    def current_depth(self) -> int:
        # Depth is tracked separately on cells for task captures; runtime
        # checks do not need it, so this helper keeps the constructor simple.
        return 0

    def eval_move(self, e: Move):
        if not isinstance(e.target, Var):
            raise Trap("TypeError", "move target must be variable")
        cell = self.lookup(e.target.name)
        v = self.cell_value(cell)
        if not isinstance(v, BufObj):
            raise Trap("TypeError", "move expects Buf")
        if not cell.owns:
            raise Trap("MoveBorrowed", "cannot move a borrowed value")
        if not v.alive:
            raise Trap("UseAfterFree", "owner dropped")
        cell.value = MOVED
        cell.owns = False
        v.epoch += 1  # invalidate views that crossed the transfer
        return v

    def eval_set(self, e: Set):
        if not isinstance(e.target, Var):
            raise Trap("TypeError", "set! target must be variable")
        cell = self.lookup(e.target.name)
        v = self.cell_value(cell)
        if isinstance(v, BufObj):
            if not (cell.mutable and cell.writable):
                raise Trap("NotMutable", f"set! on immutable Buf {e.target.name}")
            obj = v
            mview = None
        elif isinstance(v, ViewVal):
            if v.kind != "mview":
                raise Trap("Exclusivity", "write through a shared view")
            if not cell.mutable:
                raise Trap("NotMutable", "set! through immutable view binding")
            self.live_view(v)
            obj = v.obj
            mview = v
        else:
            raise Trap("TypeError", "set! expects Buf or MView")
        if not obj.alive:
            raise Trap("UseAfterFree", "owner dropped")
        idx = self.eval(e.index)
        val = self.eval(e.value)
        if not isinstance(idx, int) or isinstance(idx, bool):
            raise Trap("TypeError", "index not Int")
        if not isinstance(val, int) or isinstance(val, bool):
            raise Trap("TypeError", "value not Int")
        if idx < 0 or idx >= len(obj.elems):
            raise Trap("Bounds", f"index {idx} >= len {len(obj.elems)}")
        obj.elems[idx] = val
        obj.epoch += 1
        if mview is not None:
            mview.epoch = obj.epoch
        return UNIT

    def eval_push(self, e: Push):
        if not isinstance(e.target, Var):
            raise Trap("TypeError", "push! target must be variable")
        cell = self.lookup(e.target.name)
        if not (cell.mutable and cell.writable):
            raise Trap("NotMutable", f"push! on immutable Buf {e.target.name}")
        obj = self.owned_buf(cell)
        val = self.eval(e.value)
        if not isinstance(val, int) or isinstance(val, bool):
            raise Trap("TypeError", "push! value not Int")
        obj.elems.append(val)
        obj.epoch += 1
        return UNIT

    def eval_clear(self, e: Clear):
        if not isinstance(e.target, Var):
            raise Trap("TypeError", "clear! target must be variable")
        cell = self.lookup(e.target.name)
        if not (cell.mutable and cell.writable):
            raise Trap("NotMutable", f"clear! on immutable Buf {e.target.name}")
        obj = self.owned_buf(cell)
        obj.elems.clear()
        obj.epoch += 1
        return UNIT

    def eval_tasks(self, e: Tasks):
        total = 0
        for sp in e.spawns:
            try:
                v = self.eval(sp.body)
            except Trap as child_trap:
                # A trapped child cancels the rest of the scope and the scope
                # propagates a task panic after joining.
                raise Trap("TaskPanic", child_trap.kind)
            if not isinstance(v, int) or isinstance(v, bool):
                raise Trap("TypeError", "spawn body did not produce Int")
            total = check_i32(total + v, "task sum overflow")
        return total

    def eval_call(self, e: Call):
        f = self.funcs.get(e.name)
        if f is None:
            raise Trap("UnknownFunction", e.name)
        if self.call_depth > 512:
            raise Trap("CallDepth", e.name)
        self.call_depth += 1
        try:
            # Evaluate arguments in source order into parameter cells.
            cells: dict[str, Cell] = {}
            for param, arg in zip(f.params, e.args):
                if param.mode == "read":
                    if isinstance(arg, Var):
                        src = self.lookup(arg.name)
                        v = self.cell_value(src)
                        if isinstance(v, BufObj) and not v.alive:
                            raise Trap("UseAfterFree", "owner dropped")
                        cells[param.name] = Cell(v, False, False, False, f.name, 0)
                    else:
                        v = self.eval(arg)
                        if isinstance(v, BufObj) and not v.alive:
                            raise Trap("UseAfterFree", "owner dropped")
                        cells[param.name] = Cell(v, False, False, False, f.name, 0)
                elif param.mode == "mut":
                    if not isinstance(arg, Var):
                        raise Trap("TypeError", "mut argument must be variable")
                    src = self.lookup(arg.name)
                    if not src.mutable:
                        raise Trap("NotMutable", "mut argument not mutable")
                    obj = self.owned_buf(src)
                    cells[param.name] = Cell(obj, True, False, True, f.name, 0)
                elif param.mode == "take":
                    if isinstance(arg, Move):
                        v = self.eval_move(arg)
                    else:
                        v = self.eval(arg)
                    if not isinstance(v, BufObj):
                        raise Trap("TypeError", "take argument must be Buf")
                    if not v.alive:
                        raise Trap("UseAfterFree", "owner dropped")
                    cells[param.name] = Cell(v, False, True, False, f.name, 0)
            self.scopes.append(cells)
            try:
                ret = self.eval(f.body)
            finally:
                scope = self.scopes.pop()
                self.drop_scope(scope)
            return ret
        finally:
            self.call_depth -= 1

    # ---------------------------------------------------------------- driver

    def run(self, entry: str = "probe"):
        f = self.funcs.get(entry)
        if f is None:
            return {"status": "rejected", "reason": f"missing {entry}"}
        if f.params:
            return {"status": "rejected", "reason": "entry takes parameters"}
        self.scopes.append({})
        try:
            value = self.eval_call(Call(entry, [], nid=0))
            return {
                "status": "ok",
                "value": value if isinstance(value, int) and not isinstance(value, bool) else (1 if value is True else 0),
                "effects": list(self.effects),
                "steps": self.steps,
            }
        except Trap as trap:
            return {
                "status": "trap",
                "trap": trap.kind,
                "detail": trap.detail,
                "effects": list(self.effects),
                "steps": self.steps,
            }
        finally:
            while self.scopes:
                self.drop_scope(self.scopes.pop())


def interpret(program: Program, skip_check: bool = False):
    if not skip_check:
        diags = check_program(program)
        errors = [d for d in diags if d.code.startswith("C")]
        if errors:
            return {
                "status": "rejected",
                "diagnostics": [d.as_dict() for d in errors],
            }
    return Interpreter(program).run()


def main(argv=None):
    parser = argparse.ArgumentParser(description="Core Slime reference interpreter")
    parser.add_argument("file")
    parser.add_argument("--json", action="store_true")
    parser.add_argument("--no-check", action="store_true", help="bypass static rules (dynamic traps only)")
    args = parser.parse_args(argv)
    try:
        prog = parse_file(args.file)
    except CoreSyntaxError as exc:
        print(json.dumps({"status": "parse_error", "error": str(exc)}) if args.json else f"parse error: {exc}")
        return 2
    outcome = interpret(prog, skip_check=args.no_check)
    if args.json:
        print(json.dumps(outcome, indent=2))
    else:
        if outcome["status"] == "ok":
            print(f"ok {outcome['value']}")
        elif outcome["status"] == "trap":
            print(f"trap {outcome['trap']}: {outcome.get('detail','')}")
        else:
            print(json.dumps(outcome))
    if outcome["status"] == "ok":
        return 0
    return 1


if __name__ == "__main__":
    sys.exit(main())
