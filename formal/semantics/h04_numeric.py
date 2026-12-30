"""Independent closed reductions for H04 scalar and vector examples.

The input subset consists of let bindings and assertions. Python's parser
provides syntax trees only. An explicit visitor handles every accepted node.
No module, builtin, method or attribute is resolved through the host language.
"""

import ast
from fractions import Fraction
import math
import operator
import re
import struct

from h04_model import accept, buffer, eq, matches, text

TYPE = r"(?:[iu](?:8|16|32|64|size)|f(?:32|64))"
SCALAR = re.compile(rf"{TYPE}|char|bool|vec[234]|mat[234]|builtin")
METHODS = {
    "abs": abs, "max": max, "min": min, "clamp": lambda x, lo, hi: min(max(x, lo), hi),
    "lerp": lambda a, b, t: a + (b - a) * t, "fract": lambda x: x - math.floor(x),
    "round": lambda x: int(math.copysign(math.floor(abs(x) + 0.5), x)),
    "sign": lambda x: (x > 0) - (x < 0), "pow": pow, "exp2": lambda x: 2**x,
    "vec2": lambda a, b: (a, b), "vec3": lambda a, b, c: (a, b, c),
    "vec4": lambda a, b, c, d: (a, b, c, d),
    "dot": lambda a, b: sum(x * y for x, y in zip(a, b, strict=True)),
    "len_sq": lambda v: sum(x*x for x in v), "len": math.hypot, "length": math.hypot,
    "distance": math.dist, "normalize": lambda v: tuple(x / math.hypot(*v) for x in v),
    "cross": lambda a, b: tuple(a[i-2]*b[i-1] - a[i-1]*b[i-2] for i in range(3)),
    "dbg": lambda x: x, "to_char": chr, "as_str": lambda s: s,
    "to_string": lambda x: str(x).lower(), "wrap_u8": lambda x: int(x) % 256,
    "clamp_u8": lambda x: max(0, min(int(x), 255)),
}
for op in "sqrt sin cos tan asin acos atan atan2 exp log log2 floor ceil hypot trunc".split():
    METHODS[op] = getattr(math, op)


def integer_op(ty, op, args):
    bits = 64 if ty.endswith("size") else int(ty[1:])
    modulus = 1 << bits
    mask = modulus - 1
    lo = -modulus // 2 if ty.startswith("i") else 0
    hi = lo + mask
    x, *rest = args
    y = rest[0] if rest else 0
    word = x & mask

    def wrap(v):
        return (v - lo) % modulus + lo

    if op == "count_ones":
        return word.bit_count()
    if op == "leading_zeros":
        return bits - word.bit_length()
    if op == "trailing_zeros":
        return (word & -word).bit_length() - 1 if word else bits
    if op in ("rotate_left", "rotate_right"):
        shift = (y if op == "rotate_left" else -y) % bits
        return wrap((word << shift) | (word >> (bits - shift)))
    if op == "try_from":
        return x if lo <= x <= hi else None
    mode, _, action = op.partition("_")
    if action in ("div", "rem"):
        if y == 0 or (lo < 0 and x == lo and y == -1):
            return None
        quotient = abs(x) // abs(y) * (-1 if (x < 0) != (y < 0) else 1)
        value = quotient if action == "div" else x - quotient * y
    elif action == "neg":
        value = -x
    elif action in ("shl", "shr"):
        value = operator.lshift(x, y % bits) if action == "shl" else operator.rshift(x, y % bits)
    elif action in ("add", "sub", "mul"):
        value = {"add": operator.add, "sub": operator.sub, "mul": operator.mul}[action](x, y)
    else:
        raise ValueError(f"unhandled {ty}.{op}")
    if mode == "wrapping":
        return wrap(value)
    if mode == "saturating":
        return max(lo, min(value, hi))
    if mode == "checked":
        return value if lo <= value <= hi else None
    raise ValueError(f"unknown arithmetic mode {mode}")


def application(ty, op, args):
    if op == "unwrap":
        if args[0] is None:
            raise ValueError("unwrap of None")
        return args[0]
    if op == "is_none":
        return args[0] is None
    if op in ("len", "length"):
        return math.hypot(*args[0])
    if op in METHODS:
        return METHODS[op](*args)
    if op in ("round_i32", "ceil_i32", "floor_i32", "trunc_i32", "trunc_i64"):
        return METHODS[op.partition("_")[0]](args[0])
    if re.fullmatch("to_" + TYPE, op):
        value = args[0]
        if isinstance(value, str):
            return ord(value)
        return float(value) if op.startswith("to_f") else int(value)
    if op in ("to_bits", "from_bits"):
        fmt = "<f" if ty == "f32" else "<d"
        if op == "to_bits":
            return int.from_bytes(struct.pack(fmt, args[0]), "little")
        return struct.unpack(fmt, args[0].to_bytes(struct.calcsize(fmt), "little"))[0]
    if op == "identity" and ty.startswith("mat"):
        n = int(ty[-1])
        return tuple(tuple(int(x == y) for x in range(n)) for y in range(n))
    if op == "from_cols":
        return tuple(args)
    if re.fullmatch(TYPE, ty) and ty[0] in "iu":
        return integer_op(ty, op, args)
    raise ValueError(f"unhandled operation {ty}.{op}")


