"""Strict binary32/binary64 probes. All oracle arithmetic is exact rational or integer."""
import argparse
import hashlib
import json
import os
import shutil
import subprocess
from fractions import Fraction
from pathlib import Path

SEED = 0x008F6401
BACKENDS = ("native", "wasm", "vm", "jit")


class Binary:
    def __init__(self, width):
        self.width = width
        self.sign = 1 << (width - 1)
        self.p = 23 if width == 32 else 52
        self.bias = 127 if width == 32 else 1023
        self.normal = 1 << self.p
        self.one = self.bias << self.p
        self.infinity = self.sign - self.normal

    def decode(self, bits):
        magnitude = bits & (self.sign - 1)
        if magnitude >= self.infinity:
            raise ValueError("only finite operands supported")
        exponent, fraction = divmod(magnitude, self.normal)
        significand = fraction + (self.normal if exponent else 0)
        scale = Fraction(2) ** (max(1, exponent) - self.bias - self.p)
        return (-significand if bits & self.sign else significand) * scale

    def encode(self, value, negative_zero=False):
        if not value:
            return self.sign if negative_zero else 0
        sign = self.sign if value < 0 else 0
        value = abs(value)
        exponent = value.numerator.bit_length() - value.denominator.bit_length()
        if value < Fraction(2) ** exponent:
            exponent -= 1
        # At and below the normal boundary the quantum stays fixed.
        exponent = max(1 - self.bias, exponent)
        # Fraction.__round__ uses exact integer division with ties to even.
        significand = round(value / (Fraction(2) ** (exponent - self.p)))
        # Carry from rounding can increment the exponent, including at overflow.
        bits = (exponent + self.bias - 1) * self.normal + significand
        return sign | min(bits, self.infinity)

    def evaluate(self, a, steps):
        for op, b in steps:
            left, right = self.decode(a), self.decode(b)
            negative = bool((a ^ b) & self.sign)
            if op in ("+", "-"):
                rhs_sign = b if op == "+" else b ^ self.sign
                a = self.encode(left + (right if op == "+" else -right),
                                bool(a & rhs_sign & self.sign))
            elif op == "*":
                a = self.encode(left * right, negative)
            elif op == "/":
                if not right:
                    if not left:
                        raise ValueError("NaN payload is not portable")
                    a = self.infinity | (self.sign if negative else 0)
                else:
                    a = self.encode(left / right, negative)
            else:
                raise ValueError(op)
        return a


