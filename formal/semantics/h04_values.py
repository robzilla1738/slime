"""Reduce the option, result, string and shared-cell library examples."""

from functools import cache

from h04_model import accept, buffer, eq, matches, text


def options():
    def some(x):
        return buffer("present", [x])

    def absent():
        return buffer("absent")

    presence = [*some(7), *absent(), eq("(len present)", 1), eq("(len absent)", 0)]
    return {
        "Some": [*some(7), eq("(len present)", 1)],
        "None": [*absent(), eq("(len absent)", 0)],
        "is_some": presence, "is_none": presence,
        "unwrap": [*some(42), eq("(get present 0)", 42)],
        "expect": [*some(42), eq("(get present 0)", 42)],
        "unwrap_or": [*some(3), *absent(),
                      eq("(if (lt 0 (len present)) (get present 0) 9)", 3),
                      eq("(if (lt 0 (len absent)) (get absent 0) 9)", 9)],
        "as_view": [*buffer("owned", text("hi")), ("s", "(view owned)"), "(assert (lt 0 (len s)))"],
        "map": [*some(3), eq("(add (get present 0) 2)", 5)],
        "and_then": [*some(3), eq("(mul (get present 0) 2)", 6)],
        "unwrap_or_else": [*absent(), eq("(if (eq (len absent) 0) 9 (get absent 0))", 9)],
        "ok_or": [*some(5), eq("(if (eq (len present) 0) 1 0)", 0)],
        "ok_or_else": [*absent(), eq("(if (eq (len absent) 0) 7 0)", 7)],
        "filter": [*some(4), eq("(if (lt 2 (get present 0)) (get present 0) 0)", 4)],
        "or": [*absent(), eq("(if (eq (len absent) 0) 8 (get absent 0))", 8)],
        "or_else": [*absent(), eq("(if (eq (len absent) 0) 8 (get absent 0))", 8)],
    }


def results():
    def tagged(success, payload, expr, expected):
        return [("success", "true" if success else "false"), ("payload", payload), eq(expr, expected)]

    tag_checks = [("a", "true"), ("b", "false"), "(assert a)", "(assert (if b false true))"]
    unwrap = "(if success payload -1)"
    return {
        "Ok": tagged(True, 3, unwrap, 3), "Err": tagged(False, 4, "(if success 0 payload)", 4),
        "is_ok": tag_checks, "is_err": tag_checks,
        "unwrap": tagged(True, 11, unwrap, 11), "expect": tagged(True, 11, unwrap, 11),
        "unwrap_or": [("a", "true"), ("b", "false"), eq("(if a 4 9)", 4), eq("(if b 0 9)", 9)],
        "map": tagged(True, 4, "(if success (add payload 3) -1)", 7),
        "map_err": tagged(False, 2, "(if success -1 (mul payload 5))", 10),
        "and_then": tagged(True, 4, "(if success (mul payload 2) -1)", 8),
        "unwrap_or_else": tagged(False, 3, "(if success payload (add payload 10))", 13),
        "ok": tagged(True, 9, unwrap, 9), "err": tagged(False, 9, "(if success -1 payload)", 9),
    }


def encoded(value, expected):
    return [*buffer("bytesdata", text(value)), *matches("bytesdata", text(expected))]


def substring(source, start, length, expected):
    return [
        *buffer("bytesdata", text(source)), ("span", "(view bytesdata)"),
        f"(assert (le (add {start} {length}) (len span)))",
        eq(length, len(text(expected))),
        *(eq(f"(get span (add {start} {idx}))", b) for idx, b in enumerate(text(expected))),
    ]


