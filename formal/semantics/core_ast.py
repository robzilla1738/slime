"""Core Slime abstract syntax, S-expression reader and writer.

This module is deliberately independent of the Slime compiler.  Core Slime is
the small reference language described in CORE-SLIME.md; its only dependency
is the Python standard library.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Optional
import json

INT_MIN = -(2 ** 31)
INT_MAX = 2 ** 31 - 1

TYPES = ("Int", "Bool", "Unit", "Buf", "View", "MView")
EFFECTS = ("Clock", "Fs")


class CoreSyntaxError(ValueError):
    pass


# ---------------------------------------------------------------------------
# AST


@dataclass
class TypeRef:
    pass


@dataclass
class Expr:
    nid: int = field(default=0, kw_only=True)


@dataclass
class IntLit(Expr):
    value: int = 0


@dataclass
class BoolLit(Expr):
    value: bool = False


@dataclass
class Var(Expr):
    name: str = ""
    binding: Any = field(default=None, repr=False, compare=False)


@dataclass
class Do(Expr):
    exprs: list[Expr] = field(default_factory=list)


@dataclass
class Let(Expr):
    name: str = ""
    mutable: bool = False
    init: Expr = None
    body: Expr = None
    binding: Any = field(default=None, repr=False, compare=False)


@dataclass
class If(Expr):
    cond: Expr = None
    then: Expr = None
    els: Expr = None


@dataclass
class Assert(Expr):
    cond: Expr = None


@dataclass
class BinOp(Expr):
    op: str = ""
    left: Expr = None
    right: Expr = None


@dataclass
class BufNew(Expr):
    pass


@dataclass
class Len(Expr):
    target: Expr = None


@dataclass
class Get(Expr):
    target: Expr = None
    index: Expr = None


@dataclass
class Set(Expr):
    target: Expr = None
    index: Expr = None
    value: Expr = None


@dataclass
class Push(Expr):
    target: Expr = None
    value: Expr = None


@dataclass
class Clear(Expr):
    target: Expr = None


@dataclass
class View(Expr):
    target: Expr = None


@dataclass
class MView(Expr):
    target: Expr = None


@dataclass
class Move(Expr):
    target: Expr = None


@dataclass
class Call(Expr):
    name: str = ""
    args: list[Expr] = field(default_factory=list)


@dataclass
class Clock(Expr):
    pass


@dataclass
class Spawn:
    body: Expr = None


@dataclass
class Tasks(Expr):
    limit: Optional[int] = None
    spawns: list[Spawn] = field(default_factory=list)


@dataclass
class Param:
    name: str
    ty: str
    mode: str = "read"  # read | mut | take


@dataclass
class Func:
    name: str
    params: list[Param]
    ret: str
    body: Expr
    uses: Optional[list[str]] = None  # None = omitted (inferred for private)
    public: bool = False
    from_param: Optional[str] = None
    line: int = 0


@dataclass
class Program:
    funcs: list[Func] = field(default_factory=list)

    def by_name(self) -> dict[str, Func]:
        return {f.name: f for f in self.funcs}

    def entry(self) -> Func:
        for f in self.funcs:
            if f.name == "probe":
                return f
        raise CoreSyntaxError("program has no probe entry function")


# ---------------------------------------------------------------------------
# Parser


@dataclass
class Atom:
    text: str
    line: int


class Reader:
    def __init__(self, text: str):
        self.text = text
        self.i = 0
        self.line = 1
        self.items: list[Any] = []
        self.nid = 0
        self._tokenize()
        self.pos = 0

    def _tokenize(self) -> None:
        text = self.text
        i = 0
        line = 1
        n = len(text)
        while i < n:
            c = text[i]
            if c == "\n":
                line += 1
                i += 1
            elif c in " \t\r":
                i += 1
            elif c == ";":
                while i < n and text[i] != "\n":
                    i += 1
            elif c == "/" and i + 1 < n and text[i + 1] == "/":
                while i < n and text[i] != "\n":
                    i += 1
            elif c in "()":
                self.items.append(None if c == "(" else ")")
                self.items[-1] = ("(", line) if c == "(" else (")", line)
                i += 1
            else:
                j = i
                while j < n and text[j] not in " \t\r\n()":
                    if text[j] == ";":
                        break
                    j += 1
                self.items.append(Atom(text[i:j], line))
                i = j
        self.i = 0

    def peek(self):
        if self.pos >= len(self.items):
            return None
        return self.items[self.pos]

    def next(self):
        item = self.peek()
        if item is None:
            raise CoreSyntaxError("unexpected end of input")
        self.pos += 1
        return item

    def expect_lparen(self):
        item = self.next()
        if item != ("(", item[1]) or not isinstance(item, tuple):
            raise CoreSyntaxError("expected '('")
        return item[1]

    def parse_datum(self):
        item = self.next()
        if isinstance(item, Atom):
            return item
        if item[0] == "(":
            line = item[1]
            out = []
            while True:
                nxt = self.peek()
                if nxt is None:
                    raise CoreSyntaxError(f"unclosed '(' at line {line}")
                if isinstance(nxt, tuple) and nxt[0] == ")":
                    self.pos += 1
                    return out
                out.append(self.parse_datum())
        if item == ")":
            raise CoreSyntaxError(f"unexpected ')' at line {item[1]}")

    def fresh(self) -> int:
        self.nid += 1
        return self.nid

    def parse_program(self) -> Program:
        data = self.parse_datum()
        if self.peek() is not None:
            raise CoreSyntaxError("trailing input after program")
        if not isinstance(data, list) or not data or not atom_is(data[0], "program"):
            raise CoreSyntaxError("expected (program ...)")
        funcs = []
        for form in data[1:]:
            funcs.append(self.parse_func(form))
        prog = Program(funcs)
        prog.check_shapes()
        return prog


    def parse_func(self, form) -> Func:
        if not isinstance(form, list) or not form:
            raise CoreSyntaxError("expected function form")
        public = False
        head = form[0]
        line = getattr(head, "line", 0)
        if atom_is(head, "pub"):
            public = True
            form = form[1:]
            if not form or not atom_is(form[0], "fn"):
                raise CoreSyntaxError("expected (pub fn ...)")
            head = form[0]
            line = getattr(head, "line", line)
        if not atom_is(head, "fn"):
            raise CoreSyntaxError("expected fn")
        if len(form) < 5:
            raise CoreSyntaxError("function form needs name, params, arrow, type and body")
        name = atom_text(form[1])
        params_datum = form[2]
        if not isinstance(params_datum, list):
            raise CoreSyntaxError(f"parameters of {name} must be a list")
        params = []
        for p in params_datum:
            if not isinstance(p, list) or len(p) not in (2, 3):
                raise CoreSyntaxError(f"bad parameter in {name}")
            if len(p) == 2:
                mode, pname, pty = "read", atom_text(p[0]), atom_text(p[1])
            else:
                mode, pname, pty = atom_text(p[0]), atom_text(p[1]), atom_text(p[2])
                if mode not in ("mut", "take"):
                    raise CoreSyntaxError(f"bad parameter mode {mode!r} in {name}")
            if pty not in TYPES:
                raise CoreSyntaxError(f"unknown type {pty!r} in {name}")
            if pname in [q.name for q in params]:
                raise CoreSyntaxError(f"duplicate parameter {pname} in {name}")
            params.append(Param(pname, pty, mode))
        if not atom_is(form[3], "->"):
            raise CoreSyntaxError(f"missing -> in {name}")
        ret = atom_text(form[4])
        if ret not in TYPES:
            raise CoreSyntaxError(f"unknown return type {ret!r} in {name}")
        idx = 5
        uses: Optional[list[str]] = None
        from_param: Optional[str] = None
        while idx < len(form) - 1 and isinstance(form[idx], list) and form[idx]:
            clause = form[idx]
            if atom_is(clause[0], "from"):
                if len(clause) != 2:
                    raise CoreSyntaxError(f"bad from clause in {name}")
                from_param = atom_text(clause[1])
            elif atom_is(clause[0], "uses"):
                effects = []
                for e in clause[1:]:
                    ename = atom_text(e)
                    if ename not in EFFECTS:
                        raise CoreSyntaxError(f"unknown effect {ename!r} in {name}")
                    if ename not in effects:
                        effects.append(ename)
                uses = effects
            else:
                raise CoreSyntaxError(f"unknown function clause in {name}")
            idx += 1
        if idx != len(form) - 1:
            raise CoreSyntaxError(f"function {name} needs exactly one body expression")
        body = self.parse_expr(form[idx])
        return Func(name, params, ret, body, uses, public, from_param, line)

    def parse_expr(self, datum) -> Expr:
        if isinstance(datum, Atom):
            text = datum.text
            if text == "true":
                return BoolLit(True, nid=self.fresh())
            if text == "false":
                return BoolLit(False, nid=self.fresh())
            try:
                value = int(text, 0)
            except ValueError:
                if not is_ident(text):
                    raise CoreSyntaxError(f"bad atom {text!r} at line {datum.line}")
                return Var(text, nid=self.fresh())
            if not (INT_MIN <= value <= INT_MAX):
                raise CoreSyntaxError(f"integer literal out of i32 range: {text}")
            return IntLit(value, nid=self.fresh())
        if not isinstance(datum, list) or not datum:
            raise CoreSyntaxError("expected expression list")
        head = atom_text(datum[0])
        nid = self.fresh()
        args = datum[1:]
        if head == "do":
            if not args:
                raise CoreSyntaxError("do needs at least one expression")
            return Do([self.parse_expr(a) for a in args], nid=nid)
        if head == "let":
            if len(args) == 4 and atom_is(args[0], "mut"):
                mutable = True
                name = atom_text(args[1])
                init, body = args[2], args[3]
            elif len(args) == 3:
                mutable = False
                name = atom_text(args[0])
                init, body = args[1], args[2]
            else:
                raise CoreSyntaxError("let expects (let [mut] name init body)")
            if not is_ident(name):
                raise CoreSyntaxError(f"bad binding name {name!r}")
            return Let(name, mutable, self.parse_expr(init), self.parse_expr(body), nid=nid)
        if head == "if":
            if len(args) != 3:
                raise CoreSyntaxError("if expects condition, then and else")
            return If(*(self.parse_expr(a) for a in args), nid=nid)
        if head == "assert":
            if len(args) != 1:
                raise CoreSyntaxError("assert expects one expression")
            return Assert(self.parse_expr(args[0]), nid=nid)
        if head in ("add", "sub", "mul", "div", "eq", "lt", "le"):
            if len(args) != 2:
                raise CoreSyntaxError(f"{head} expects two expressions")
            return BinOp(head, self.parse_expr(args[0]), self.parse_expr(args[1]), nid=nid)
        if head == "buf":
            if args:
                raise CoreSyntaxError("buf takes no arguments")
            return BufNew(nid=nid)
        if head == "len":
            if len(args) != 1:
                raise CoreSyntaxError("len expects one expression")
            return Len(self.parse_expr(args[0]), nid=nid)
        if head == "get":
            if len(args) != 2:
                raise CoreSyntaxError("get expects target and index")
            return Get(self.parse_expr(args[0]), self.parse_expr(args[1]), nid=nid)
        if head == "set!":
            if len(args) != 3:
                raise CoreSyntaxError("set! expects target, index and value")
            return Set(*(self.parse_expr(a) for a in args), nid=nid)
        if head == "push!":
            if len(args) != 2:
                raise CoreSyntaxError("push! expects target and value")
            return Push(self.parse_expr(args[0]), self.parse_expr(args[1]), nid=nid)
        if head == "clear!":
            if len(args) != 1:
                raise CoreSyntaxError("clear! expects target")
            return Clear(self.parse_expr(args[0]), nid=nid)
        if head == "view":
            if len(args) != 1:
                raise CoreSyntaxError("view expects target")
            return View(self.parse_expr(args[0]), nid=nid)
        if head == "mview":
            if len(args) != 1:
                raise CoreSyntaxError("mview expects target")
            return MView(self.parse_expr(args[0]), nid=nid)
        if head == "move":
            if len(args) != 1:
                raise CoreSyntaxError("move expects target")
            return Move(self.parse_expr(args[0]), nid=nid)
        if head == "call":
            if not args:
                raise CoreSyntaxError("call expects function name")
            cname = atom_text(args[0])
            return Call(cname, [self.parse_expr(a) for a in args[1:]], nid=nid)
        if head == "clock":
            if args:
                raise CoreSyntaxError("clock takes no arguments")
            return Clock(nid=nid)
        if head == "tasks":
            limit = None
            idx = 0
            if args and isinstance(args[0], list) and args[0] and atom_is(args[0][0], "max"):
                if len(args[0]) != 2:
                    raise CoreSyntaxError("bad tasks max clause")
                raw = atom_text(args[0][1])
                try:
                    limit = int(raw, 0)
                except ValueError:
                    raise CoreSyntaxError("tasks max must be an integer literal")
                idx = 1
            spawns = []
            for a in args[idx:]:
                if not (isinstance(a, list) and len(a) == 2 and atom_is(a[0], "spawn")):
                    raise CoreSyntaxError("tasks expects (spawn expr) forms")
                spawns.append(Spawn(self.parse_expr(a[1])))
            return Tasks(limit, spawns, nid=nid)
        raise CoreSyntaxError(f"unknown expression head {head!r}")


def is_ident(text: str) -> bool:
    if not text:
        return False
    if text[0].isdigit() or text[0] in "+-":
        return False
    return all(c.isalnum() or c in "_-!?" for c in text)


def atom_text(datum) -> str:
    if not isinstance(datum, Atom):
        raise CoreSyntaxError("expected atom")
    return datum.text


def atom_is(datum, text: str) -> bool:
    return isinstance(datum, Atom) and datum.text == text


def parse(text: str) -> Program:
    prog = Reader(text).parse_program()
    assign_nids(prog)
    return prog


def parse_file(path: str) -> Program:
    with open(path, encoding="utf-8") as handle:
        return parse(handle.read())


def assign_nids(program: Program) -> None:
    """Assign strictly increasing source-order node numbers (pre-order)."""
    counter = [0]

    def visit(e: Expr) -> None:
        counter[0] += 1
        e.nid = counter[0]
        if isinstance(e, Do):
            for x in e.exprs:
                visit(x)
        elif isinstance(e, Let):
            visit(e.init)
            visit(e.body)
        elif isinstance(e, If):
            visit(e.cond)
            visit(e.then)
            visit(e.els)
        elif isinstance(e, Assert):
            visit(e.cond)
        elif isinstance(e, BinOp):
            visit(e.left)
            visit(e.right)
        elif isinstance(e, Len):
            visit(e.target)
        elif isinstance(e, Get):
            visit(e.target)
            visit(e.index)
        elif isinstance(e, Set):
            visit(e.target)
            visit(e.index)
            visit(e.value)
        elif isinstance(e, Push):
            visit(e.target)
            visit(e.value)
        elif isinstance(e, Clear):
            visit(e.target)
        elif isinstance(e, (View, MView, Move)):
            visit(e.target)
        elif isinstance(e, Call):
            for a in e.args:
                visit(a)
        elif isinstance(e, Tasks):
            for s in e.spawns:
                visit(s.body)

    for f in program.funcs:
        visit(f.body)


# ---------------------------------------------------------------------------
# Shape checks independent of types


def _check_shapes(self) -> None:
    names = set()
    for f in self.funcs:
        if f.name in names:
            raise CoreSyntaxError(f"duplicate function {f.name}")
        names.add(f.name)
    if "probe" not in names:
        raise CoreSyntaxError("program needs a probe entry function")


Program.check_shapes = _check_shapes


# ---------------------------------------------------------------------------
# Printer


def render_atom(atom) -> str:
    if isinstance(atom, str):
        return atom
    if isinstance(atom, int):
        return str(atom)
    if isinstance(atom, bool):
        return "true" if atom else "false"
    raise TypeError(atom)


def render_func(f: Func, indent: int = 0) -> str:
    pad = " " * indent
    params = " ".join(
        f"({p.name} {p.ty})" if p.mode == "read" else f"({p.mode} {p.name} {p.ty})"
        for p in f.params
    )
    clause = ""
    if f.from_param:
        clause += f" (from {f.from_param})"
    if f.uses is not None:
        clause += " (uses" + (" " + " ".join(f.uses) if f.uses else "") + ")"
    head = "(pub fn" if f.public else "(fn"
    return f"{pad}{head} {f.name} ({params}) -> {f.ret}{clause}\n{render_expr(f.body, indent + 2)})"


def render_expr(e: Expr, indent: int = 0) -> str:
    pad = " " * indent
    if isinstance(e, IntLit):
        return f"{pad}{e.value}"
    if isinstance(e, BoolLit):
        return f"{pad}{'true' if e.value else 'false'}"
    if isinstance(e, Var):
        return f"{pad}{e.name}"
    if isinstance(e, Do):
        return f"{pad}(do\n" + "\n".join(render_expr(x, indent + 2) for x in e.exprs) + ")"
    if isinstance(e, Let):
        m = "mut " if e.mutable else ""
        return (
            f"{pad}(let {m}{e.name}\n"
            f"{render_expr(e.init, indent + 2)}\n"
            f"{render_expr(e.body, indent + 2)})"
        )
    if isinstance(e, If):
        return (
            f"{pad}(if\n{render_expr(e.cond, indent + 2)}\n"
            f"{render_expr(e.then, indent + 2)}\n"
            f"{render_expr(e.els, indent + 2)})"
        )
    if isinstance(e, Assert):
        return f"{pad}(assert\n{render_expr(e.cond, indent + 2)})"
    if isinstance(e, BinOp):
        return f"{pad}({e.op} {render_expr(e.left, 0)} {render_expr(e.right, 0)})"
    if isinstance(e, BufNew):
        return f"{pad}(buf)"
    if isinstance(e, Len):
        return f"{pad}(len {render_expr(e.target, 0)})"
    if isinstance(e, Get):
        return f"{pad}(get {render_expr(e.target, 0)} {render_expr(e.index, 0)})"
    if isinstance(e, Set):
        return (
            f"{pad}(set! {render_expr(e.target, 0)} {render_expr(e.index, 0)} "
            f"{render_expr(e.value, 0)})"
        )
    if isinstance(e, Push):
        return f"{pad}(push! {render_expr(e.target, 0)} {render_expr(e.value, 0)})"
    if isinstance(e, Clear):
        return f"{pad}(clear! {render_expr(e.target, 0)})"
    if isinstance(e, View):
        return f"{pad}(view {render_expr(e.target, 0)})"
    if isinstance(e, MView):
        return f"{pad}(mview {render_expr(e.target, 0)})"
    if isinstance(e, Move):
        return f"{pad}(move {render_expr(e.target, 0)})"
    if isinstance(e, Call):
        args = " ".join(render_expr(a, 0) for a in e.args)
        return f"{pad}(call {e.name}{' ' + args if args else ''})"
    if isinstance(e, Clock):
        return f"{pad}(clock)"
    if isinstance(e, Tasks):
        lim = f" (max {e.limit})" if e.limit is not None else ""
        s = " ".join(f"(spawn {render_expr(x.body, 0)})" for x in e.spawns)
        return f"{pad}(tasks{lim}{' ' + s if s else ''})"
    raise TypeError(type(e))


def render_program(p: Program) -> str:
    return "(program\n" + "\n".join(render_func(f, 2) for f in p.funcs) + ")\n"


# ---------------------------------------------------------------------------
# JSON interchange (for reports and Lean bridge)


def expr_to_json(e: Expr) -> Any:
    if isinstance(e, IntLit):
        return {"k": "int", "v": e.value}
    if isinstance(e, BoolLit):
        return {"k": "bool", "v": e.value}
    if isinstance(e, Var):
        return {"k": "var", "v": e.name}
    if isinstance(e, Do):
        return {"k": "do", "args": [expr_to_json(x) for x in e.exprs]}
    if isinstance(e, Let):
        return {
            "k": "let",
            "mut": e.mutable,
            "name": e.name,
            "init": expr_to_json(e.init),
            "body": expr_to_json(e.body),
        }
    if isinstance(e, If):
        return {
            "k": "if",
            "cond": expr_to_json(e.cond),
            "then": expr_to_json(e.then),
            "els": expr_to_json(e.els),
        }
    if isinstance(e, Assert):
        return {"k": "assert", "cond": expr_to_json(e.cond)}
    if isinstance(e, BinOp):
        return {"k": e.op, "l": expr_to_json(e.left), "r": expr_to_json(e.right)}
    if isinstance(e, BufNew):
        return {"k": "buf"}
    if isinstance(e, Len):
        return {"k": "len", "t": expr_to_json(e.target)}
    if isinstance(e, Get):
        return {"k": "get", "t": expr_to_json(e.target), "i": expr_to_json(e.index)}
    if isinstance(e, Set):
        return {
            "k": "set",
            "t": expr_to_json(e.target),
            "i": expr_to_json(e.index),
            "v": expr_to_json(e.value),
        }
    if isinstance(e, Push):
        return {"k": "push", "t": expr_to_json(e.target), "v": expr_to_json(e.value)}
    if isinstance(e, Clear):
        return {"k": "clear", "t": expr_to_json(e.target)}
    if isinstance(e, View):
        return {"k": "view", "t": expr_to_json(e.target)}
    if isinstance(e, MView):
        return {"k": "mview", "t": expr_to_json(e.target)}
    if isinstance(e, Move):
        return {"k": "move", "t": expr_to_json(e.target)}
    if isinstance(e, Call):
        return {"k": "call", "name": e.name, "args": [expr_to_json(a) for a in e.args]}
    if isinstance(e, Clock):
        return {"k": "clock"}
    if isinstance(e, Tasks):
        return {
            "k": "tasks",
            "limit": e.limit,
            "spawns": [expr_to_json(s.body) for s in e.spawns],
        }
    raise TypeError(type(e))


def program_to_json(p: Program) -> Any:
    return {
        "funcs": [
            {
                "name": f.name,
                "params": [{"name": q.name, "ty": q.ty, "mode": q.mode} for q in f.params],
                "ret": f.ret,
                "uses": f.uses,
                "public": f.public,
                "from": f.from_param,
                "body": expr_to_json(f.body),
            }
            for f in p.funcs
        ]
    }


# ---------------------------------------------------------------------------
# Builder helpers used by the generator (allocation of nids in source order)


class Build:
    """Small builder that assigns increasing source-order nids like the parser."""

    def __init__(self) -> None:
        self.nid = 0

    def n(self) -> int:
        self.nid += 1
        return self.nid

    def int(self, v: int) -> IntLit:
        return IntLit(v, nid=self.n())

    def bool(self, v: bool) -> BoolLit:
        return BoolLit(v, nid=self.n())

    def var(self, name: str) -> Var:
        return Var(name, nid=self.n())

    def do(self, *exprs: Expr) -> Do:
        return Do(list(exprs), nid=self.n())

    def let(self, name: str, init: Expr, body: Expr, mutable: bool = False) -> Let:
        # Match parser pre-order: Let node allocated before children.
        node = Let(name, mutable, init, body, nid=self.n())
        return node

    def let_seq(self, name: str, init: Expr, body: Expr, mutable: bool = False) -> Let:
        # A builder convenience that assigns nids to children before the wrapper;
        # only relative order matters, and this keeps each statement monotone.
        return Let(name, mutable, init, body, nid=self.nid + 1) if False else Let(
            name, mutable, init, body, nid=self.n()
        )

    def if_(self, cond: Expr, then: Expr, els: Expr) -> If:
        return If(cond, then, els, nid=self.n())

    def assert_(self, cond: Expr) -> Assert:
        return Assert(cond, nid=self.n())

    def binop(self, op: str, left: Expr, right: Expr) -> BinOp:
        return BinOp(op, left, right, nid=self.n())

    def buf(self) -> BufNew:
        return BufNew(nid=self.n())

    def len(self, target: Expr) -> Len:
        return Len(target, nid=self.n())

    def get(self, target: Expr, index: Expr) -> Get:
        return Get(target, index, nid=self.n())

    def set_(self, target: Expr, index: Expr, value: Expr) -> Set:
        return Set(target, index, value, nid=self.n())

    def push(self, target: Expr, value: Expr) -> Push:
        return Push(target, value, nid=self.n())

    def clear(self, target: Expr) -> Clear:
        return Clear(target, nid=self.n())

    def view(self, target: Expr) -> View:
        return View(target, nid=self.n())

    def mview(self, target: Expr) -> MView:
        return MView(target, nid=self.n())

    def move(self, target: Expr) -> Move:
        return Move(target, nid=self.n())

    def call(self, name: str, *args: Expr) -> Call:
        return Call(name, list(args), nid=self.n())

    def clock(self) -> Clock:
        return Clock(nid=self.n())

    def tasks(self, spawns: list[Expr], limit: Optional[int] = None) -> Tasks:
        return Tasks(limit, [Spawn(e) for e in spawns], nid=self.n())


def dump_json_expr(e: Expr) -> str:
    return json.dumps(expr_to_json(e), separators=(",", ":"))
