"""Closed literal reductions and monomorphic Core bodies for language fixtures."""

from fractions import Fraction
import math
import struct

from h04_model import accept, buffer, eq, matches, text, total


def wide(value):
    # Three base-2^16 limbs suffice for these nonnegative literals.
    assert 0 <= value < 1 << 48
    return [(value >> shift) & 65535 for shift in (0, 16, 32)]


def compare_literal(token, expected):
    value = int(token, 0)
    return [eq(x, y) for x, y in zip(wide(value), wide(expected), strict=True)]


def rational(left, right):
    # All expected values here are exactly representable dyadic fractions.
    lhs, rhs = Fraction(left), Fraction(right)
    return eq(f"(mul {lhs.numerator} {rhs.denominator})", f"(mul {rhs.numerator} {lhs.denominator})")


def lexical():
    source = [1, -2, 3]
    transform = total(f"(if (lt 0 (get xs {i})) (mul 2 (get xs {i})) 0)" for i in range(len(source)))
    return {
        "lex_comments_whitespace": accept(
            "Erase nested comments before reducing value().", eq("(call sample)", 42),
            helpers="(fn sample () -> Int 42)"),
        "lex_identifiers_keywords": accept(
            "Unroll the four iterations. Continue contributes no summand.",
            eq(total(f"(let i {i} (if (eq i 2) 0 i))" for i in range(4)), 4)),
        "lex_integer_literals": accept(
            "Separate suffixes, parse each radix and compare all 48 bits.",
            *compare_literal("1_000", 1000), *compare_literal("0xFf", 255),
            *compare_literal("0o77", 63), *compare_literal("0b1010", 10),
            *compare_literal("4294967295", 4294967295), *compare_literal("9_000_000_000", 9000000000)),
        "lex_float_literals": accept(
            "Read exponent notation and compare exactly as rational pairs.",
            rational("1.5", 1.5), rational("2.5e2", 250), rational("1e3", 1000)),
        "lex_string_char_bool": accept(
            "Count UTF-8 bytes and compare the Unicode scalar independently.",
            *buffer("escaped", text("a\nb")), *buffer("raw", text(r"a\b")),
            eq("(len escaped)", 3), eq("(len raw)", 3), eq(ord("😀"), 0x1F600),
            "(assert (if true (if false false true) false))"),
        "lex_operators_precedence": accept(
            "Preserve expression grouping. Reduce closed bit operations and range endpoints.",
            eq("(add 1 (mul 2 3))", 7), eq("(mul (add 1 2) 3)", 9),
            eq(1 << 2, 4), eq(1 | (2 & 4), 1),
            "(assert (if (lt -1 0) (if (eq 1 2) false true) false))",
            *buffer("inclusive", range(3)), *matches("inclusive", [0, 1, 2]),
            ("x", 5), eq("(if (lt 0 x) 1 0)", 1)),
        "lex_optional_semicolons": accept(
            "The leading dot continues the length call. Only positive elements contribute.",
            *buffer("xs", source), eq("(len xs)", 3), eq(transform, 8)),
        "grammar_items": accept(
            "Erase aliases, specialize Named and switch on the three constructors.",
            eq("(call name 1 2)", 3), ("limit", 10), eq("limit", 10),
            eq("(call choice 2 4)", 4), eq("(call choice 3 2)", 5),
            helpers="""(fn name ((x Int) (y Int)) -> Int (add x y))
            (fn choice ((tag Int) (payload Int)) -> Int
              (if (eq tag 1) 1 (if (eq tag 2) payload (add payload 3))))"""),
        "grammar_modules_aliases": accept(
            "Resolve Alias to Int and project the imported clock's step field.",
            ("alias", 42), eq("alias", 42), *buffer("sim", [1000, 0]), eq("(get sim 0)", 1000)),
    }