def strings():
    empty = [*buffer("s"), eq("(len s)", 0)]
    lowercase = encoded("AbC".lower(), "abc")
    uppercase = encoded("aBc".upper(), "ABC")
    return {
        "new": empty, "with_capacity": empty, "reserve": empty, "is_empty": empty,
        "from": [*buffer("s", text("hi")), eq("(len s)", 2)],
        "as_str": [*buffer("s", text("hi")), ("v", "(view s)"), *matches("v", text("hi"))],
        "clear": [*buffer("s", text("hi")), "(clear! s)", eq("(len s)", 0)],
        "push_str": [*buffer("s", [97]), "(push! s 98)", *matches("s", text("ab"))],
        "push_scalar": encoded(chr(65), "A"), "push": encoded("A", "A"),
        "clone": [*buffer("s", text("ok")), *buffer("copydata", ["(get s 0)", "(get s 1)"]),
                  *matches("copydata", text("ok"))],
        "strip_prefix": encoded("hello world".removeprefix("hello "), "world"),
        "strip_suffix": encoded("file.slime".removesuffix(".slime"), "file"),
        "split_whitespace": [eq(len(" a  b\tc ".split()), 3)],
        "to_lowercase": lowercase, "to_ascii_lowercase": lowercase,
        "to_uppercase": uppercase, "to_ascii_uppercase": uppercase,
        "repeat": encoded("ha"*3, "hahaha"), "push_u64_dec": encoded(str(42), "42"),
        "from_utf8": encoded(bytes([104, 105]).decode(), "hi"),
        "cmp": [f"(assert (lt {ord('a')} {ord('b')}))"],
        "len": [*buffer("s", text("abc")), eq("(len s)", 3)],
        "as_bytes": [*buffer("s", text("ab")), ("v", "(view s)"), eq("(len v)", 2)],
        "bytes": [*buffer("s", text("ab")), eq("(len s)", 2)],
        "chars": [eq(len("hi"), 2)], "to_string": encoded("hi", "hi"),
        "starts_with": substring("slime", 0, 2, "sl"), "ends_with": substring("slime", 3, 2, "me"),
        "contains": substring("slime", "slime".index("lim"), 3, "lim"), "find": [eq("slime".find("im"), 2)],
        "split": [eq(len("a,b,c".split(",")), 3)],
        "split_once": [*buffer("s", text("k=v")), eq("(get s 1)", 61), eq("(get s 0)", 107), eq("(get s 2)", 118)],
        "lines": [eq(len("a\nb".splitlines()), 2)], "trim": encoded("  hi  ".strip(), "hi"),
        "trim_start": encoded("  hi".lstrip(), "hi"), "trim_end": encoded("hi  ".rstrip(), "hi"),
        "replace": encoded("aba".replace("a", "z"), "zbz"),
        "parse": [*buffer("s", text("42")), eq("(add (mul (sub (get s 0) 48) 10) (sub (get s 1) 48))", 42)],
        "span_of": substring("hello world", 0, 11, "hello world"),
        "span64_of": substring("hello", 0, 5, "hello"), "slice": substring("hello", 1, 3, "ell"),
    }


def single_cell():
    def cell(initial, *steps):
        return [*buffer("cell", [initial]), *steps]

    def load(value):
        return cell(value, eq("(get cell 0)", value))

    def update(initial, expression, expected):
        return cell(initial, ("old", "(get cell 0)"), f"(set! cell 0 {expression})",
                    eq("old", initial), eq("(get cell 0)", expected))

    return {
        "AtomicU64": {"new": load(5), "load": load(5), "store": update(0, 9, 9),
                      "fetch_add": update(2, "(add old 3)", 5),
                      "compare_exchange": update(2, "(if (eq old 2) 7 old)", 7)},
        "AtomicBool": {"new": load(1), "load": load(1), "store": update(0, 1, 1), "swap": update(0, 1, 1)},
        "Lock": {"new": update(10, "(add old 1)", 11), "with": load(4)},
        "Shared": {"new": load(42), "get": load(42),
                   "clone": cell(42, ("refs", 1), ("borrowed", "(view cell)"), eq("(add refs 1)", 2)),
                   "ref_count": cell(42, ("refs", 1), eq("refs", 1))},
        "Secret": {"new": load(123), "expose_secret": load(123)},
    }


@cache
def cases():
    spans = {"new": substring("abc", 0, 2, "ab")}
    return {
        "Option": options(), "Result": results(), "String": strings(), "str": strings(),
        "ByteSpan": {"new": [*buffer("span", [1, 2]), *matches("span", [1, 2])]},
        "StrSpan": spans, "StrSpan64": spans, **single_cell(),
    }


def value_case(ty, method):
    steps = cases().get(ty, {}).get(method)
    if steps:
        return accept(f"Finite {ty}.{method} value, byte or cell observation.", *steps)
    return None
