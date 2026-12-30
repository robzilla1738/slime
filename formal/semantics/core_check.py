"""Static rules for Core Slime: types, ownership, loans, effects and tasks.

The checker is intentionally small, path-insensitive and written from the
written rules in CORE-SLIME.md.  It shares no code with the Slime compiler.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Optional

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
    Tasks,
    Var,
    View,
)

# Core error codes.  CORE-SLIME.md maps them to the corresponding Slime
# diagnostic families; the checker never imports Slime code.
C_TYPE = "C0100"
C_UNKNOWN = "C0101"
C_ARITY = "C0102"
C_NOT_MUTABLE = "C0103"
C_OWNERSHIP_FORM = "C0104"
C_USE_AFTER_MOVE = "C0201"
C_LOAN_CONFLICT = "C0202"
C_VIEW_ESCAPE = "C0203"
C_MISSING_EFFECT = "C0301"
C_UNDERDECLARED_EFFECT = "C0302"
C_UNSUPPORTED_EFFECT = "C0303"
C_TASK_CAPTURE = "C0401"
C_BAD_TASK_LIMIT = "C0402"
C_BAD_SIGNATURE = "C0105"

LOAN_VIEW = "view"
LOAN_MVIEW = "mview"

SUPPORTED_EFFECTS = {"Clock"}


@dataclass
class Diag:
    code: str
    message: str
    func: str = ""
    nid: int = 0

    def as_dict(self):
        return {
            "code": self.code,
            "message": self.message,
            "func": self.func,
            "nid": self.nid,
        }


@dataclass
class Loan:
    owner: "Binding"
    holder: "Binding"
    kind: str
    start: int


@dataclass
class Event:
    pos: int
    kind: str  # mutate | mut_borrow | shared_borrow | move
    binding: "Binding"
    exclude_holder: Optional["Binding"] = None
    end: Optional[int] = None


@dataclass
class Binding:
    bid: int
    name: str
    ty: str
    mutable: bool
    owned: bool
    writable: bool
    mode: str
    func: str
    depth: int
    def_nid: int
    uses: list[int] = field(default_factory=list)
    loans: list[Loan] = field(default_factory=list)
    uses_after: list[int] = field(default_factory=list)
    holder_loan: Optional[Loan] = None


BUILTINS = {
    "add",
    "sub",
    "mul",
    "div",
    "eq",
    "lt",
    "le",
    "len",
    "get",
    "set!",
    "push!",
    "clear!",
    "view",
    "mview",
    "move",
    "buf",
    "if",
    "assert",
    "do",
    "let",
    "call",
    "clock",
    "tasks",
}


def expr_max_nid(e: Expr) -> int:
    best = e.nid
    if isinstance(e, Do):
        for x in e.exprs:
            best = max(best, expr_max_nid(x))
    elif isinstance(e, Let):
        best = max(best, expr_max_nid(e.init), expr_max_nid(e.body))
    elif isinstance(e, If):
        best = max(best, expr_max_nid(e.cond), expr_max_nid(e.then), expr_max_nid(e.els))
    elif isinstance(e, Assert):
        best = max(best, expr_max_nid(e.cond))
    elif isinstance(e, BinOp):
        best = max(best, expr_max_nid(e.left), expr_max_nid(e.right))
    elif isinstance(e, Len):
        best = max(best, expr_max_nid(e.target))
    elif isinstance(e, Get):
        best = max(best, expr_max_nid(e.target), expr_max_nid(e.index))
    elif isinstance(e, Set):
        best = max(best, expr_max_nid(e.target), expr_max_nid(e.index), expr_max_nid(e.value))
    elif isinstance(e, Push):
        best = max(best, expr_max_nid(e.target), expr_max_nid(e.value))
    elif isinstance(e, Clear):
        best = max(best, expr_max_nid(e.target))
    elif isinstance(e, (View, MView, Move)):
        best = max(best, expr_max_nid(e.target))
    elif isinstance(e, Call):
        for a in e.args:
            best = max(best, expr_max_nid(a))
    elif isinstance(e, Tasks):
        for sp in e.spawns:
            best = max(best, expr_max_nid(sp.body))
    return best


class FunctionChecker:
    def __init__(self, checker: "Checker", func: Func):
        self.chk = checker
        self.func = func
        self.diags: list[Diag] = []
        self.bindings: list[Binding] = []
        self.loans: list[Loan] = []
        self.events: list[Event] = []
        self.scopes: list[dict[str, Binding]] = []

    def error(self, code: str, message: str, nid: int = 0):
        self.diags.append(Diag(code, message, self.func.name, nid))

    def lookup(self, name: str) -> Optional[Binding]:
        for scope in reversed(self.scopes):
            if name in scope:
                return scope[name]
        return None

    def bind(self, binding: Binding):
        self.bindings.append(binding)
        self.scopes[-1][binding.name] = binding
        return binding

    def new_binding(
        self,
        name: str,
        ty: str,
        mutable: bool,
        owned: bool,
        writable: bool,
        mode: str,
        depth: int,
        def_nid: int,
    ) -> Binding:
        bid = len(self.chk.all_bindings)
        b = Binding(
            bid,
            name,
            ty,
            mutable,
            owned,
            writable,
            mode,
            self.func.name,
            depth,
            def_nid,
        )
        self.chk.all_bindings.append(b)
        return b

    def check(self):
        f = self.func
        if f.ret not in ("Int", "Bool", "Unit", "Buf", "View"):
            self.error(C_BAD_SIGNATURE, f"unsupported return type {f.ret}", 0)
        for p in f.params:
            if p.mode == "read" and p.ty not in ("Int", "Bool", "Buf", "View"):
                self.error(C_BAD_SIGNATURE, f"unsupported parameter type {p.ty} for {p.name}", 0)
            if p.mode in ("mut", "take") and p.ty != "Buf":
                self.error(C_BAD_SIGNATURE, f"{p.mode} parameter {p.name} must have type Buf", 0)
        if f.ret == "View":
            if not f.from_param:
                self.error(C_VIEW_ESCAPE, "a function returning View needs a (from p) clause", 0)
            elif f.from_param not in [p.name for p in f.params]:
                self.error(C_VIEW_ESCAPE, f"from names unknown parameter {f.from_param}", 0)
            else:
                p = next(p for p in f.params if p.name == f.from_param)
                if p.ty not in ("Buf", "View"):
                    self.error(C_VIEW_ESCAPE, f"from parameter {p.name} must be Buf or View", 0)
        if f.name == "probe":
            if f.params:
                self.error(C_BAD_SIGNATURE, "probe must take no parameters", 0)
            if f.ret != "Int":
                self.error(C_BAD_SIGNATURE, "probe must return Int", 0)
        self.scopes.append({})
        for p in f.params:
            owned = p.mode == "take"
            mutable = p.mode == "mut"
            writable = p.mode == "mut" and p.ty == "Buf"
            self.bind(
                self.new_binding(
                    p.name,
                    p.ty,
                    mutable,
                    owned,
                    writable,
                    p.mode,
                    0,
                    self.next_def_nid(),
                )
            )
        if f.ret == "View":
            # Validate the returned view directly: it must be the named
            # parameter or a view of that parameter, with no local escape.
            p = next((x for x in f.params if x.name == f.from_param), None)
            body = f.body
            if p is not None:
                if isinstance(body, Var):
                    b = self.lookup(body.name)
                    if b is None:
                        self.error(C_UNKNOWN, f"unknown name {body.name!r}", body.nid)
                    elif body.name != p.name:
                        self.error(C_VIEW_ESCAPE, "returned view must come from the from parameter", body.nid)
                    else:
                        b.uses.append(body.nid)
                        body.binding = b
                    ty = b.ty if b else None
                    if ty is not None and ty != f.ret:
                        self.error(C_TYPE, f"return type mismatch: expected {f.ret}, got {ty}", body.nid)
                elif isinstance(body, View) and isinstance(body.target, Var):
                    if body.target.name != p.name:
                        self.error(C_VIEW_ESCAPE, "returned view must borrow the from parameter", body.nid)
                    b = self.lookup(body.target.name)
                    if b is None:
                        self.error(C_UNKNOWN, f"unknown name {body.target.name!r}", body.nid)
                    else:
                        if b.ty != "Buf":
                            self.error(C_TYPE, "view expects a Buf", body.nid)
                        b.uses.append(body.target.nid)
                        body.target.binding = b
                    if p.ty != "Buf":
                        self.error(C_VIEW_ESCAPE, "view of a from parameter requires a Buf parameter", body.nid)
                else:
                    self.error(C_VIEW_ESCAPE, "returned view must be the from parameter or view of it", body.nid)
        else:
            ty = self.check_expr(f.body, depth=0, consuming=(f.ret == "Buf"))
            if ty is not None and ty != f.ret:
                self.error(C_TYPE, f"return type mismatch: expected {f.ret}, got {ty}", f.body.nid)
            if f.ret == "Buf" and ty == "Buf":
                if not self.produces_owned(f.body):
                    self.error(C_OWNERSHIP_FORM, "returned Buf must be moved or freshly constructed", f.body.nid)
        self.scopes.pop()
        self.post_checks()
        return self.diags

    def next_def_nid(self) -> int:
        return 0

    def produces_owned(self, e: Expr) -> bool:
        """True when expression evaluation yields a freshly owned or moved Buf."""
        if isinstance(e, (Move, BufNew)):
            return True
        if isinstance(e, Call):
            sig = self.chk.sigs.get(e.name)
            return sig is not None and sig.ret == "Buf"
        if isinstance(e, Let):
            return self.produces_owned(e.body)
        if isinstance(e, Do):
            return bool(e.exprs) and self.produces_owned(e.exprs[-1])
        if isinstance(e, If):
            return self.produces_owned(e.then) and self.produces_owned(e.els)
        return False

    # ------------------------------------------------------------------ expr

    def check_expr(
        self,
        e: Expr,
        depth: int,
        consuming: bool,
        loan_init: bool = False,
    ) -> Optional[str]:
        if isinstance(e, IntLit):
            return "Int"
        if isinstance(e, BoolLit):
            return "Bool"
        if isinstance(e, Var):
            b = self.lookup(e.name)
            if b is None:
                self.error(C_UNKNOWN, f"unknown name {e.name!r}", e.nid)
                return None
            self.use_var(e, b, depth)
            return b.ty
        if isinstance(e, Do):
            if not e.exprs:
                self.error(C_TYPE, "do needs an expression", e.nid)
                return None
            last = None
            for i, x in enumerate(e.exprs):
                is_last = i == len(e.exprs) - 1
                ty = self.check_expr(x, depth, consuming=consuming if is_last else False)
                if not is_last:
                    if ty in ("Buf", "View", "MView"):
                        self.error(
                            C_OWNERSHIP_FORM,
                            "discarded non-final expression cannot hold an owned or borrowed value",
                            x.nid,
                        )
                    last = ty
                else:
                    last = ty
            return last
        if isinstance(e, Let):
            return self.check_let(e, depth, consuming)
        if isinstance(e, If):
            cty = self.check_expr(e.cond, depth, consuming=False)
            if cty is not None and cty != "Bool":
                self.error(C_TYPE, "if condition must be Bool", e.cond.nid)
            tty = self.check_expr(e.then, depth, consuming=consuming)
            ety = self.check_expr(e.els, depth, consuming=consuming)
            if tty is not None and ety is not None and tty != ety:
                self.error(C_TYPE, f"if branches differ: {tty} vs {ety}", e.nid)
                return None
            return tty if tty is not None else ety
        if isinstance(e, Assert):
            cty = self.check_expr(e.cond, depth, consuming=False)
            if cty is not None and cty != "Bool":
                self.error(C_TYPE, "assert condition must be Bool", e.cond.nid)
            return "Unit"
        if isinstance(e, BinOp):
            lty = self.check_expr(e.left, depth, consuming=False)
            rty = self.check_expr(e.right, depth, consuming=False)
            if e.op in ("add", "sub", "mul", "div"):
                if lty is not None and lty != "Int":
                    self.error(C_TYPE, f"{e.op} needs Int", e.left.nid)
                if rty is not None and rty != "Int":
                    self.error(C_TYPE, f"{e.op} needs Int", e.right.nid)
                return "Int"
            if lty is not None and lty != "Int":
                self.error(C_TYPE, f"{e.op} needs Int", e.left.nid)
            if rty is not None and rty != "Int":
                self.error(C_TYPE, f"{e.op} needs Int", e.right.nid)
            return "Bool"
        if isinstance(e, BufNew):
            return "Buf"
        if isinstance(e, Len):
            ty = self.check_expr(e.target, depth, consuming=False)
            if ty is not None and ty not in ("Buf", "View", "MView"):
                self.error(C_TYPE, "len expects Buf, View or MView", e.target.nid)
            elif isinstance(e.target, Var) and e.target.binding is not None:
                if e.target.binding.ty == "Buf":
                    self.events.append(Event(e.nid, "read", e.target.binding))
                elif e.target.binding.ty == "MView":
                    e.target.binding.uses.append(expr_max_nid(e))
            return "Int"
        if isinstance(e, Get):
            ty = self.check_expr(e.target, depth, consuming=False)
            if ty is not None and ty not in ("Buf", "View", "MView"):
                self.error(C_TYPE, "get expects Buf, View or MView", e.target.nid)
            ity = self.check_expr(e.index, depth, consuming=False)
            if ity is not None and ity != "Int":
                self.error(C_TYPE, "get index must be Int", e.index.nid)
            if isinstance(e.target, Var) and e.target.binding is not None:
                if e.target.binding.ty == "Buf":
                    self.events.append(Event(e.nid, "read", e.target.binding))
                elif e.target.binding.ty == "MView":
                    e.target.binding.uses.append(expr_max_nid(e))
            return "Int"
        if isinstance(e, Set):
            return self.check_set(e, depth)
        if isinstance(e, Push):
            b = self.check_mutable_target(e.target, depth, e.nid, "push!")
            if b is not None:
                self.events.append(Event(e.nid, "mutate", b))
            vty = self.check_expr(e.value, depth, consuming=False)
            if vty is not None and vty != "Int":
                self.error(C_TYPE, "push! value must be Int", e.value.nid)
            return "Unit"
        if isinstance(e, Clear):
            b = self.check_mutable_target(e.target, depth, e.nid, "clear!")
            if b is not None:
                self.events.append(Event(e.nid, "mutate", b))
            return "Unit"
        if isinstance(e, View):
            self.error(C_OWNERSHIP_FORM, "view must be used as a let initializer or returned view", e.nid)
            return "View"
        if isinstance(e, MView):
            self.error(C_OWNERSHIP_FORM, "mview must be used as a let initializer", e.nid)
            return "MView"
        if isinstance(e, Move):
            if not consuming:
                self.error(C_OWNERSHIP_FORM, "move is only allowed in an owning position", e.nid)
            if not isinstance(e.target, Var):
                self.error(C_OWNERSHIP_FORM, "move expects a variable", e.nid)
                return None
            b = self.lookup(e.target.name)
            if b is None:
                self.error(C_UNKNOWN, f"unknown name {e.target.name!r}", e.target.nid)
                return None
            e.target.binding = b
            b.uses.append(e.target.nid)
            if b.ty != "Buf":
                self.error(C_OWNERSHIP_FORM, f"cannot move value of type {b.ty}", e.nid)
                return None
            if not b.owned:
                self.error(C_OWNERSHIP_FORM, f"cannot move borrowed {b.name}", e.nid)
                return None
            if b.depth < depth:
                self.error(C_TASK_CAPTURE, "a task cannot move an outer owner", e.nid)
            self.events.append(Event(e.target.nid, "move", b))
            return "Buf"
        if isinstance(e, Call):
            return self.check_call(e, depth, loan_init)
        if isinstance(e, Clock):
            return "Int"
        if isinstance(e, Tasks):
            if e.limit is not None and e.limit < 1:
                self.error(C_BAD_TASK_LIMIT, "tasks max limit must be at least 1", e.nid)
            for sp in e.spawns:
                ty = self.check_expr(sp.body, depth + 1, consuming=False)
                if ty is not None and ty != "Int":
                    self.error(C_TYPE, "spawn body must produce Int", sp.body.nid)
            return "Int"
        raise TypeError(type(e))

    def use_var(self, node: Var, b: Binding, depth: int):
        node.binding = b
        b.uses.append(node.nid)
        if b.depth < depth:
            if b.ty == "MView":
                self.error(C_TASK_CAPTURE, f"a task cannot capture mutable view {b.name}", node.nid)

    def bind_scoped(self, b: Binding):
        self.bindings.append(b)
        self.scopes.append({b.name: b})

    def check_let(self, e: Let, depth: int, consuming: bool) -> Optional[str]:
        init = e.init
        # Views, mutable views and returning-view calls need explicit loan
        # registration in this checker.
        if isinstance(init, View):
            if not isinstance(init.target, Var):
                self.error(C_OWNERSHIP_FORM, "view expects a variable", init.nid)
                return None
            b = self.lookup(init.target.name)
            if b is None:
                self.error(C_UNKNOWN, f"unknown name {init.target.name!r}", init.target.nid)
                return None
            init.target.binding = b
            b.uses.append(init.target.nid)
            if b.ty != "Buf":
                self.error(C_TYPE, "view expects a Buf", init.nid)
            if b.depth < depth:
                # A shared view of an outer owner captured in a task is legal
                # as a read, but keep it tracked until the task joins by
                # treating the let as part of the task body.
                pass
            nb = self.new_binding(
                e.name, "View", e.mutable, False, False, "local", depth, e.nid
            )
            loan = Loan(b, nb, LOAN_VIEW, e.nid)
            nb.holder_loan = loan
            b.loans.append(loan)
            self.loans.append(loan)
            self.events.append(Event(e.nid, "shared_borrow", b))
            self.bind_scoped(nb)
            ty = self.check_expr(e.body, depth, consuming=consuming)
            self.scopes.pop()
            return ty
        if isinstance(init, MView):
            if not isinstance(init.target, Var):
                self.error(C_OWNERSHIP_FORM, "mview expects a variable", init.nid)
                return None
            b = self.lookup(init.target.name)
            if b is None:
                self.error(C_UNKNOWN, f"unknown name {init.target.name!r}", init.target.nid)
                return None
            init.target.binding = b
            b.uses.append(init.target.nid)
            if b.ty != "Buf":
                self.error(C_TYPE, "mview expects a Buf", init.nid)
            if not (b.mutable and b.writable):
                self.error(C_NOT_MUTABLE, f"mview requires a mutable Buf binding ({b.name})", init.nid)
            if b.depth < depth:
                self.error(C_TASK_CAPTURE, "a task cannot take a mutable view of an outer owner", init.nid)
            if not e.mutable:
                self.error(C_NOT_MUTABLE, "a mutable view must be bound with let mut", e.nid)
            nb = self.new_binding(
                e.name, "MView", e.mutable, False, False, "local", depth, e.nid
            )
            loan = Loan(b, nb, LOAN_MVIEW, e.nid)
            nb.holder_loan = loan
            b.loans.append(loan)
            self.loans.append(loan)
            self.events.append(Event(e.nid, "mut_borrow", b, exclude_holder=nb))
            self.bind_scoped(nb)
            ty = self.check_expr(e.body, depth, consuming=consuming)
            self.scopes.pop()
            return ty
        if isinstance(init, Call) and init.name in self.chk.sigs:
            sig = self.chk.sigs[init.name]
            if sig.ret == "View":
                return self.check_view_call_let(e, depth, sig, consuming)
        if isinstance(init, Move):
            ty = self.check_expr(init, depth, consuming=True)
            if ty is not None and ty != "Buf":
                self.error(C_TYPE, "move produces Buf", init.nid)
            if ty == "Buf":
                nb = self.new_binding(
                    e.name,
                    "Buf",
                    e.mutable,
                    True,
                    e.mutable,
                    "local",
                    depth,
                    e.nid,
                )
                self.bind_scoped(nb)
                bty = self.check_expr(e.body, depth, consuming=consuming)
                self.scopes.pop()
                return bty
            return None
        ty = self.check_expr(init, depth, consuming=True)
        if isinstance(init, Var):
            b = self.lookup(init.name)
            if b is not None and b.ty == "Buf":
                self.error(
                    C_OWNERSHIP_FORM,
                    f"owned Buf {init.name} must be moved with (move {init.name})",
                    init.nid,
                )
                return None
        if ty is None:
            return None
        if ty == "Buf":
            if not self.produces_owned(init):
                self.error(C_OWNERSHIP_FORM, "Buf binding needs a move or fresh value", init.nid)
                return None
            nb = self.new_binding(
                e.name, "Buf", e.mutable, True, e.mutable, "local", depth, e.nid
            )
        elif ty in ("Int", "Bool", "Unit"):
            nb = self.new_binding(
                e.name, ty, e.mutable, False, False, "local", depth, e.nid
            )
        elif ty == "View":
            # Copying a view variable is a view alias; the underlying owner is
            # found from the source binding.
            if not isinstance(init, Var):
                self.error(C_OWNERSHIP_FORM, "View binding needs a view expression", init.nid)
                return None
            src = init.binding
            if src is None or src.holder_loan is None:
                self.error(C_OWNERSHIP_FORM, "cannot copy a temporary view", init.nid)
                return None
            nb = self.new_binding(
                e.name, "View", e.mutable, False, False, "local", depth, e.nid
            )
            loan = Loan(src.holder_loan.owner, nb, LOAN_VIEW, e.nid)
            nb.holder_loan = loan
            loan.owner.loans.append(loan)
            self.loans.append(loan)
        else:
            self.error(C_OWNERSHIP_FORM, f"cannot bind a temporary {ty}", init.nid)
            return None
        self.bind_scoped(nb)
        bty = self.check_expr(e.body, depth, consuming=consuming)
        self.scopes.pop()
        return bty

    def check_view_call_let(self, e: Let, depth: int, sig: "Signature", consuming: bool) -> Optional[str]:
        call = e.init
        assert isinstance(call, Call)
        if not sig.from_param:
            self.error(C_VIEW_ESCAPE, f"{sig.name} returns View without a from clause", call.nid)
            return None
        idx = [p.name for p in sig.params].index(sig.from_param)
        if idx >= len(call.args) or not isinstance(call.args[idx], Var):
            self.error(C_VIEW_ESCAPE, "from argument must be a variable", call.nid)
            return None
        # Type check call arguments (the call itself is checked by check_call
        # with loan_init=True so it does not re-reject the returned view).
        cty = self.check_call(call, depth, loan_init=True)
        if cty is not None and cty != "View":
            self.error(C_TYPE, "view call must return View", call.nid)
            return None
        arg = call.args[idx]
        assert isinstance(arg, Var)
        owner = arg.binding
        if owner is None:
            return None
        if owner.ty not in ("Buf", "View"):
            self.error(C_VIEW_ESCAPE, "from argument must be Buf or View", arg.nid)
            return None
        if owner.ty == "Buf":
            if owner.depth < depth:
                self.error(C_TASK_CAPTURE, "a task cannot return a view of an outer owner", call.nid)
            root = owner
        else:
            if owner.holder_loan is None:
                self.error(C_VIEW_ESCAPE, "from View argument has no known owner", arg.nid)
                return None
            root = owner.holder_loan.owner
        nb = self.new_binding(
            e.name, "View", e.mutable, False, False, "local", depth, e.nid
        )
        loan = Loan(root, nb, LOAN_VIEW, e.nid)
        nb.holder_loan = loan
        root.loans.append(loan)
        self.loans.append(loan)
        self.bind_scoped(nb)
        bty = self.check_expr(e.body, depth, consuming=consuming)
        self.scopes.pop()
        return bty

    def check_mutable_target(self, target: Expr, depth: int, nid: int, op: str) -> Optional[Binding]:
        if not isinstance(target, Var):
            self.error(C_OWNERSHIP_FORM, f"{op} target must be a variable", nid)
            return None
        b = self.lookup(target.name)
        if b is None:
            self.error(C_UNKNOWN, f"unknown name {target.name!r}", target.nid)
            return None
        target.binding = b
        b.uses.append(target.nid)
        if b.ty != "Buf":
            self.error(C_TYPE, f"{op} expects a Buf", target.nid)
            return None
        if b.depth < depth:
            self.error(C_TASK_CAPTURE, f"a task cannot mutate outer owner {b.name}", nid)
            return None
        if not (b.mutable and b.writable):
            self.error(C_NOT_MUTABLE, f"{op} requires a mutable Buf binding ({b.name})", target.nid)
            return None
        return b

    def check_set(self, e: Set, depth: int) -> Optional[str]:
        if not isinstance(e.target, Var):
            self.error(C_OWNERSHIP_FORM, "set! target must be a variable", e.nid)
            return None
        b = self.lookup(e.target.name)
        if b is None:
            self.error(C_UNKNOWN, f"unknown name {e.target.name!r}", e.target.nid)
            return None
        e.target.binding = b
        b.uses.append(e.target.nid)
        ity = self.check_expr(e.index, depth, consuming=False)
        if ity is not None and ity != "Int":
            self.error(C_TYPE, "set! index must be Int", e.index.nid)
        vty = self.check_expr(e.value, depth, consuming=False)
        if vty is not None and vty != "Int":
            self.error(C_TYPE, "set! value must be Int", e.value.nid)
        if b.depth < depth:
            self.error(C_TASK_CAPTURE, "a task cannot write through an outer binding", e.nid)
            return None
        if b.ty == "Buf":
            if not (b.mutable and b.writable):
                self.error(C_NOT_MUTABLE, f"set! requires a mutable Buf binding ({b.name})", e.target.nid)
                return None
            self.events.append(Event(e.nid, "mutate", b))
        elif b.ty == "MView":
            if not b.mutable:
                self.error(C_NOT_MUTABLE, "set! requires a mutable view binding", e.target.nid)
                return None
            if b.holder_loan is None:
                self.error(C_OWNERSHIP_FORM, "mutable view has no owner", e.target.nid)
                return None
            b.uses.append(expr_max_nid(e))
            self.events.append(
                Event(e.nid, "mutate", b.holder_loan.owner, exclude_holder=b)
            )
        else:
            self.error(C_TYPE, "set! expects a Buf or mutable view", e.target.nid)
        return "Unit"

    def check_call(self, e: Call, depth: int, loan_init: bool) -> Optional[str]:
        sig = self.chk.sigs.get(e.name)
        if sig is None:
            self.error(C_UNKNOWN, f"unknown function {e.name!r}", e.nid)
            for a in e.args:
                self.check_expr(a, depth, consuming=False)
            return None
        if len(e.args) != len(sig.params):
            self.error(
                C_ARITY,
                f"{e.name} expects {len(sig.params)} argument(s), got {len(e.args)}",
                e.nid,
            )
            return None
        if sig.ret == "View" and not loan_init:
            self.error(
                C_OWNERSHIP_FORM,
                f"call to view-returning {e.name} must be a let initializer",
                e.nid,
            )
        call_end = expr_max_nid(e)
        for param, arg in zip(sig.params, e.args):
            if param.mode == "read":
                if param.ty == "Buf":
                    if not isinstance(arg, Var):
                        self.error(
                            C_OWNERSHIP_FORM,
                            "a Buf passed by read parameter must be a variable",
                            arg.nid,
                        )
                    ty = self.check_expr(arg, depth, consuming=False)
                    if ty is not None and ty != "Buf":
                        self.error(C_TYPE, f"argument to {e.name} must be Buf", arg.nid)
                    if isinstance(arg, Var) and arg.binding is not None:
                        b = arg.binding
                        self.events.append(Event(arg.nid, "shared_borrow", b, end=call_end))
                else:
                    ty = self.check_expr(arg, depth, consuming=False)
                    if ty is not None and ty != param.ty:
                        self.error(
                            C_TYPE,
                            f"argument to {e.name} must be {param.ty}, got {ty}",
                            arg.nid,
                        )
                    if param.ty == "View" and not isinstance(arg, Var):
                        self.error(C_OWNERSHIP_FORM, "View argument must be a variable", arg.nid)
                    elif param.ty == "View" and isinstance(arg, Var) and arg.binding is not None:
                        # The callee can use the view until it returns, even
                        # when this argument is followed by another one.
                        arg.binding.uses.append(call_end)
            elif param.mode == "mut":
                if not isinstance(arg, Var):
                    self.error(C_OWNERSHIP_FORM, "mut argument must be a variable", arg.nid)
                    continue
                b = self.lookup(arg.name)
                if b is None:
                    self.error(C_UNKNOWN, f"unknown name {arg.name!r}", arg.nid)
                    continue
                arg.binding = b
                b.uses.append(arg.nid)
                if b.ty != "Buf":
                    self.error(C_TYPE, f"mut argument to {e.name} must be Buf", arg.nid)
                if b.depth < depth:
                    self.error(C_TASK_CAPTURE, "a task cannot mutably borrow an outer owner", e.nid)
                if not (b.mutable and b.writable):
                    self.error(C_NOT_MUTABLE, f"mut argument {b.name} is not a mutable Buf", arg.nid)
                self.events.append(Event(arg.nid, "mut_borrow", b, end=call_end))
            elif param.mode == "take":
                ty = self.check_expr(arg, depth, consuming=True)
                if isinstance(arg, Var):
                    self.error(
                        C_OWNERSHIP_FORM,
                        f"take argument {arg.name} must be moved with (move {arg.name})",
                        arg.nid,
                    )
                elif isinstance(arg, Move):
                    pass
                elif isinstance(arg, (Call, BufNew)):
                    if ty is not None and ty != "Buf":
                        self.error(C_TYPE, f"take argument to {e.name} must be Buf", arg.nid)
                else:
                    self.error(C_OWNERSHIP_FORM, "take argument must be an owned Buf value", arg.nid)
                if ty is not None and ty != "Buf":
                    self.error(C_TYPE, f"take argument to {e.name} must be Buf", arg.nid)
        return sig.ret

    # ----------------------------------------------------------- post checks

    def post_checks(self):
        # Use after move.  A move's own operand shares nid with the move
        # event, so only strictly later uses count.
        for b in self.bindings:
            moves = sorted(ev.pos for ev in self.events if ev.kind == "move" and ev.binding is b)
            if not moves:
                continue
            for u in sorted(set(b.uses)):
                if moves[0] < u:
                    self.error(C_USE_AFTER_MOVE, f"{b.name} is used after it was moved", u)
        # Call borrows begin when their argument is evaluated and remain
        # active through the last argument. Compare them with sibling and
        # nested argument accesses, which need no named view holder.
        for loan in self.events:
            if loan.end is None:
                continue
            for access in self.events:
                if access is loan or access.binding is not loan.binding:
                    continue
                if not loan.pos <= access.pos <= loan.end:
                    continue
                if loan.kind == "mut_borrow" or access.kind in ("mut_borrow", "mutate", "move"):
                    self.error(
                        C_LOAN_CONFLICT,
                        f"{loan.binding.name} has conflicting accesses in one call",
                        access.pos,
                    )
        # Loan exclusivity and move/mutation conflicts.
        for b in self.bindings:
            intervals = []
            for loan in b.loans:
                if loan.holder.uses:
                    end = max(loan.holder.uses)
                    if end >= loan.start:
                        intervals.append((loan.start, end, loan.kind, loan.holder, loan))
            # pairwise loan overlap
            for i in range(len(intervals)):
                s1, e1, k1, h1, _ = intervals[i]
                for j in range(i + 1, len(intervals)):
                    s2, e2, k2, h2, _ = intervals[j]
                    if s2 > e1:
                        continue
                    if k1 == LOAN_MVIEW or k2 == LOAN_MVIEW:
                        self.error(
                            C_LOAN_CONFLICT,
                            f"loans on {b.name} overlap with an exclusive loan",
                            s2,
                        )
            for ev in self.events:
                if ev.binding is not b:
                    continue
                for s, end, kind, holder, _ in intervals:
                    if ev.end is not None and ev.pos < s <= ev.end and (
                        ev.kind == "mut_borrow" or kind == LOAN_MVIEW
                    ):
                        self.error(
                            C_LOAN_CONFLICT,
                            f"a {kind} loan on {b.name} starts during a call borrow",
                            s,
                        )
                    if s <= ev.pos <= end:
                        if ev.kind == "mutate":
                            if ev.exclude_holder is holder:
                                continue
                            if kind == LOAN_MVIEW or kind == LOAN_VIEW:
                                self.error(
                                    C_LOAN_CONFLICT,
                                    f"{b.name} is mutated while a {kind} loan is live",
                                    ev.pos,
                                )
                        elif ev.kind == "move":
                            self.error(
                                C_LOAN_CONFLICT,
                                f"{b.name} is moved while a {kind} loan is live",
                                ev.pos,
                            )
                        elif ev.kind == "mut_borrow":
                            if ev.exclude_holder is holder:
                                continue
                            self.error(
                                C_LOAN_CONFLICT,
                                f"{b.name} is mutably borrowed while a {kind} loan is live",
                                ev.pos,
                            )
                        elif ev.kind == "shared_borrow":
                            if kind == LOAN_MVIEW:
                                self.error(
                                    C_LOAN_CONFLICT,
                                    f"{b.name} is borrowed while an exclusive loan is live",
                                    ev.pos,
                                )
                        elif ev.kind == "read":
                            if kind == LOAN_MVIEW:
                                self.error(
                                    C_LOAN_CONFLICT,
                                    f"{b.name} is read directly while an exclusive loan is live",
                                    ev.pos,
                                )
                    # creating a loan while a conflicting loan is active is
                    # covered by pairwise start/end overlap above.


@dataclass
class Signature:
    name: str
    params: list[Param]
    ret: str
    uses: Optional[list[str]]
    public: bool
    from_param: Optional[str]


class Checker:
    def __init__(self, program: Program):
        self.program = program
        self.diags: list[Diag] = []
        self.all_bindings: list[Binding] = []
        self.sigs: dict[str, Signature] = {}
        for f in program.funcs:
            self.sigs[f.name] = Signature(
                f.name, f.params, f.ret, f.uses, f.public, f.from_param
            )

    def check(self) -> list[Diag]:
        names = set()
        for f in self.program.funcs:
            if f.name in names:
                self.diags.append(Diag(C_UNKNOWN, f"duplicate function {f.name}", f.name, 0))
            names.add(f.name)
        if "probe" not in names:
            self.diags.append(Diag(C_UNKNOWN, "program needs a probe function", "probe", 0))
            return self.diags
        for f in self.program.funcs:
            self.diags.extend(FunctionChecker(self, f).check())
        self.check_effects()
        return self.diags

    def check_effects(self):
        funcs = {f.name: f for f in self.program.funcs}

        def walk(e: Expr, direct: set[str], calls: set[str]):
            if isinstance(e, Clock):
                direct.add("Clock")
            elif isinstance(e, Call):
                if e.name in funcs:
                    calls.add(e.name)
                for a in e.args:
                    walk(a, direct, calls)
            elif isinstance(e, Do):
                for x in e.exprs:
                    walk(x, direct, calls)
            elif isinstance(e, Let):
                walk(e.init, direct, calls)
                walk(e.body, direct, calls)
            elif isinstance(e, If):
                walk(e.cond, direct, calls)
                walk(e.then, direct, calls)
                walk(e.els, direct, calls)
            elif isinstance(e, Assert):
                walk(e.cond, direct, calls)
            elif isinstance(e, BinOp):
                walk(e.left, direct, calls)
                walk(e.right, direct, calls)
            elif isinstance(e, Len):
                walk(e.target, direct, calls)
            elif isinstance(e, Get):
                walk(e.target, direct, calls)
                walk(e.index, direct, calls)
            elif isinstance(e, Set):
                walk(e.target, direct, calls)
                walk(e.index, direct, calls)
                walk(e.value, direct, calls)
            elif isinstance(e, Push):
                walk(e.target, direct, calls)
                walk(e.value, direct, calls)
            elif isinstance(e, Clear):
                walk(e.target, direct, calls)
            elif isinstance(e, Move):
                walk(e.target, direct, calls)
            elif isinstance(e, Tasks):
                for sp in e.spawns:
                    walk(sp.body, direct, calls)

        direct = {}
        calls = {}
        for f in self.program.funcs:
            d: set[str] = set()
            c: set[str] = set()
            walk(f.body, d, c)
            direct[f.name] = d
            calls[f.name] = c
        # A declaration is part of the callable interface even when the body
        # happens to be pure. Its callers still need the named capabilities.
        inferred = {
            name: direct[name] | set(func.uses or ())
            for name, func in funcs.items()
        }
        changed = True
        while changed:
            changed = False
            for name in funcs:
                before = set(inferred[name])
                for callee in calls[name]:
                    inferred[name] |= inferred.get(callee, set())
                if inferred[name] != before:
                    changed = True
        for f in self.program.funcs:
            fx = inferred[f.name]
            if f.uses:
                unsupported = sorted(set(f.uses) - SUPPORTED_EFFECTS)
                if unsupported:
                    self.diags.append(
                        Diag(
                            C_UNSUPPORTED_EFFECT,
                            f"{f.name} declares unsupported effect(s) {unsupported}; Core Slime v1 supports only Clock",
                            f.name,
                            0,
                        )
                    )
                    continue
            if f.uses is not None:
                declared = set(f.uses)
                missing = fx - declared
                if missing:
                    self.diags.append(
                        Diag(
                            C_UNDERDECLARED_EFFECT,
                            f"{f.name} uses {sorted(missing)} but declares {sorted(declared)}",
                            f.name,
                            0,
                        )
                    )
            elif f.name != "probe" and f.public and fx:
                self.diags.append(
                    Diag(
                        C_MISSING_EFFECT,
                        f"public function {f.name} must declare uses {sorted(fx)}",
                        f.name,
                        0,
                    )
                )


def check_program(program: Program) -> list[Diag]:
    return Checker(program).check()


def check_file(path: str) -> list[Diag]:
    from core_ast import parse_file, CoreSyntaxError

    try:
        prog = parse_file(path)
    except CoreSyntaxError as exc:
        return [Diag(C_TYPE, str(exc), "", 0)]
    return check_program(prog)