def corpus():
    state = SEED

    def word():
        nonlocal state
        state ^= (state << 13) & 0xffffffff
        state ^= state >> 17
        state ^= (state << 5) & 0xffffffff
        return state

    for width in (32, 64):
        f = Binary(width)
        sign, one, normal = f.sign, f.one, f.normal
        half, two = one - normal, one + normal
        half_ulp = (f.bias - f.p - 1) << f.p
        vectors = [
            ("negative_zero", sign, [("+", sign)], sign),
            ("zero_cancel", sign, [("-", sign)], 0),
            ("divide_by_negative_zero", one, [("/", sign)], sign | f.infinity),
            ("negative_tiny", sign | 1, [("*", half)], sign),
            ("subnormal_tie_down", 1, [("/", two)], 0),
            ("subnormal_tie_up", 3, [("*", half)], 2),
            ("subnormal_negative", 3, [("/", sign | two)], sign | 2),
            ("cross_normal", normal - 1, [("+", 1)], normal),
            ("cross_tiny", normal, [("-", 1)], normal - 1),
            ("round_to_normal", normal, [("*", one - 1)], normal),
            ("even_tie", one, [("+", half_ulp)], one),
            ("odd_tie", one + 1, [("+", half_ulp)], one + 2),
            ("round_before_cancel", one, [("+", half_ulp), ("-", one)], 0),
            ("unfused", one + 1, [("*", one - 1), ("-", one)], 0),
            ("overflow", f.infinity - 1, [("*", two)], f.infinity),
        ]
        for family, a, ops, known in vectors:
            if f.evaluate(a, ops) != known:
                raise ValueError(f"oracle failed known vector {width} {family}")
        # Sweep every binary operation with varied mantissas, signs and
        # exponents, then challenge contraction with rounded intermediates.
        def sample(exponent):
            fraction = ((word() << 32) | word()) % normal
            return (sign if word() & 1 else 0) | (exponent << f.p) | fraction

        for i in range(48):
            op = "+-*/"[i % 4]
            exp = (0, 1, f.bias, 2 * f.bias, word() % (2 * f.bias + 1), f.bias - f.p)[i // 4 % 6]
            a = sample(exp)
            b = sample(exp if op in "+-" else f.bias + word() % 5 - 2)
            ops = [(op, b)]
            vectors.append(("generated_" + op, a, ops, f.evaluate(a, ops)))
        for _ in range(12):
            a, b = sample(f.bias), sample(f.bias)
            rounded = f.evaluate(a, [("*", b)])
            ops = [("*", b), ("-", rounded)]
            vectors.append(("generated_cancellation", a, ops, f.evaluate(a, ops)))
        for family, a, ops, expected in vectors:
            mask = (word() & 0x7fffffff) or 1
            yield dict(width=width, family=family, a=a, ops=ops, mask=mask, expected=expected)


def function(name, case):
    w, x = case["width"], case["mask"]
    expr = f'f{w}.from_bits({case["a"] ^ x}u{w} ^ x.to_u{w}())'
    for op, b in case["ops"]:
        expr = f"({expr} {op} f{w}.from_bits({b}u{w}))"
    suffix = ".to_u64()" if w == 32 else ""
    return f'@export("{name}")\npub fn {name}(x:i32) -> u64 {{ {expr}.to_bits(){suffix} }}\n'


def run(out, *args):
    return subprocess.run(args, cwd=out, check=True, text=True, stdout=subprocess.PIPE,
                          timeout=60).stdout


def verify(expected, observed):
    if set(observed) != set(BACKENDS):
        raise ValueError("missing backend")
    for backend, result in observed.items():
        if type(result) is not int or result != expected:
            raise ValueError(f"{backend}: expected {expected:#x}, received {result!r}")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def exercise(out, cases):
    compiler = out / "slime"
    source = out / "floats.slime"
    source.write_text("\n".join(function(f"probe{i}", case) for i, case in enumerate(cases)))
    for target in ("c", "web"):
        run(out, compiler, "build", source, "--lib", "--release", "--target", target, "--out", out)
    calls = [f'probe{i}({case["mask"]})' for i, case in enumerate(cases)]
    driver = out / "driver.c"
    driver.write_text('#include "floats.h"\n#include <inttypes.h>\n#include <stdio.h>\nint main(void) {\n'
                      + "".join(f'printf("%" PRIu64 "\\n", {call});\n' for call in calls) + "return 0;\n}\n")
    run(out, os.environ.get("CC", "clang"), "-O2", driver, "libfloats.o", "-o", "driver")
    js = out / "driver.mjs"
    js.write_text('import {readFileSync} from "node:fs";\n'
                  'const api = new WebAssembly.Instance(new WebAssembly.Module(readFileSync("floats.wasm"))).exports;\n'
                  + "".join(f"console.log(BigInt.asUintN(64, api.{call}).toString());\n" for call in calls))
    native, wasm = run(out, out / "driver").splitlines(), run(out, "node", js).splitlines()
    if len(native) != len(cases) or len(wasm) != len(cases):
        raise ValueError("incomplete or unexpected output")
    with (out / "observations.jsonl").open("x") as log:
        for i, case in enumerate(cases):
            name = f"probe{i}"
            actual = dict(native=int(native[i]), wasm=int(wasm[i]))
            for backend in ("vm", "jit"):
                response = json.loads(run(out, compiler, "run", source, "--no-record", "--fn", name,
                                          "--arg", f'i32:{case["mask"]}', "--backend", backend, "--json"))
                if (response["backend"], response["fn"], response["stdout"]) != (backend, name, ""):
                    raise ValueError(response)
                actual[backend] = response["result"]
            log.write(json.dumps(dict(index=i, actual=actual)) + "\n")
            verify(case["expected"], actual)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    cases = list(corpus())
    out = args.output.resolve()
    out.mkdir()
    shutil.copy2(args.compiler, out / "slime")
    (out / "cases.json").write_text(json.dumps(cases, indent=2) + "\n")
    exercise(out, cases)
    files = ["slime", "cases.json", "floats.slime", "driver", "floats.wasm", "observations.jsonl"]
    report = dict(seed=SEED, probes=len(cases), backend_executions=len(cases) * len(BACKENDS),
                  sha256={file: digest(out / file) for file in files})
    (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report))


if __name__ == "__main__":
    main()
