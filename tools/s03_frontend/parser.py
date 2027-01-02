"""Clean-room recursive-descent Slime parser derived from docs/spec/01-grammar-and-types.md §2."""

from __future__ import annotations

from dataclasses import dataclass, field

from .lexer import Diagnostic, Token


@dataclass
class AstItem:
    kind: str  # fn, struct, enum, trait, impl, type, const, mod, use, test, capability
    name: str
    is_pub: bool
    attrs: list[str]
    uses: set[str]
    has_uses: bool
    line: int
    col: int
    body_tokens: list[Token] = field(default_factory=list)
    params: list[tuple[str, str, bool]] = field(default_factory=list)  # (name, type_text, is_mut)
    ret_ty: str = ""
    fields: list[str] = field(default_factory=list)
    variants: list[str] = field(default_factory=list)
    is_copy: bool = False
    is_linear: bool = False
    is_no_alloc: bool = False
    is_gpu: bool = False
    is_extern: bool = False


@dataclass
class ParsedModule:
    items: list[AstItem]
    diagnostics: list[Diagnostic]


class _Parser:
    def __init__(self, tokens: list[Token]) -> None:
        self.tokens = tokens
        self.pos = 0
        self.diags: list[Diagnostic] = []

    def cur(self) -> Token:
        return self.tokens[min(self.pos, len(self.tokens) - 1)]

    def peek(self, off: int = 1) -> Token:
        return self.tokens[min(self.pos + off, len(self.tokens) - 1)]

    def at(self, kind: str, text: str | None = None) -> bool:
        t = self.cur()
        return t.kind == kind and (text is None or t.text == text)

    def eat(self) -> Token:
        t = self.cur()
        if self.pos < len(self.tokens) - 1:
            self.pos += 1
        return t

    def expect_op(self, op: str) -> bool:
        if self.at("OP", op):
            self.eat()
            return True
        t = self.cur()
        self.diags.append(Diagnostic("E0101", f"expected `{op}`, found `{t.text or t.kind}`", t.line, t.col))
        return False

    def skip_balanced(self, open_op: str, close_op: str) -> list[Token]:
        out: list[Token] = []
        if not self.expect_op(open_op):
            return out
        depth = 1
        start_t = self.tokens[max(0, self.pos - 1)]
        while not self.at("EOF") and depth > 0:
            t = self.eat()
            if t.kind == "OP" and t.text == open_op:
                depth += 1
                out.append(t)
            elif t.kind == "OP" and t.text == close_op:
                depth -= 1
                if depth > 0:
                    out.append(t)
            else:
                out.append(t)
        if depth != 0:
            self.diags.append(Diagnostic("E0101", f"unclosed `{open_op}`", start_t.line, start_t.col))
        return out

    def skip_generics(self) -> None:
        if not (self.at("OP", "<") or (self.at("OP", ".") and self.peek().text == "<")):
            return
        if self.at("OP", "."):
            self.eat()
        depth = 0
        while not self.at("EOF"):
            t = self.eat()
            if t.kind == "OP" and t.text == "<":
                depth += 1
            elif t.kind == "OP" and t.text == ">":
                depth -= 1
                if depth <= 0:
                    break
            elif t.kind == "OP" and t.text == ">>":
                depth -= 2
                if depth <= 0:
                    break

    def parse_attrs(self) -> list[str]:
        attrs: list[str] = []
        while self.at("OP", "@"):
            self.eat()
            prefix = ""
            if self.at("OP", "!"):
                prefix = "!"
                self.eat()
            name = ""
            if self.cur().kind in ("IDENT", "KW"):
                name = self.eat().text
            if self.at("OP", "("):
                inner = self.skip_balanced("(", ")")
                attrs.append(prefix + name + "(" + "".join(x.text for x in inner) + ")")
            else:
                attrs.append(prefix + name)
        return attrs

    def parse_type_text(self) -> str:
        parts: list[str] = []
        angle = 0
        paren = 0
        bracket = 0
        while not self.at("EOF"):
            t = self.cur()
            if angle == 0 and paren == 0 and bracket == 0:
                if t.kind == "OP" and t.text in (",", ")", "}", ";", "=", "{"):
                    break
                if t.kind == "KW" and t.text in ("uses", "where", "requires", "ensures", "invariant", "decreases"):
                    break
                if t.kind == "IDENT" and t.text in ("uses", "requires", "ensures", "from"):
                    break
            self.eat()
            parts.append(t.text)
            if t.kind == "OP":
                if t.text == "<":
                    angle += 1
                elif t.text == ">":
                    angle = max(0, angle - 1)
                elif t.text == ">>":
                    angle = max(0, angle - 2)
                elif t.text == "(":
                    paren += 1
                elif t.text == ")":
                    paren = max(0, paren - 1)
                elif t.text == "[":
                    bracket += 1
                elif t.text == "]":
                    bracket = max(0, bracket - 1)
        return " ".join(parts)

    def parse_params(self) -> list[tuple[str, str, bool]]:
        params: list[tuple[str, str, bool]] = []
        if not self.expect_op("("):
            return params
        while not self.at("EOF") and not self.at("OP", ")"):
            # Skip optional param attrs like @uniform, @location(0), @binding(0,0)
            while self.at("OP", "@"):
                self.parse_attrs()
            is_mut = False
            if self.at("KW", "mut"):
                is_mut = True
                self.eat()
            elif self.at("KW", "take"):
                self.eat()
            if self.at("KW", "self") or self.cur().kind == "IDENT":
                pname = self.eat().text
                pty = ""
                if self.at("OP", ":"):
                    self.eat()
                    pty = self.parse_type_text()
                params.append((pname, pty, is_mut))
            else:
                self.eat()
            if self.at("OP", ","):
                self.eat()
        self.expect_op(")")
        return params

    def parse_uses(self) -> tuple[bool, set[str]]:
        if not self.at("KW", "uses"):
            return False, set()
        self.eat()
        effs: set[str] = set()
        if self.at("OP", "{"):
            inner = self.skip_balanced("{", "}")
            for tok in inner:
                if tok.kind == "IDENT":
                    effs.add(tok.text)
        return True, effs

    def skip_clauses(self) -> None:
        while not self.at("EOF") and not self.at("OP", "{") and not self.at("OP", ";"):
            if self.at("KW", "where") or self.at("KW", "with") or (self.cur().kind == "IDENT" and self.cur().text in ("requires", "ensures", "invariant", "decreases")):
                self.eat()
                while not self.at("EOF") and not self.at("OP", "{") and not self.at("OP", ";"):
                    if self.at("OP", "("):
                        self.skip_balanced("(", ")")
                    elif self.at("OP", "["):
                        self.skip_balanced("[", "]")
                    else:
                        self.eat()
            else:
                break

    def parse_module(self) -> ParsedModule:
        items: list[AstItem] = []
        while not self.at("EOF"):
            if self.at("OP", ";"):
                self.eat()
                continue
            item = self.parse_item()
            if item is not None:
                items.append(item)
        return ParsedModule(items, self.diags)

    def parse_item(self) -> AstItem | None:
        attrs = self.parse_attrs()
        is_pub = False
        if self.at("KW", "pub"):
            is_pub = True
            self.eat()
            if self.at("OP", "("):
                self.skip_balanced("(", ")")
        is_extern = False
        if self.at("KW", "extern"):
            is_extern = True
            self.eat()
            if self.at("STR"):
                self.eat()
        if self.at("KW", "capability"):
            self.eat()
        if self.at("IDENT", "view") and self.peek().kind == "KW" and self.peek().text == "struct":
            self.eat()
        t = self.cur()
        if not self.cur().kind == "KW" and attrs and all(a.startswith("!") for a in attrs):
            return None
        is_copy = any(a == "copy" or a.startswith("copy(") for a in attrs)
        is_linear = any(a == "linear" or a.startswith("linear(") for a in attrs)
        is_no_alloc = any(a == "no_alloc" or a.startswith("no_alloc(") for a in attrs)
        is_gpu = any(a.startswith("gpu") or a.startswith("cpu_gpu") for a in attrs)

        if self.at("KW", "fn"):
            self.eat()
            name = self.eat().text if self.cur().kind in ("IDENT", "KW") else ""
            self.skip_generics()
            params = self.parse_params()
            ret_ty = ""
            if self.at("OP", "->"):
                self.eat()
                ret_ty = self.parse_type_text()
            if self.at("IDENT", "from"):
                self.eat()
                while not self.at("EOF") and not self.at("OP", "{") and not self.at("OP", ";") and not self.at("KW", "uses") and not self.at("KW", "where"):
                    self.eat()
            has_uses, uses = self.parse_uses()
            self.skip_clauses()
            # Also allow `uses` after `where`
            if not has_uses and self.at("KW", "uses"):
                has_uses, uses = self.parse_uses()
            body: list[Token] = []
            if self.at("OP", "{"):
                body = self.skip_balanced("{", "}")
            elif self.at("OP", ";"):
                self.eat()
            elif not is_extern:
                # Forward decl inside trait allowed; top-level non-extern fn with no body is fine only in traits
                pass
            return AstItem(
                "fn", name, is_pub, attrs, uses, has_uses, t.line, t.col,
                body, params, ret_ty, [], [], is_copy, is_linear, is_no_alloc, is_gpu, is_extern,
            )

        if self.at("KW", "test"):
            self.eat()
            name = self.eat().text if self.at("STR") or self.cur().kind == "IDENT" else "test"
            has_uses = False
            uses: set[str] = set()
            while not self.at("EOF") and not self.at("OP", "{"):
                if self.at("OP", "("):
                    self.skip_balanced("(", ")")
                elif self.at("KW", "uses"):
                    has_uses, uses = self.parse_uses()
                elif self.cur().kind == "IDENT" and self.cur().text in ("releases", "replay"):
                    self.eat()
                    if self.at("STR"):
                        self.eat()
                else:
                    self.eat()
            body = self.skip_balanced("{", "}") if self.at("OP", "{") else []
            return AstItem("test", name, False, attrs, uses, has_uses, t.line, t.col, body)

        if self.at("KW", "struct"):
            self.eat()
            name = self.eat().text if self.cur().kind in ("IDENT", "KW") else ""
            self.skip_generics()
            self.skip_clauses()
            fields: list[str] = []
            if self.at("OP", "{"):
                body = self.skip_balanced("{", "}")
                k = 0
                while k < len(body):
                    if body[k].kind == "OP" and body[k].text == ":" and k > 0 and body[k - 1].kind == "IDENT":
                        fields.append(body[k - 1].text)
                    k += 1
            elif self.at("OP", "("):
                self.skip_balanced("(", ")")
            return AstItem("struct", name, is_pub, attrs, set(), False, t.line, t.col, [], [], "", fields, [], is_copy, is_linear)

        if self.at("KW", "enum"):
            self.eat()
            name = self.eat().text if self.cur().kind in ("IDENT", "KW") else ""
            self.skip_generics()
            self.skip_clauses()
            variants: list[str] = []
            if self.at("OP", "{"):
                body = self.skip_balanced("{", "}")
                depth = 0
                expect_v = True
                for tok in body:
                    if tok.kind == "OP" and tok.text in ("(", "{", "["):
                        depth += 1
                    elif tok.kind == "OP" and tok.text in (")", "}", "]"):
                        depth = max(0, depth - 1)
                    elif depth == 0 and tok.kind == "OP" and tok.text == ",":
                        expect_v = True
                    elif depth == 0 and expect_v and tok.kind == "IDENT":
                        variants.append(tok.text)
                        expect_v = False
            return AstItem("enum", name, is_pub, attrs, set(), False, t.line, t.col, [], [], "", [], variants, is_copy, is_linear)

        if self.at("KW", "trait") or self.at("KW", "impl"):
            kind = self.eat().text
            name = ""
            if self.cur().kind in ("IDENT", "KW"):
                name = self.cur().text
            while not self.at("EOF") and not self.at("OP", "{") and not self.at("OP", ";"):
                self.eat()
            body = self.skip_balanced("{", "}") if self.at("OP", "{") else []
            return AstItem(kind, name, is_pub, attrs, set(), False, t.line, t.col, body)

        if self.at("KW", "mod"):
            self.eat()
            name = self.eat().text if self.cur().kind in ("IDENT", "KW") else ""
            body = self.skip_balanced("{", "}") if self.at("OP", "{") else []
            if self.at("OP", ";"):
                self.eat()
            return AstItem("mod", name, is_pub, attrs, set(), False, t.line, t.col, body)

        if self.at("KW", "use"):
            self.eat()
            path_parts: list[str] = []
            use_items: list[Token] = []
            while not self.at("EOF") and not self.at("OP", ";"):
                if self.cur().kind == "OP" and self.cur().text == "{":
                    use_items = self.skip_balanced("{", "}")
                    break
                nxt = self.cur()
                # Stop when next top-level item starts (newline-terminated use)
                if nxt.line > t.line and nxt.kind in ("KW", "OP") and nxt.text in ("pub", "fn", "struct", "enum", "trait", "impl", "const", "type", "mod", "use", "test", "@"):
                    break
                path_parts.append(self.eat().text)
            if self.at("OP", ";"):
                self.eat()
            return AstItem("use", "".join(path_parts), is_pub, attrs, set(), False, t.line, t.col, use_items)

        if self.at("KW", "const") or self.at("KW", "type"):
            kind = self.eat().text
            name = self.eat().text if self.cur().kind in ("IDENT", "KW") else ""
            body = []
            while not self.at("EOF") and not self.at("OP", ";"):
                nxt = self.cur()
                if nxt.line > t.line and nxt.kind in ("KW", "OP") and nxt.text in ("pub", "fn", "struct", "enum", "trait", "impl", "const", "type", "mod", "use", "test", "@"):
                    break
                if nxt.kind == "OP" and nxt.text == "{":
                    body.extend(self.skip_balanced("{", "}"))
                    if kind == "type":
                        break
                elif nxt.kind == "OP" and nxt.text == "(":
                    body.extend(self.skip_balanced("(", ")"))
                elif nxt.kind == "OP" and nxt.text == "[":
                    body.extend(self.skip_balanced("[", "]"))
                else:
                    body.append(self.eat())
            if self.at("OP", ";"):
                self.eat()
            return AstItem(kind, name, is_pub, attrs, set(), False, t.line, t.col, body)

        if self.at("KW", "extern"):
            self.eat()
            return None

        # Unexpected top-level token -> real parse error!
        self.diags.append(Diagnostic("E0101", f"unexpected top-level token `{t.text}`", t.line, t.col))
        self.eat()
        return None


def parse(tokens: list[Token]) -> ParsedModule:
    return _Parser(tokens).parse_module()
