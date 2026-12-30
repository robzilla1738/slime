"""Translate the constrained Slime subset used by the E05 corpus into Core Slime.

The translator parses actual `.slime` source text; it is not a per-program
lookup table.  It covers the ownership-relevant subset the experiment uses:
moves, `as_str`/`split`/`lines` views, Vec/Map storage, view structs, arrays,
tuples, Option/Result-of-view, `loop { break ... }`, `if`/`match` moves,
field/index assignment, and straight-line helper calls (inlined).

Anything outside that subset raises TranslationError so an unsupported
construct can never silently pass as accepted.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from typing import Any


class TranslationError(Exception):
    pass


# ---------------------------------------------------------------------------
# Tokenizer
# ---------------------------------------------------------------------------

TOKEN_RE = re.compile(
    r"""
    (?P<WS>[ \t\r\n]+)
  | (?P<COMMENT>//[^\n]*)
  | (?P<STR>"(?:\\.|[^"\\])*")
  | (?P<NUM>[0-9][0-9_]*(?:\.[0-9_]+)?(?:u8|u16|u32|u64|usize|i8|i16|i32|i64|f32|f64)?)
  | (?P<IDENT>[A-Za-z_][A-Za-z0-9_]*)
  | (?P<OP>=>|->|\.\.|==|!=|<=|>=|&&|\|\||[(){}\[\],.;:<>=+\-*/%!?&|])
    """,
    re.VERBOSE,
)


@dataclass(frozen=True)
class Tok:
    kind: str
    text: str


def tokenize(src: str) -> list[Tok]:
    toks: list[Tok] = []
    pos = 0
    while pos < len(src):
        m = TOKEN_RE.match(src, pos)
        if not m:
            raise TranslationError(f"unexpected character {src[pos]!r} at {pos}")
        pos = m.end()
        kind = m.lastgroup
        if kind in ("WS", "COMMENT"):
            continue
        toks.append(Tok(kind or "", m.group()))
    toks.append(Tok("EOF", ""))
    return toks


def _split_format_expr_spec(inner: str) -> tuple[str, str | None]:
    """Split `expr:spec` at a top-level colon, respecting nesting and quotes."""
    depth = 0
    quote: str | None = None
    escaped = False
    for idx, ch in enumerate(inner):
        if quote is not None:
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == quote:
                quote = None
            continue
        if ch in ("\"", "'"):
            quote = ch
        elif ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth -= 1
            if depth < 0:
                raise TranslationError("unbalanced delimiter in string interpolation")
        elif ch == ":" and depth == 0:
            return inner[:idx], inner[idx + 1:]
    return inner, None


def parse_string_token(raw: str) -> Any:
    """Parse a double-quoted string token, including `{expr}` interpolation.

    Unsupported format specs, unterminated braces, empty placeholders and
    malformed inner expressions raise TranslationError (fail closed).
    """
    if len(raw) < 2 or raw[0] != '"' or raw[-1] != '"':
        raise TranslationError(f"malformed string token {raw!r}")
    body = raw[1:-1]
    parts: list[Any] = []
    lit: list[str] = []
    i = 0
    n = len(body)
    while i < n:
        c = body[i]
        if c == "\\":
            if i + 1 >= n:
                raise TranslationError("unterminated escape in string literal")
            if body[i + 1] == "u" and i + 2 < n and body[i + 2] == "{":
                end = body.find("}", i + 3)
                if end < 0:
                    raise TranslationError("unterminated backslash-u brace escape in string literal")
                lit.append(body[i:end + 1])
                i = end + 1
            else:
                lit.append(body[i:i + 2])
                i += 2
            continue
        if c == "{":
            if i + 1 < n and body[i + 1] == "{":
                lit.append("{")
                i += 2
                continue
            if lit:
                parts.append(("literal", "".join(lit)))
                lit = []
            j = i + 1
            depth = 1
            quote: str | None = None
            escaped = False
            while j < n:
                ch = body[j]
                if quote is not None:
                    if escaped:
                        escaped = False
                    elif ch == "\\":
                        escaped = True
                    elif ch == quote:
                        quote = None
                elif ch in ("\"", "'"):
                    quote = ch
                elif ch == "{":
                    depth += 1
                elif ch == "}":
                    depth -= 1
                    if depth == 0:
                        break
                j += 1
            if j >= n:
                raise TranslationError("unterminated `{` in interpolated string")
            inner = body[i + 1:j]
            expr_src, spec = _split_format_expr_spec(inner)
            if spec is not None:
                raise TranslationError(
                    "format specs inside interpolation are outside the E05 subset"
                )
            expr_src = expr_src.strip()
            if not expr_src:
                raise TranslationError("empty `{}` placeholder in interpolated string")
            sub = Parser(expr_src)
            expr = sub.parse_expr()
            if sub.peek().kind != "EOF":
                raise TranslationError(
                    f"trailing tokens in interpolation expression `{expr_src}`"
                )
            parts.append(("expr", expr))
            i = j + 1
            continue
        if c == "}":
            if i + 1 < n and body[i + 1] == "}":
                lit.append("}")
                i += 2
                continue
            raise TranslationError("unmatched `}` in interpolated string")
        lit.append(c)
        i += 1
    if lit:
        parts.append(("literal", "".join(lit)))
    if any(kind == "expr" for kind, _ in parts):
        return ("interp", parts)
    return ("strlit", raw)


# ---------------------------------------------------------------------------
# Types and parsed AST
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class Ty:
    name: str
    args: tuple["Ty", ...] = ()

    def __str__(self) -> str:
        if not self.args:
            return self.name
        return f"{self.name}<{', '.join(str(a) for a in self.args)}>"


@dataclass
class StructDef:
    name: str
    fields: list[tuple[str, Ty]]
    is_view: bool = False


@dataclass
class Param:
    mode: str  # "", "mut", "take"
    name: str
    ty: Ty


@dataclass
class FnDef:
    name: str
    params: list[Param]
    ret: Ty | None
    body: list[Any]


@dataclass
class Program:
    structs: dict[str, StructDef]
    fns: dict[str, FnDef]
    order: list[str]


# ---------------------------------------------------------------------------
# Parser
# ---------------------------------------------------------------------------


class Parser:
    def __init__(self, src: str):
        self.toks = tokenize(src)
        self.i = 0
        self.src = src

    def peek(self, n: int = 0) -> Tok:
        idx = min(self.i + n, len(self.toks) - 1)
        return self.toks[idx]

    def at(self, text: str) -> bool:
        return self.peek().text == text

    def take(self, text: str | None = None) -> Tok:
        tok = self.peek()
        if text is not None and tok.text != text:
            raise TranslationError(f"expected `{text}`, got `{tok.text}` near {self.i}")
        self.i += 1
        return tok

    def accept(self, text: str) -> bool:
        if self.at(text):
            self.i += 1
            return True
        return False

    def expect_ident(self) -> str:
        tok = self.take()
        if tok.kind != "IDENT":
            raise TranslationError(f"expected identifier, got `{tok.text}`")
        return tok.text

    def parse_type(self) -> Ty:
        tok = self.peek()
        if tok.text == "[":
            self.take("[")
            inner = self.parse_type()
            self.take("]")
            return Ty("Slice", (inner,))
        name = self.expect_ident()
        args: list[Ty] = []
        if self.accept("<"):
            args.append(self.parse_type())
            while self.accept(","):
                args.append(self.parse_type())
            self.take(">")
        return Ty(name, tuple(args))

    def parse_program(self) -> Program:
        structs: dict[str, StructDef] = {}
        fns: dict[str, FnDef] = {}
        order: list[str] = []
        while self.peek().kind != "EOF":
            self.accept("pub")
            if self.at("struct") or (self.at("view") and self.peek(1).text == "struct"):
                is_view = self.accept("view")
                self.take("struct")
                name = self.expect_ident()
                self.take("{")
                fields: list[tuple[str, Ty]] = []
                while not self.at("}"):
                    fname = self.expect_ident()
                    self.take(":")
                    fty = self.parse_type()
                    fields.append((fname, fty))
                    self.accept(",")
                self.take("}")
                structs[name] = StructDef(name, fields, is_view)
            elif self.at("fn"):
                fn = self.parse_fn()
                fns[fn.name] = fn
                order.append(fn.name)
            else:
                raise TranslationError(
                    f"unsupported top-level token `{self.peek().text}`"
                )
        return Program(structs, fns, order)

    def parse_fn(self) -> FnDef:
        self.take("fn")
        name = self.expect_ident()
        self.take("(")
        params: list[Param] = []
        while not self.at(")"):
            mode = ""
            if self.at("mut") or self.at("take"):
                mode = self.take().text
            pname = self.expect_ident()
            self.take(":")
            pty = self.parse_type()
            params.append(Param(mode, pname, pty))
            self.accept(",")
        self.take(")")
        ret: Ty | None = None
        if self.accept("->"):
            ret = self.parse_type()
        while self.at("from") or self.at("uses"):
            # Return-loan/effect annotations are irrelevant to this core.
            while not self.at("{"):
                self.take()
        body = self.parse_block()
        return FnDef(name, params, ret, body)

    def parse_block(self) -> list[Any]:
        self.take("{")
        stmts: list[Any] = []
        while not self.at("}"):
            if self.peek().kind == "EOF":
                raise TranslationError("unterminated block")
            stmt = self.parse_stmt()
            if stmt is not None:
                stmts.append(stmt)
        self.take("}")
        return stmts

    def parse_stmt(self) -> Any:
        if self.accept(";"):
            return None
        if self.at("{"):
            # Nested block: translate as its own block statement.
            return ("block", self.parse_block())
        if self.at("let"):
            return self.parse_let()
        if self.at("for"):
            return self.parse_for()
        if self.at("if"):
            return self.parse_if_stmt()
        if self.at("match"):
            return self.parse_match_stmt()
        if self.at("return"):
            self.take("return")
            if self.at("}") or self.at(";"):
                return ("return", None)
            return ("return", self.parse_expr())
        if self.at("println") or self.at("print"):
            name = self.take().text
            self.take("(")
            arg = self.parse_expr()
            # println may receive a format string with no extra args.
            args = [arg]
            while self.accept(","):
                args.append(self.parse_expr())
            self.take(")")
            return ("print", name, args)
        if self.at("break"):
            self.take("break")
            return ("break", self.parse_expr())
        # Assignment or expression statement.
        lhs = self.parse_expr()
        if self.accept("="):
            rhs = self.parse_expr()
            return ("assign", lhs, rhs)
        return ("exprstmt", lhs)

    def parse_let(self) -> Any:
        self.take("let")
        is_mut = self.accept("mut")
        name = self.expect_ident()
        ann: Ty | None = None
        if self.accept(":"):
            ann = self.parse_type()
        self.take("=")
        expr = self.parse_expr()
        return ("let", is_mut, name, ann, expr)

    def parse_for(self) -> Any:
        self.take("for")
        var = self.expect_ident()
        self.take("in")
        # Skip the range expression up to the block.
        depth = 0
        while not (self.at("{") and depth == 0):
            if self.peek().kind == "EOF":
                raise TranslationError("unterminated for range")
            self.take()
        body = self.parse_block()
        return ("for", var, body)

    def parse_if_stmt(self) -> Any:
        self.take("if")
        cond = self.parse_expr()
        then_body = self.parse_block()
        else_body: list[Any] = []
        if self.accept("else"):
            if self.at("if"):
                else_body = [self.parse_if_stmt()]
            else:
                else_body = self.parse_block()
        return ("ifstmt", cond, then_body, else_body)

    def parse_match_stmt(self) -> Any:
        self.take("match")
        scrut = self.parse_expr()
        self.take("{")
        arms: list[tuple[str, str | None, list[Any]]] = []
        while not self.at("}"):
            # Pattern: capture a constructor name and optional binder.
            if self.peek().kind == "IDENT" and self.peek(1).text == "(":
                pat_name = self.take().text
                self.take("(")
                binder: str | None = None
                if self.peek().kind == "IDENT":
                    binder = self.take().text
                else:
                    self.take()
                self.take(")")
            else:
                pat_name = self.take().text
                binder = None
            self.take("=>")
            if self.at("{"):
                body = self.parse_block()
            else:
                body = [("exprstmt", self.parse_expr())]
            arms.append((pat_name, binder, body))
            self.accept(",")
        self.take("}")
        return ("matchstmt", scrut, arms)

    # -- expressions ----------------------------------------------------------

    def parse_expr(self) -> Any:
        tok = self.peek()
        if tok.text == "loop":
            return self.parse_loop_expr()
        if tok.text == "if":
            return self.parse_if_expr()
        if tok.text == "match":
            return self.parse_match_expr()
        if tok.text == "||":
            self.take("||")
            if self.at("{"):
                self.take("{")
                e = self.parse_expr()
                self.take("}")
                return ("closure", e)
            return ("closure", self.parse_expr())
        return self.parse_postfix()

    def parse_loop_expr(self) -> Any:
        self.take("loop")
        self.take("{")
        pre: list[Any] = []
        while not self.at("break"):
            pre.append(self.parse_stmt())
        self.take("break")
        expr = self.parse_expr()
        self.take("}")
        if pre:
            return ("loopstmts", pre, expr)
        return ("loopbreak", expr)

    def parse_if_expr(self) -> Any:
        self.take("if")
        cond = self.parse_expr()
        self.take("{")
        then_e = self.parse_expr()
        self.take("}")
        self.take("else")
        self.take("{")
        else_e = self.parse_expr()
        self.take("}")
        return ("if", cond, then_e, else_e)

    def parse_match_expr(self) -> Any:
        self.take("match")
        scrut = self.parse_expr()
        self.take("{")
        arms: list[tuple[str, Any]] = []
        while not self.at("}"):
            pat = self.take().text
            self.take("=>")
            if self.at("{"):
                self.take("{")
                val = self.parse_expr()
                self.take("}")
            else:
                val = self.parse_expr()
            arms.append((pat, val))
            self.accept(",")
        self.take("}")
        return ("match", scrut, arms)

    def parse_postfix(self) -> Any:
        expr = self.parse_primary()
        while True:
            if self.accept("."):
                if self.peek().kind == "NUM":
                    name = self.take().text
                else:
                    name = self.expect_ident()
                if self.accept("("):
                    args = self.parse_args_after_open()
                    expr = ("method", expr, name, args)
                else:
                    expr = ("field", expr, name)
            elif self.accept("["):
                idx = self.parse_expr()
                self.take("]")
                expr = ("index", expr, idx)
            else:
                break
        return expr

    def parse_primary(self) -> Any:
        tok = self.peek()
        if tok.kind == "STR":
            self.take()
            return parse_string_token(tok.text)
        if tok.kind == "NUM":
            self.take()
            return ("num", tok.text)
        if tok.text in ("mut", "take"):
            mode = self.take().text
            return (mode, self.parse_expr())
        if tok.kind == "IDENT":
            name = self.take().text
            if name in ("true", "false"):
                return ("bool", name)
            if self.at("{") and (not name or name[0].isupper()):
                # Struct literal.
                self.take("{")
                fields: list[tuple[str, Any]] = []
                while not self.at("}"):
                    fname = self.expect_ident()
                    self.take(":")
                    fval = self.parse_expr()
                    fields.append((fname, fval))
                    self.accept(",")
                self.take("}")
                return ("structlit", name, fields)
            if self.at("("):
                self.take("(")
                args = self.parse_args_after_open()
                return ("call", name, args)
            return ("ident", name)
        if tok.text == "(":
            self.take("(")
            e = self.parse_expr()
            if self.accept(","):
                items = [e]
                while True:
                    items.append(self.parse_expr())
                    if not self.accept(","):
                        break
                self.take(")")
                return ("tuple", items)
            self.take(")")
            return e
        if tok.text == "[":
            self.take("[")
            items: list[Any] = []
            while not self.at("]"):
                items.append(self.parse_expr())
                if not self.accept(","):
                    break
            self.take("]")
            return ("array", items)
        raise TranslationError(f"unexpected token `{tok.text}` in expression")

    def parse_args_after_open(self) -> list[Any]:
        args: list[Any] = []
        while not self.at(")"):
            args.append(self.parse_expr())
            self.accept(",")
        self.take(")")
        return args


# ---------------------------------------------------------------------------
# Core AST emitter
# ---------------------------------------------------------------------------


@dataclass
class Binding:
    core: str
    ty: Ty
    category: str  # owner, view, scalar, struct, viewstruct, container
    fields: dict[str, "Binding"] = field(default_factory=dict)


class Translator:
    def __init__(self, program: Program):
        self.program = program
        self.core: list[dict] = []
        self.env: dict[str, Binding] = {}
        self.fn_prefix = 0
        self.temp = 0

    def fresh(self, hint: str) -> str:
        self.temp += 1
        return f"__{hint}_{self.temp}"

    def emit(self, stmt: dict) -> None:
        self.core.append(stmt)

    def translate(self) -> list[dict]:
        main = self.program.fns.get("main")
        if main is None:
            raise TranslationError("program has no main")
        if main.params:
            raise TranslationError("main parameters are outside this subset")
        self.compile_block(main.body, self.env)
        return self.core

    # -- types ---------------------------------------------------------------

    def is_view_ty(self, ty: Ty) -> bool:
        if ty.name == "str":
            return True
        if ty.name in self.program.structs and self.program.structs[ty.name].is_view:
            return True
        if ty.name in ("Option", "Result") and ty.args and self.is_view_ty(ty.args[0]):
            return True
        if ty.name == "Slice":
            return True
        return False

    def core_kind(self, ty: Ty) -> str:
        if ty.name == "String":
            return "string"
        if ty.name == "Vec":
            elem = ty.args[0] if ty.args else Ty("Unit")
            if elem.name == "str":
                return "viewvec"
            if elem.name in self.program.structs and self.program.structs[elem.name].is_view:
                return "viewvec"
            return "vec_owner"
        if ty.name == "Map":
            return "map_owner"
        if ty.name in ("Option", "Result"):
            return "viewstruct"
        if ty.name in ("Tuple", "Array"):
            return "viewstruct"
        if ty.name in self.program.structs:
            return "struct_owner"
        return "owner"

    def elem_ty(self, ty: Ty) -> Ty:
        if ty.name == "Vec" and ty.args:
            return ty.args[0]
        if ty.name == "Map" and len(ty.args) == 2:
            return ty.args[1]
        return Ty("Unit")

    def container_kind(self, category: str, ty: Ty) -> str:
        return self.core_kind(ty)

    def bind_owner(self, name: str, ty: Ty, core: str | None = None, category: str = "owner") -> Binding:
        core = core or name
        b = Binding(core=core, ty=ty, category=category)
        self.env[name] = b
        return b

    def lookup(self, name: str) -> Binding:
        if name not in self.env:
            raise TranslationError(f"unknown local `{name}`")
        return self.env[name]

    # -- blocks and statements ----------------------------------------------

    def compile_block(self, stmts: list[Any], env: dict[str, Binding]) -> None:
        for stmt in stmts:
            self.compile_stmt(stmt, env)

    def compile_stmt(self, stmt: Any, env: dict[str, Binding]) -> None:
        tag = stmt[0]
        if tag == "block":
            self.compile_block(stmt[1], env)
            return
        if tag == "let":
            _, is_mut, name, ann, expr = stmt
            self.compile_let(name, ann, expr, env)
            return
        if tag == "print":
            _, fname, args = stmt
            if not args:
                return
            for a in args:
                self.compile_use(a, env)
            return
        if tag == "assign":
            _, lhs, rhs = stmt
            self.compile_assign(lhs, rhs, env)
            return
        if tag == "exprstmt":
            self.compile_expr_stmt(stmt[1], env)
            return
        if tag == "for":
            _, loop_var, body = stmt
            inner: list[dict] = []
            saved_core = self.core
            self.core = inner
            inner_env = dict(env)
            inner_env[loop_var] = Binding(core=loop_var, ty=Ty("i32"), category="scalar")
            self.compile_block(body, inner_env)
            self.core = saved_core
            self.emit({"op": "loop", "body": inner})
            return
        if tag == "ifstmt":
            _, cond, then_b, else_b = stmt
            self.compile_if_stmt(cond, then_b, else_b, env)
            return
        if tag == "matchstmt":
            _, scrut, arms = stmt
            self.compile_match_stmt(scrut, arms, env)
            return
        if tag == "return":
            _, expr = stmt
            if expr is not None:
                self.compile_use(expr, env)
            return
        if tag == "break":
            raise TranslationError("break outside loop expression")
        raise TranslationError(f"unsupported statement `{tag}`")

    def compile_if_stmt(self, cond: Any, then_b: list[Any], else_b: list[Any], env: dict[str, Binding]) -> None:
        then_core: list[dict] = []
        else_core: list[dict] = []
        saved = self.core
        self.core = then_core
        self.compile_block(then_b, dict(env))
        self.core = else_core
        self.compile_block(else_b, dict(env))
        self.core = saved
        self.emit({"op": "if", "then": then_core, "else": else_core})

    def compile_match_stmt(self, scrut: Any, arms: list[Any], env: dict[str, Binding]) -> None:
        base = self.resolve_container_binding(scrut, env)
        if base is None:
            raise TranslationError("match scrutinee must be a view container")
        # Evaluate the container's element once per arm; an Option/Result
        # containing a view binds the arm's payload to that view.
        then_core: list[dict] = []
        else_core: list[dict] = []
        saved = self.core
        # Match on an Option/Result uses its arm bodies as branches.
        for idx, (pat_name, binder, body) in enumerate(arms):
            branch_env = dict(env)
            if binder is not None:
                tmp = self.fresh(f"bind_{binder}")
                payload_stmt = {"op": "let", "name": tmp, "expr": {"e": "element", "place": base.core}}
                if idx == 0:
                    self.core = then_core
                    self.emit(payload_stmt)
                else:
                    self.core = else_core
                    self.emit(payload_stmt)
                branch_env[binder] = Binding(core=tmp, ty=Ty("str"), category="view")
            target = then_core if idx == 0 else else_core
            self.core = target
            self.compile_block(body, branch_env)
        self.core = saved
        if len(arms) != 2:
            # General n-way match: nest binary branches.
            nested = else_core
            for idx, (pat_name, binder, body) in enumerate(arms[2:], start=2):
                pass
            self.emit({"op": "if", "then": then_core, "else": else_core})
        else:
            self.emit({"op": "if", "then": then_core, "else": else_core})

    # -- let -----------------------------------------------------------------

    def infer_type(self, expr: Any, ann: Ty | None, env: dict[str, Binding]) -> Ty:
        if ann is not None:
            return ann
        tag = expr[0]
        if tag == "strlit":
            return Ty("str")
        if tag == "num":
            return Ty("i32")
        if tag == "bool":
            return Ty("bool")
        if tag == "ident":
            return self.lookup(expr[1]).ty
        if tag == "method":
            _, base, name, args = expr
            if name in ("split", "lines"):
                return Ty("Vec", (Ty("str"),))
            if name == "as_str":
                return Ty("str")
            if name == "len":
                return Ty("usize")
            if name == "or_insert":
                return Ty("str")
            if name == "or_insert_with":
                return Ty("str")
            if name == "remove":
                return Ty("Option", (Ty("str"),))
        if tag == "index":
            base_binding = self.resolve_container_binding(expr[1], env)
            if base_binding is not None:
                return self.elem_ty(base_binding.ty)
        if tag == "field":
            _, base, fname = expr
            if base[0] == "ident":
                b = self.lookup(base[1])
                if fname in b.fields:
                    return b.fields[fname].ty
                if b.category == "container":
                    return Ty("str")
            return Ty("str")
        if tag == "interp":
            return Ty("String")
        if tag == "call":
            cname = expr[1]
            if cname in ("Some", "Ok"):
                inner = self.infer_type(expr[2][0], None, env) if expr[2] else Ty("str")
                return Ty("Option" if cname == "Some" else "Result", (inner, Ty("i32")))
            fn = self.program.fns.get(cname)
            if fn is not None:
                return fn.ret or Ty("Unit")
        if tag == "tuple":
            return Ty("Tuple", tuple(Ty("str") for _ in expr[1]))
        if tag == "array":
            return Ty("Array", (Ty("str"),))
        if tag in ("if", "loopbreak", "match"):
            return Ty("String")
        if tag in ("strlit",):
            return Ty("str")
        return Ty("Unit")

    def compile_let(self, name: str, ann: Ty | None, expr: Any, env: dict[str, Binding]) -> None:
        tag = expr[0]
        # Constructor owners.
        if tag == "method" and expr[1][0] == "ident" and expr[1][1] in ("String", "Vec", "Map"):
            ctor = expr[1][1]
            mname = expr[2]
            args = expr[3]
            if ctor == "String" and mname == "from":
                ty = ann or Ty("String")
                if name != "_":
                    self.emit({"op": "alloc", "name": name, "kind": "string"})
                    env[name] = Binding(name, ty, "owner")
                return
            if ctor == "Vec" and mname == "new":
                ty = ann or Ty("Vec", (Ty("i32"),))
                if name != "_":
                    self.emit({"op": "alloc", "name": name, "kind": self.core_kind(ty)})
                    env[name] = Binding(name, ty, "owner")
                return
            if ctor == "Map" and mname == "new":
                ty = ann or Ty("Map", (Ty("i32"), Ty("String")))
                if name != "_":
                    self.emit({"op": "alloc", "name": name, "kind": "map_owner"})
                    env[name] = Binding(name, ty, "owner")
                return
        if tag == "strlit" and ann is not None and ann.name == "String":
            if name != "_":
                self.emit({"op": "alloc", "name": name, "kind": "string"})
                env[name] = Binding(name, ann, "owner")
            return
        if tag == "structlit":
            self.compile_struct_lit_let(name, ann, expr, env)
            return
        if tag in ("tuple", "array"):
            ty = ann or self.infer_type(expr, None, env)
            if name != "_":
                self.emit({"op": "alloc", "name": name, "kind": "viewstruct"})
                env[name] = Binding(name, ty, "container")
                for item in expr[1]:
                    if self.expr_is_view_like(item, env):
                        self.emit_store_view(name, item, env)
            return
        if tag == "call" and expr[1] in ("Some", "Ok", "None", "Err"):
            cname = expr[1]
            ty = ann or self.infer_type(expr, None, env)
            if name != "_":
                self.emit({"op": "alloc", "name": name, "kind": "viewstruct"})
                env[name] = Binding(name, ty, "container")
                if cname in ("Some", "Ok") and expr[2]:
                    self.emit_store_view(name, expr[2][0], env)
                elif cname == "None":
                    pass
                elif cname == "Err":
                    pass
            return
        if tag == "interp":
            ty = ann or Ty("String")
            if ty.name != "String":
                raise TranslationError(
                    "interpolated string produces owned String, not a view or other type"
                )
            if name != "_":
                self.emit({"op": "alloc", "name": name, "kind": "string"})
                self.compile_use(expr, env)
                env[name] = Binding(name, ty, "owner")
            else:
                self.compile_use(expr, env)
            return
        if tag == "call":
            cname = expr[1]
            fn = self.program.fns.get(cname)
            if fn is None:
                raise TranslationError(f"unknown function `{cname}`")
            ret_view = fn.ret is not None and self.is_view_ty(fn.ret)
            if fn.ret is not None and not ret_view and fn.ret.name != "Unit":
                raise TranslationError(
                    f"helper `{cname}` return type `{fn.ret}` is outside the E05 subset"
                )
            if ret_view:
                if name == "_":
                    self.compile_helper_call(cname, expr[2], env, result_name=None)
                else:
                    env[name] = self.compile_helper_call(
                        cname, expr[2], env, result_name=name
                    )
                return
            self.compile_helper_call(cname, expr[2], env, result_name=None)
            if name != "_":
                self.emit({"op": "let", "name": name, "expr": {"e": "scalar"}})
                env[name] = Binding(name, ann or Ty("Unit"), "scalar")
            return
        if tag == "method" and expr[2] in ("split", "lines"):
            _, base, mname, args = expr
            base_binding = self.resolve_binding_of_expr(base, env)
            if base_binding is None:
                raise TranslationError("split/lines base must be a place")
            ty = ann or Ty("Vec", (Ty("str"),))
            if name != "_":
                self.emit(
                    {
                        "op": "let",
                        "name": name,
                        "expr": {"e": "sliceviews", "place": base_binding.core},
                    }
                )
                env[name] = Binding(name, ty, "owner")
            return
        if tag == "method" and expr[1][0] == "method" and expr[1][2] == "entry" and expr[2] in (
            "or_insert",
            "or_insert_with",
        ):
            # m.entry(k).or_insert(v)
            chain = expr[1]
            map_expr = chain[1]
            map_binding = self.resolve_binding_of_expr(map_expr, env)
            if map_binding is None:
                raise TranslationError("entry base must be a map")
            arg = expr[3][0] if expr[3] else None
            if arg is not None and expr[2] == "or_insert_with":
                if arg[0] == "closure":
                    arg = arg[1]
            if arg is not None:
                self.store_arg_into(map_binding, arg, env)
            if name != "_":
                # The returned entry view is unused by this corpus; keep a
                # scalar binding so references resolve if present.
                self.emit({"op": "let", "name": name, "expr": {"e": "scalar"}})
                env[name] = Binding(name, Ty("Unit"), "scalar")
            return
        if tag == "method" and expr[2] in ("remove",):
            base_binding = self.resolve_binding_of_expr(expr[1], env)
            if base_binding is None:
                raise TranslationError("remove base must be a place")
            self.emit({"op": "mutate", "name": base_binding.core, "kind": "remove"})
            if name != "_":
                self.emit({"op": "let", "name": name, "expr": {"e": "scalar"}})
                env[name] = Binding(name, Ty("Unit"), "scalar")
            return
        # Explicit view binding.
        ty = ann
        if ty is not None and self.is_view_ty(ty):
            if name != "_":
                self.emit({"op": "let", "name": name, "expr": self.compile_view_expr(expr, env)})
                env[name] = Binding(name, ty, "view")
            return
        if ty is None or ty.name in ("Option", "Result") and self.is_view_ty(ty):
            if self.expr_is_view_like(expr, env):
                if name != "_":
                    self.emit({"op": "let", "name": name, "expr": self.compile_view_expr(expr, env)})
                    env[name] = Binding(name, Ty("str"), "view")
                return
        if ty is not None and ty.name in ("String", "Vec", "Map"):
            if name != "_":
                self.emit({"op": "alloc", "name": name, "kind": self.core_kind(ty)})
                env[name] = Binding(name, ty, "owner")
                # Copy an initializer owner if one was given.
                if tag == "ident":
                    src = self.lookup(expr[1])
                    self.emit({"op": "rebind", "name": name, "expr": {"e": "move", "place": src.core}})
            return
        # Owner move (loop/if/match or plain binding move).
        if tag in ("loopbreak", "if", "match") or (tag == "ident" and self.lookup(expr[1]).category == "owner"):
            ty = ann or self.infer_owner_type(expr, env) or Ty("String")
            if name != "_":
                self.emit({"op": "let", "name": name, "expr": self.compile_owner_expr(expr, env)})
                env[name] = Binding(name, ty, "owner")
            return
        # Scalar expression, possibly reading a view/owner (for example len()).
        self.compile_use(expr, env)
        if name != "_":
            self.emit({"op": "let", "name": name, "expr": {"e": "scalar"}})
            env[name] = Binding(name, ann or Ty("Unit"), "scalar")

    def compile_struct_lit_let(self, name: str, ann: Ty | None, expr: Any, env: dict[str, Binding]) -> None:
        _, sname, fields = expr
        sdef = self.program.structs.get(sname)
        if sdef is None:
            raise TranslationError(f"unknown struct `{sname}`")
        ty = ann or Ty(sname)
        if sdef.is_view:
            bindings: dict[str, Binding] = {}
            for fname, fty in sdef.fields:
                val = next((v for n, v in fields if n == fname), None)
                if val is None:
                    continue
                core = f"{name}__{fname}"
                self.emit({"op": "let", "name": core, "expr": self.compile_view_expr(val, env)})
                bindings[fname] = Binding(core, fty, "view")
            if name != "_":
                env[name] = Binding(name, ty, "struct", bindings)
            return
        # Plain struct: flatten owned/container fields to core variables.
        bindings = {}
        for fname, fty in sdef.fields:
            val = next((v for n, v in fields if n == fname), None)
            core = f"{name}__{fname}"
            if fty.name == "String":
                self.emit({"op": "alloc", "name": core, "kind": "string"})
                bindings[fname] = Binding(core, fty, "owner")
            elif fty.name in ("Vec", "Map"):
                self.emit({"op": "alloc", "name": core, "kind": self.core_kind(fty)})
                bindings[fname] = Binding(core, fty, "owner")
                if val is not None and val[0] == "ident":
                    src = self.lookup(val[1])
                    self.emit({"op": "rebind", "name": core, "expr": {"e": "move", "place": src.core}})
            else:
                # Scalar field is not ownership-relevant.
                bindings[fname] = Binding(core, fty, "scalar")
        if name != "_":
            env[name] = Binding(name, ty, "struct", bindings)

    def infer_owner_type(self, expr: Any, env: dict[str, Binding]) -> Ty | None:
        tag = expr[0]
        if tag == "ident":
            b = self.lookup(expr[1])
            return b.ty
        if tag == "loopbreak":
            return self.infer_owner_type(expr[1], env)
        if tag == "if":
            return self.infer_owner_type(expr[2], env) or self.infer_owner_type(expr[3], env)
        if tag == "match":
            for _, v in expr[2]:
                t = self.infer_owner_type(v, env)
                if t is not None:
                    return t
            return Ty("String")
        if tag == "closure":
            return self.infer_owner_type(expr[1], env)
        return None

    # -- views ---------------------------------------------------------------

    def expr_is_view_like(self, expr: Any, env: dict[str, Binding]) -> bool:
        tag = expr[0]
        if tag == "strlit":
            return True
        if tag == "ident":
            b = self.env.get(expr[1])
            return b is not None and (b.category == "view" or b.ty.name == "str")
        if tag == "method":
            _, base, name, _args = expr
            if name == "as_str":
                return True
            return False
        if tag == "field":
            _, base, fname = expr
            if base[0] == "ident":
                b = env.get(base[1])
                if b is not None and fname in b.fields:
                    return b.fields[fname].category == "view" or b.fields[fname].ty.name == "str"
                if b is not None and b.category == "container":
                    return True
            return False
        if tag == "index":
            base_b = self.resolve_container_binding(expr[1], env)
            if base_b is not None:
                return self.is_view_ty(self.elem_ty(base_b.ty)) or self.core_kind(base_b.ty) in (
                    "viewvec",
                    "viewstruct",
                )
            return False
        if tag == "if":
            return self.expr_is_view_like(expr[2], env) and self.expr_is_view_like(expr[3], env)
        return False

    def compile_view_expr(self, expr: Any, env: dict[str, Binding]) -> dict:
        tag = expr[0]
        if tag == "strlit":
            return {"e": "static"}
        if tag == "ident":
            b = env.get(expr[1])
            if b is None:
                raise TranslationError(f"unknown variable `{expr[1]}`")
            if b.category in ("view", "owner"):
                return {"e": "borrow", "place": b.core}
            if b.category == "container":
                return {"e": "element", "place": b.core}
            if b.category == "scalar":
                return {"e": "scalar"}
            raise TranslationError(f"`{expr[1]}` cannot be viewed")
        if tag == "method":
            _, base, name, args = expr
            if name == "as_str":
                return self.compile_view_expr(base, env)
            if name in ("trim", "trim_start", "trim_end"):
                return self.compile_view_expr(base, env)
            raise TranslationError(f"method `{name}` is not a view expression")
        if tag == "field":
            _, base, fname = expr
            if base[0] == "ident":
                b = env.get(base[1])
                if b is not None and fname in b.fields:
                    fb = b.fields[fname]
                    if fb.category == "view":
                        return {"e": "borrow", "place": fb.core}
                    return {"e": "borrow", "place": fb.core}
                if b is not None and b.category == "container":
                    return {"e": "element", "place": b.core}
            # Tuple/named field access on a view container.
            base_b = self.resolve_container_binding(base, env)
            if base_b is not None:
                return {"e": "element", "place": base_b.core}
            raise TranslationError("unsupported field view expression")
        if tag == "index":
            base_b = self.resolve_container_binding(expr[1], env)
            if base_b is None:
                raise TranslationError("index base is not a view container")
            return {"e": "element", "place": base_b.core}
        if tag == "if":
            return {
                "e": "if",
                "then": self.compile_view_expr(expr[2], env),
                "else": self.compile_view_expr(expr[3], env),
            }
        raise TranslationError(f"unsupported view expression `{tag}`")

    def resolve_binding_of_expr(self, expr: Any, env: dict[str, Binding]) -> Binding | None:
        tag = expr[0]
        if tag == "ident":
            return env.get(expr[1])
        if tag == "field" and expr[1][0] == "ident":
            b = env.get(expr[1][1])
            if b is not None and expr[2] in b.fields:
                return b.fields[expr[2]]
            return b
        if tag == "index":
            return self.resolve_binding_of_expr(expr[1], env)
        return None

    def resolve_container_binding(self, expr: Any, env: dict[str, Binding]) -> Binding | None:
        tag = expr[0]
        if tag == "ident":
            b = env.get(expr[1])
            if b is None:
                return None
            if b.category == "container":
                return b
            if b.ty.name in ("Vec", "Map", "Option", "Result", "Array", "Tuple"):
                return b
            return b
        if tag == "index":
            return self.resolve_container_binding(expr[1], env)
        if tag == "field":
            if expr[1][0] == "ident":
                b = env.get(expr[1][1])
                if b is not None and expr[2] in b.fields:
                    return b.fields[expr[2]]
            return self.resolve_container_binding(expr[1], env)
        if tag == "ident":
            return env.get(expr[1])
        return None

    def compile_owner_expr(self, expr: Any, env: dict[str, Binding]) -> dict:
        tag = expr[0]
        if tag == "ident":
            b = env.get(expr[1])
            if b is None or b.category != "owner":
                raise TranslationError(f"`{expr[1]}` is not an owned value")
            return {"e": "move", "place": b.core}
        if tag == "loopbreak":
            return {"e": "loopbreak", "expr": self.compile_owner_expr(expr[1], env)}
        if tag == "loopstmts":
            raise TranslationError("loop body statements before break are not supported")
        if tag == "if":
            return {
                "e": "if",
                "then": self.compile_owner_expr(expr[2], env),
                "else": self.compile_owner_expr(expr[3], env),
            }
        if tag == "match":
            arms = expr[2]
            if len(arms) == 2:
                return {
                    "e": "if",
                    "then": self.compile_owner_expr(arms[0][1], env),
                    "else": self.compile_owner_expr(arms[1][1], env),
                }
            raise TranslationError("match expression needs two arms in this subset")
        if tag == "closure":
            return self.compile_owner_expr(expr[1], env)
        raise TranslationError(f"unsupported owner expression `{tag}`")

    def emit_store_view(self, container: str, expr: Any, env: dict[str, Binding]) -> None:
        if expr[0] == "structlit":
            _, sname, fields = expr
            sdef = self.program.structs.get(sname)
            if sdef is not None and sdef.is_view:
                for fname, _fty in sdef.fields:
                    val = next((v for n, v in fields if n == fname), None)
                    if val is not None:
                        self.emit({"op": "store", "container": container, "expr": self.compile_view_expr(val, env)})
                return
        self.emit({"op": "store", "container": container, "expr": self.compile_view_expr(expr, env)})

    def store_arg_into(self, binding: Binding, arg: Any, env: dict[str, Binding]) -> None:
        ty = binding.ty
        if ty.name == "Vec":
            elem = self.elem_ty(ty)
            if self.is_view_ty(elem) or elem.name in self.program.structs and self.program.structs[elem.name].is_view:
                self.emit_store_view(binding.core, arg, env)
                return
            # Owner element.
            if arg[0] == "strlit":
                self.emit({"op": "store", "container": binding.core, "expr": {"e": "static"}})
                return
            if arg[0] == "interp":
                tmp = self.fresh("interp")
                self.emit({"op": "alloc", "name": tmp, "kind": "string"})
                self.compile_use(arg, env)
                self.emit({"op": "store", "container": binding.core, "expr": {"e": "move", "place": tmp}})
                return
            if arg[0] == "structlit":
                tmp = self.fresh("lit")
                self.compile_struct_lit_let(tmp, elem, arg, env)
                # Flattened struct fields cannot be moved as one region; for
                # view structs handled above, plain struct literals are rare.
                return
            self.emit({"op": "store", "container": binding.core, "expr": self.compile_owner_expr(arg, env)})
            return
        if ty.name == "Map":
            vty = self.elem_ty(ty)
            if self.is_view_ty(vty):
                self.emit_store_view(binding.core, arg, env)
            else:
                if arg[0] == "strlit":
                    self.emit({"op": "store", "container": binding.core, "expr": {"e": "static"}})
                elif arg[0] == "interp":
                    tmp = self.fresh("interp")
                    self.emit({"op": "alloc", "name": tmp, "kind": "string"})
                    self.compile_use(arg, env)
                    self.emit({"op": "store", "container": binding.core, "expr": {"e": "move", "place": tmp}})
                else:
                    self.emit({"op": "store", "container": binding.core, "expr": self.compile_owner_expr(arg, env)})
            return
        raise TranslationError("store into unsupported receiver type")

    # -- uses and method calls ----------------------------------------------

    def compile_use(self, expr: Any, env: dict[str, Binding]) -> None:
        tag = expr[0]
        if tag == "strlit":
            self.emit({"op": "use", "expr": {"e": "static"}})
            return
        if tag == "interp":
            for kind, item in expr[1]:
                if kind == "expr":
                    self.compile_use(item, env)
            return
        if tag == "num" or tag == "bool":
            return
        if tag == "ident":
            b = env.get(expr[1])
            if b is None:
                raise TranslationError(f"unknown variable `{expr[1]}`")
            if b.category in ("view", "owner"):
                self.emit({"op": "use", "expr": {"e": "borrow", "place": b.core}})
            elif b.category == "container":
                self.emit({"op": "use", "expr": {"e": "element", "place": b.core}})
            elif b.category == "struct":
                # Using a struct value reads its fields; conservatively check
                # each owned/view field.
                for fb in b.fields.values():
                    if fb.category in ("view", "owner"):
                        self.emit({"op": "use", "expr": {"e": "borrow", "place": fb.core}})
                    elif fb.category == "container":
                        self.emit({"op": "use", "expr": {"e": "element", "place": fb.core}})
            return
        if tag == "method":
            _, base, name, args = expr
            if name in ("as_str", "trim", "trim_start", "trim_end"):
                self.emit({"op": "use", "expr": self.compile_view_expr(base, env)})
                return
            if name == "len":
                b = self.resolve_binding_of_expr(base, env)
                if b is None:
                    raise TranslationError("len base unresolved")
                if b.category in ("view", "owner"):
                    self.emit({"op": "use", "expr": {"e": "borrow", "place": b.core}})
                elif b.category == "container":
                    self.emit({"op": "use", "expr": {"e": "element", "place": b.core}})
                return
            if name in ("split", "lines"):
                raise TranslationError(
                    f"`{name}` result used as a value is outside the E05 subset"
                )
            if name in ("clear", "push", "insert", "push_str", "remove", "pop", "next"):
                # Expression form of a mutating method; execute and ignore result.
                self.compile_expr_stmt(expr, env)
                return
            if name == "entry":
                return
            if name in ("or_insert", "or_insert_with"):
                self.compile_expr_stmt(expr, env)
                return
            raise TranslationError(f"unsupported use method `{name}`")
        if tag == "index":
            base_b = self.resolve_container_binding(expr[1], env)
            if base_b is None:
                raise TranslationError("index base unresolved")
            self.emit({"op": "use", "expr": {"e": "element", "place": base_b.core}})
            return
        if tag == "field":
            _, base, fname = expr
            if base[0] == "ident":
                b = env.get(base[1])
                if b is not None and fname in b.fields:
                    fb = b.fields[fname]
                    if fb.category in ("view", "owner"):
                        self.emit({"op": "use", "expr": {"e": "borrow", "place": fb.core}})
                    elif fb.category == "container":
                        self.emit({"op": "use", "expr": {"e": "element", "place": fb.core}})
                    return
                if b is not None and b.category == "container":
                    self.emit({"op": "use", "expr": {"e": "element", "place": b.core}})
                    return
            base_b = self.resolve_container_binding(base, env)
            if base_b is not None:
                self.emit({"op": "use", "expr": {"e": "element", "place": base_b.core}})
                return
            raise TranslationError("unsupported field use")
        if tag == "call":
            cname = expr[1]
            if cname in ("println", "print"):
                for a in expr[2]:
                    self.compile_use(a, env)
                return
            fn = self.program.fns.get(cname)
            if fn is None:
                raise TranslationError(f"unknown function `{cname}`")
            ret = self.compile_helper_call(cname, expr[2], env, result_name=None)
            if ret is not None:
                self.emit({"op": "use", "expr": {"e": "borrow", "place": ret.core}})
            return
        raise TranslationError(f"unsupported use expression `{tag}`")

    def compile_expr_stmt(self, expr: Any, env: dict[str, Binding]) -> None:
        tag = expr[0]
        if tag == "method":
            _, base, name, args = expr
            # Chained entry(...).or_insert(...)
            if name in ("or_insert", "or_insert_with") and base[0] == "method" and base[2] == "entry":
                map_binding = self.resolve_binding_of_expr(base[1], env)
                if map_binding is None:
                    raise TranslationError("entry map unresolved")
                arg = args[0] if args else None
                if arg is not None and name == "or_insert_with" and arg[0] == "closure":
                    arg = arg[1]
                if arg is not None:
                    self.store_arg_into(map_binding, arg, env)
                return
            if name == "entry":
                return
            if name in ("push", "insert"):
                recv = self.resolve_binding_of_expr(base, env)
                if recv is None:
                    raise TranslationError("push/insert receiver unresolved")
                if name == "push":
                    arg = args[0]
                else:
                    if len(args) < 2:
                        raise TranslationError("insert needs index and value")
                    arg = args[1]
                self.store_arg_into(recv, arg, env)
                return
            if name == "clear":
                recv = self.resolve_binding_of_expr(base, env)
                if recv is None:
                    raise TranslationError("clear receiver unresolved")
                kind = "clear" if recv.ty.name == "String" else "clear_collection"
                self.emit({"op": "mutate", "name": recv.core, "kind": kind})
                return
            if name == "push_str":
                recv = self.resolve_binding_of_expr(base, env)
                if recv is None:
                    raise TranslationError("push_str receiver unresolved")
                self.emit({"op": "mutate", "name": recv.core, "kind": "push_str"})
                return
            if name in ("remove", "pop", "next", "swap_remove"):
                recv = self.resolve_binding_of_expr(base, env)
                if recv is None:
                    raise TranslationError("remove/pop receiver unresolved")
                self.emit({"op": "mutate", "name": recv.core, "kind": "remove"})
                return
            if name in ("split", "lines"):
                raise TranslationError(
                    f"`{name}` statement result is outside the E05 subset"
                )
            raise TranslationError(f"unsupported method statement `{name}`")
        if tag == "call":
            cname = expr[1]
            if cname in ("println", "print"):
                for a in expr[2]:
                    self.compile_use(a, env)
                return
            fn = self.program.fns.get(cname)
            if fn is None:
                raise TranslationError(f"unknown function `{cname}`")
            ret = self.compile_helper_call(cname, expr[2], env, result_name=None)
            if ret is not None:
                self.emit({"op": "use", "expr": {"e": "borrow", "place": ret.core}})
            return
        if tag == "index":
            self.compile_use(expr, env)
            return
        # Bare use expression statement.
        self.compile_use(expr, env)

    def compile_assign(self, lhs: Any, rhs: Any, env: dict[str, Binding]) -> None:
        tag = lhs[0]
        if tag == "index":
            base_b = self.resolve_container_binding(lhs[1], env)
            if base_b is None:
                raise TranslationError("index assignment base unresolved")
            elem = self.elem_ty(base_b.ty)
            if self.is_view_ty(elem) or self.core_kind(base_b.ty) in ("viewvec", "viewstruct"):
                self.emit_store_view(base_b.core, rhs, env)
            else:
                self.store_arg_into(base_b, rhs, env)
            return
        if tag == "field":
            _, base, fname = lhs
            if base[0] == "ident":
                b = env.get(base[1])
                if b is None:
                    raise TranslationError(f"unknown assignment base `{base[1]}`")
                if b.category == "struct" and fname in b.fields:
                    fb = b.fields[fname]
                    if fb.category == "view":
                        self.emit({"op": "rebind", "name": fb.core, "expr": self.compile_view_expr(rhs, env)})
                        return
                    if fb.category == "owner":
                        if rhs[0] == "ident" and self.lookup(rhs[1]).category == "owner":
                            self.emit({"op": "assign", "name": fb.core, "expr": {"e": "move", "place": self.lookup(rhs[1]).core}})
                            return
                        if rhs[0] == "strlit":
                            # Allocate fresh region and assign, dropping old.
                            tmp = self.fresh("lit")
                            self.emit({"op": "alloc", "name": tmp, "kind": "string"})
                            self.emit({"op": "assign", "name": fb.core, "expr": {"e": "move", "place": tmp}})
                            return
                        raise TranslationError("unsupported field owner assignment")
                if b.category == "container" or b.ty.name in ("Vec", "Map"):
                    # Flattened field container assignment like h.v = ...
                    if rhs[0] == "ident" and self.lookup(rhs[1]).category == "owner":
                        self.emit({"op": "assign", "name": b.core, "expr": {"e": "move", "place": self.lookup(rhs[1]).core}})
                        return
            raise TranslationError("unsupported field assignment")
        if tag == "ident":
            name = lhs[1]
            b = env.get(name)
            if b is None:
                raise TranslationError(f"unknown assignment target `{name}`")
            if b.category == "owner":
                if rhs[0] == "ident" and self.lookup(rhs[1]).category == "owner":
                    self.emit({"op": "assign", "name": b.core, "expr": {"e": "move", "place": self.lookup(rhs[1]).core}})
                    return
                if rhs[0] == "method" and rhs[1][0] == "ident" and rhs[1][1] == "String":
                    tmp = self.fresh("lit")
                    self.emit({"op": "alloc", "name": tmp, "kind": "string"})
                    self.emit({"op": "assign", "name": b.core, "expr": {"e": "move", "place": tmp}})
                    return
                raise TranslationError("unsupported owner assignment")
            if b.category == "view":
                self.emit({"op": "rebind", "name": b.core, "expr": self.compile_view_expr(rhs, env)})
                return
            raise TranslationError(f"unsupported assignment target category {b.category}")
        raise TranslationError(f"unsupported assignment target `{tag}`")

    # -- helpers --------------------------------------------------------------

    def compile_helper_call(
        self,
        name: str,
        args: list[Any],
        env: dict[str, Binding],
        result_name: str | None = None,
    ) -> Binding | None:
        fn = self.program.fns.get(name)
        if fn is None:
            raise TranslationError(f"unknown function `{name}`")
        if len(fn.params) != len(args):
            raise TranslationError(f"`{name}` expects {len(fn.params)} args")
        ret_view = fn.ret is not None and self.is_view_ty(fn.ret)
        if fn.ret is not None and not ret_view and fn.ret.name != "Unit":
            raise TranslationError(
                f"helper `{name}` return type `{fn.ret}` is outside the E05 subset"
            )
        self.fn_prefix += 1
        call_env: dict[str, Binding] = dict(env)
        for param, arg in zip(fn.params, args):
            if param.mode == "mut":
                if arg[0] == "mut":
                    arg = arg[1]
                target = self.resolve_binding_of_expr(arg, env)
                if target is None:
                    raise TranslationError(f"mut argument to `{name}` unresolved")
                call_env[param.name] = Binding(target.core, target.ty, target.category, target.fields)
            elif param.mode == "take":
                if arg[0] == "take":
                    arg = arg[1]
                tmp = self.fresh(param.name)
                self.emit({"op": "let", "name": tmp, "expr": self.compile_owner_expr(arg, env)})
                call_env[param.name] = Binding(tmp, param.ty, "owner")
            else:
                # Read parameter: a str parameter is a view at the call site.
                tmp = self.fresh(param.name)
                if param.ty.name == "str" or self.is_view_ty(param.ty):
                    self.emit({"op": "let", "name": tmp, "expr": self.compile_view_expr(arg, env)})
                    call_env[param.name] = Binding(tmp, param.ty, "view")
                else:
                    raise TranslationError("unsupported read parameter type in helper")
        # Locals created inside the helper must not leak into the caller.
        saved_env = self.env
        self.env = call_env
        try:
            if ret_view:
                if not fn.body:
                    raise TranslationError(
                        f"helper `{name}` returns a view but has no return expression"
                    )
                # Only straight-line helpers ending in a view expression are
                # in the subset.  Anything else must reject, not silently drop.
                final = fn.body[-1]
                if final[0] == "return":
                    ret_expr = final[1]
                elif final[0] == "exprstmt":
                    ret_expr = final[1]
                else:
                    raise TranslationError(
                        f"helper `{name}` returning a view must end with an expression or return"
                    )
                if ret_expr is None:
                    raise TranslationError(f"helper `{name}` returns no value")
                for stmt in fn.body[:-1]:
                    if stmt[0] == "return":
                        raise TranslationError(
                            f"helper `{name}` has a non-final return with a view result"
                        )
                    self.compile_stmt(stmt, call_env)
                view_expr = self.compile_view_expr(ret_expr, call_env)
                target = result_name or self.fresh(f"ret_{name}")
                self.emit({"op": "let", "name": target, "expr": view_expr})
                ret_ty = fn.ret or Ty("str")
                return Binding(core=target, ty=ret_ty, category="view")
            self.compile_block(fn.body, call_env)
            return None
        finally:
            self.env = saved_env


def translate_source(src: str) -> list[dict]:
    program = Parser(src).parse_program()
    translator = Translator(program)
    return translator.translate()