def value(node, ty, env):
    def visit(child):
        return value(child, ty, env)

    if isinstance(node, ast.Constant):
        return node.value
    if isinstance(node, ast.Name) and node.id in env:
        return env[node.id]
    if isinstance(node, ast.UnaryOp) and isinstance(node.op, ast.USub):
        return -visit(node.operand)
    if isinstance(node, ast.BinOp):
        left, right = visit(node.left), visit(node.right)
        if isinstance(node.op, ast.Sub):
            return left - right
        if isinstance(node.op, ast.Mult) and isinstance(left, tuple):
            return tuple(sum(x*y for x, y in zip(row, right, strict=True)) for row in zip(*left))
    if isinstance(node, ast.Attribute) and node.attr in ("x", "y", "z", "w"):
        return visit(node.value)["xyzw".index(node.attr)]
    if isinstance(node, ast.Call) and not node.keywords:
        args = [visit(a) for a in node.args]
        fn = node.func
        if isinstance(fn, ast.Name):
            return application(ty, fn.id, args)
        if isinstance(fn, ast.Attribute):
            if isinstance(fn.value, ast.Name) and fn.value.id == ty:
                return application(ty, fn.attr, args)
            return application(ty, fn.attr, [visit(fn.value), *args])
    raise ValueError(f"unsupported closed term {ast.dump(node)}")


def assertions(node, ty, env, suffix):
    if isinstance(node, ast.BoolOp) and isinstance(node.op, ast.And):
        for i, child in enumerate(node.values):
            yield from assertions(child, ty, env, f"{suffix}_{i}")
        return
    if not isinstance(node, ast.Compare):
        result = value(node, ty, env)
        if not isinstance(result, bool):
            raise ValueError("expected a boolean")
        yield eq(int(result), 1)
        return
    [op] = node.ops
    left = value(node.left, ty, env)
    right = value(node.comparators[0], ty, env)
    if isinstance(left, str) and isinstance(op, ast.Eq):
        yield from buffer("bytes" + suffix, text(left))
        yield from matches("bytes" + suffix, text(right))
        return
    lhs, rhs = Fraction(str(left)), Fraction(str(right))
    scale = math.lcm(lhs.denominator, rhs.denominator)
    a, b = int(lhs * scale), int(rhs * scale)
    if not all(-(1 << 31) <= n < (1 << 31) for n in (a, b)):
        raise ValueError("scaled comparison exceeds Core Int")
    if isinstance(op, ast.Eq):
        yield eq(a, b)
    elif isinstance(op, ast.Lt):
        yield f"(assert (lt {a} {b}))"
    elif isinstance(op, ast.Gt):
        yield f"(assert (lt {b} {a}))"
    else:
        raise ValueError(f"unsupported comparison {op}")


def expression(source):
    plain = re.sub(rf"\b(\d+(?:\.\d+)?){TYPE}\b", r"(\1)", source).replace("&&", "and")
    return ast.parse(plain, mode="eval").body


def numeric(key, source):
    _, _, ty, method, _ = key.split(".")
    if not SCALAR.fullmatch(ty):
        raise ValueError(f"not a numeric receiver {ty}")
    body = re.fullmatch(r"pub fn main\(\) \{ (.*) \}", " ".join(source.split()))
    if not body:
        raise ValueError("unsupported entry")
    statements = re.split(r" (?=let |assert )", body[1])
    env = {"true": True, "false": False}
    steps = []
    for i, line in enumerate(statements):
        if line.startswith("let "):
            binding, expr = line[4:].split(" = ", 1)
            name = binding.split(":")[0]
            env[name] = value(expression(expr), ty, env)
            if name == "_" and method == "identity":
                for j, row in enumerate(env[name]):
                    steps.extend(eq(int(x), int(j == k)) for k, x in enumerate(row))
        elif line.startswith("assert "):
            steps.extend(assertions(expression(line[7:]), ty, env, str(i)))
        else:
            raise ValueError(f"unsupported statement {line}")
    if not steps:
        raise ValueError("empty observation")
    return accept(f"Closed numeric reduction of the {ty}.{method} fixture.", *steps)