def numbers():
    elementary = [
        (math.sqrt(9), 3), (abs(-3), 3), (math.floor(1.9), 1), (math.ceil(1.1), 2),
        (math.pow(2, 3), 8), (2 ** 3, 8), (math.log2(8), 3), (math.copysign(1, -2), -1),
        (math.sin(0), 0), (math.cos(0), 1), (math.tan(0), 0), (math.asin(0), 0),
        (math.acos(1), 0), (math.atan(0), 0), (math.atan2(0, 1), 0),
        (1 / 2, 0.5), (min(2, 3), 2), (max(2, 3), 3),
    ]
    float_bits = struct.unpack("<I", struct.pack("<f", 1.5))[0]
    return {
        "types_scalars_math": accept(
            "Exact scalar and vector components. Round away from zero on ties.",
            eq(int(-8), -8), eq(int(12), 12), eq(int(7), 7), rational("0.5", 0.5),
            *buffer("v", [3, 4]), *buffer("w", [1, 2, 3]),
            eq(math.isqrt(3*3 + 4*4), 5), eq("(add (mul 3 3) (mul 4 4))", 25),
            eq("(get w 0)", 1), eq("(get w 2)", 3),
            eq("(add (mul 1 (get v 0)) (mul 0 (get v 1)))", 3),
            eq("(add (mul 0 (get v 0)) (mul 1 (get v 1)))", 4),
            eq("(if (lt 4 5) 4 5)", 4), eq(math.floor(2.5 + 0.5), 3),
            eq(math.ceil(-0.5 - 0.5), -1), rational(-0.25 % 1, 0.75)),
        "types_elementary_math": accept(
            "Fold each closed elementary application at the fixture's exact points.",
            *(rational(actual, expected) for actual, expected in elementary)),
        "types_compound": accept(
            "Slice offsets, option/result tags, bounded range and product fields.",
            *buffer("array", [1, 2, 3]), ("span", "(view array)"),
            eq("(sub (len span) 1)", 2), eq("(get span 1)", 2),
            *buffer("some", [7]), *buffer("success", [9]),
            eq("(len some)", 1), eq("(len success)", 1),
            eq(total(range(3)), 3), eq("(add 1 2)", 3), *buffer("pair", [1, 120]), eq("(get pair 0)", 1)),
        "types_collections": accept(
            "Single-entry keyed containers specialize to key/value columns.",
            *buffer("items", [1, 2]), eq("(len items)", 2), eq("(get items 0)", 1),
            *buffer("mapkeys", text("a")), *buffer("mapped", [1]),
            eq("(if (eq (get mapkeys 0) 97) (get mapped 0) 0)", 1),
            *buffer("members", [1]), eq("(get members 0)", 1),
            *buffer("rows", [5]), ("index", 0), eq("(get rows index)", 5),
            ("columnsdata", "(move rows)"), eq("(len columnsdata)", 1)),
        "numeric_conversions_checked": accept(
            "Reduce conversions at their actual widths before entering Core Int.",
            eq(300 % 256, 44), eq(min(300, 255), 255), "(assert (lt 255 300))",
            "(assert (le 255 255))", eq("(add 1 -2)", -1),
            eq(min(1 + 2147483647, 2147483647), 2147483647), eq("(add 1 2)", 3),
            rational(struct.unpack("<f", struct.pack("<I", 0x3fc00000))[0], 1.5),
            eq(float_bits, 0x3fc00000), eq((255).bit_count(), 8), eq((1 << 1) | (1 >> 7), 2)),
        "numeric_pointer_width": accept(
            "The maximum u32 fits both legal pointer widths. Compare two low limbs.",
            *compare_literal("4294967295", (1 << 32) - 1), *compare_literal("7", 7)),
    }


def specialization():
    word = "hello world"
    fmt = text(f"x={42}")
    return {
        "generics_traits": accept(
            "Resolve Base for the sole concrete receiver.",
            eq("(call base 41)", 42), eq("(add 2 3)", 5),
            helpers="(fn base ((n Int)) -> Int (add n 1))"),
        "generics_dyn_shared": accept(
            "Resolve both dyn callees, retain the base and move the shared payload.",
            *buffer("base", [100, 2]), *buffer("more", ["(get base 0)", 3]),
            ("shared", "(move more)"), ("boxed", "(view base)"),
            eq("(call cents base)", 200), eq("(mul (get boxed 0) (get boxed 1))", 200),
            eq("(call cents shared)", 300), eq("(mul 5 2)", 10),
            helpers="(fn cents ((item Buf)) -> Int (mul (get item 0) (get item 1)))"),
        "generics_comptime": accept(
            "Expand the two declared fields in declaration order.",
            *buffer("fields", [19, 23]), eq(total(f"(get fields {i})" for i in range(2)), 42)),
        "text_print_format": accept(
            "Model the printed prefix as UTF-8 bytes and check the bounded formatter's contents.",
            *buffer("prefix", text("a" + str(1) + "\n" + str(True).lower() + "\n")),
            *matches("prefix", text("a1\ntrue\n")), *buffer("formatted", fmt),
            "(assert (le (len formatted) 16))", *matches("formatted", text("x=42"))),
        "text_fmt_into_noalloc": accept(
            "Use integer digit count and a fixed capacity without constructing a Buf.",
            ("digits", "(if (lt 42 10) 1 2)"), eq("(if (le digits 16) digits 0)", 2)),
        "text_utf8_methods": accept(
            "Specialize closed UTF-8 operations and compare lengths and resulting bytes.",
            *(eq(int(test), 1) for test in [word.startswith("hello"), word.endswith("world"),
                                          "lo w" in word, word.split(" ")[1] == "world",
                                          word.partition(" ")[::2] == ("hello", "world"),
                                          " x ".strip() == "x", " x ".lstrip() == "x ",
                                          " x ".rstrip() == " x", "abc".replace("b", "x") == "axc"]),
            eq(word.find("world"), 6), eq(len(word.split(" ")), 2), eq(len("a\nb".splitlines()), 2),
            eq(len("a😀"), 2), eq(len(text("abc")), 3), eq(int("42"), 42),
            *buffer("owned", text("a")), *matches("owned", [97])),
        "match_error_refinements": accept(
            "Use an invalid-digit sentinel for this finite parse domain. Propagate errors before multiplying.",
            ("life", 1), "(assert (le 0 life))", eq("life", 1),
            eq("(call twice (add (mul (sub 50 48) 10) (sub 49 48)))", 42),
            eq("(call twice (if (le 120 57) (sub 120 48) -1))", -1),
            *buffer("absent"), eq("(len absent)", 0),
            helpers="(fn twice ((x Int)) -> Int (if (lt x 0) -1 (mul x 2)))"),
    }
