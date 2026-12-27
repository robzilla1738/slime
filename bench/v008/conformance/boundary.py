"""Seeded multi-input probes across VM, JIT, native and web, with offline checks."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import struct
import subprocess

# Two independent streams. A smoke keeps the first case of each.
SEEDS = (0x8008CA11, 0xAD1E008)
INTS = (-(2**31), -65537, -128, -7, -1, 0, 1, 7, 128, 65537, 2**31 - 1)
COUNTS = (-1, 0, 1, 2, 3, 4, 7, 15, 16, 30, 31, 32)
FLOATS = (-1, 0, 1, 2, 3, 5, 0x007fffff, 0x00800000, 0x00800001, 0x3f800001,
          0x7f7fffff, 0x7f800000, 0x7fc00001)
BACKENDS = ("native", "web", "vm", "jit")


def cases(smoke):
    for seed in SEEDS:
        state = seed
        for index in range(1 if smoke else 8):
            state = (1664525 * state + 1013904223) & 0xffffffff
            divisor = 3 + state % 1021
            yield seed, index, -divisor if index % 2 else divisor, state, 1 + state % 127


def source(divisor, mask, bias):
    return f'''@copy
struct Pair {{ left: i32, right: i32 }}
@copy
struct Outer {{ pair: Pair, bias: i32 }}

@export("divide")
pub fn divide(x: i32) -> i32 {{
    let n = {divisor}i32
    let a = Outer {{ pair: Pair {{ left: x / n, right: x % n }}, bias: {bias}i32 }}
    let mut b = a
    b.pair.right = a.pair.left + a.bias
    b.pair.right + a.pair.right
}}

@export("bit")
pub fn bit(x: i32) -> i32 {{
    if x < 0 || x > 31 {{ return -1 }}
    let mask = {mask}u32
    if (mask & (1u32 << x.to_u32())) != 0u32 {{ return 1 }}
    0
}}

@export("prefix")
pub fn prefix(x: i32) -> i32 {{
    if x < 0 || x > 4 {{ return -1 }}
    let items = [{bias}i32, -3i32, 17i32, {divisor}i32]
    let view = items[0usize..x.to_usize()]
    let mut total = 0i32
    for i in 0usize..view.len() {{
        total += view[i]
    }}
    total
}}

@export("half")
pub fn half(x: i32) -> i32 {{
    let word = if x < 0 {{ 2147483648u32 }} else {{ x.to_u32() }}
    let value = f32.from_bits(word)
    if value != value {{ return -2 }}
    let result = value * 0.5f32
    if result == 0.0f32 && 1.0f32 / result < 0.0f32 {{ return -1 }}
    result.to_bits().to_i32()
}}
'''


def predictions(divisor, mask, bias):
    for x in INTS:
        # Python // rounds toward -infinity. Slime truncates toward zero.
        q = abs(x) // abs(divisor)
        if (x < 0) != (divisor < 0):
            q = -q
        yield "divide", x, q + bias + (x - q * divisor)
    for x in COUNTS:
        yield "bit", x, (mask >> x) & 1 if 0 <= x <= 31 else -1
        yield "prefix", x, sum([bias, -3, 17, divisor][:x]) if 0 <= x <= 4 else -1
    for x in FLOATS:
        if x == -1:
            result = -1
        elif x > 0x7f800000:
            result = -2
        else:
            value, = struct.unpack(">f", x.to_bytes(4, "big"))
            result = int.from_bytes(struct.pack(">f", value / 2), "big")
        yield "half", x, result


def run(cmd, cwd, code=0):
    proc = subprocess.run(cmd, cwd=cwd, timeout=30, capture_output=True, text=True)
    if proc.returncode != code:
        raise ValueError(f"{cmd} returned {proc.returncode} {proc.stderr} {proc.stdout}")
    return proc.stdout


def execute(binary, folder, name, calls):
    path = folder / f"{name}.slime"
    negative = folder / f"{name}_invalid.slime"
    if json.loads(run([binary, "check", path, "--json"], folder)) != []:
        raise ValueError(f"{name} rejected")
    diagnostics = json.loads(run([binary, "check", negative, "--json"], folder, 1))
    build = folder / name
    for target in ("c", "web"):
        run([binary, "build", path, "--lib", "--target", target, "--release", "--out", build], folder)
    driver = build / "driver.c"
    driver.write_text(f'#include "{name}.h"\n#include <stdio.h>\nint main(void) {{\n' +
                      "".join(f'printf("%d\\n", {fn}({x}));\n' for fn, x in calls) + 'return 0;\n}\n')
    run([os.environ.get("CC", "clang"), "-O2", driver, build / f"lib{name}.o", "-o", build / "probe"], folder)
    native = list(map(int, run([build / "probe"], folder).splitlines()))
    script = """const input = require("node:fs").readFileSync(process.argv[1]);
    const api = new WebAssembly.Instance(new WebAssembly.Module(input)).exports;
    console.log(JSON.stringify(JSON.parse(process.argv[2]).map(([fn,x])=>api[fn](x))))"""
    web = json.loads(run(["node", "-e", script, build / f"{name}.wasm", json.dumps(calls)], folder))
    results = dict(native=native, web=web, vm=[], jit=[])
    for fn, x in calls:
        for backend in ("vm", "jit"):
            row = json.loads(run([binary, "run", path, "--no-record", "--fn", fn, "--arg", f"i32:{x}",
                                  "--backend", backend, "--json"], folder))
            if (row["backend"], row["fn"], row["stdout"]) != (backend, fn, ""):
                raise ValueError(row)
            results[backend].append(row["result"])
    return dict(diagnostics=diagnostics, results=results, calls=calls)


def verify(folder, name, code, predictions):
    path = folder / f"{name}.slime"
    negative = folder / f"{name}_invalid.slime"
    if path.read_bytes() != code.encode() or negative.read_bytes() != invalid(code).encode():
        raise ValueError(f"wrong generated source {name}")
    report = json.loads((folder / f"{name}.json").read_bytes())
    line = code[:code.index("total +=")].count("\n") + 1
    errors = [[d["severity"], d["code"], d["primary_span"]["start_line"],
               d["primary_span"]["start_col"]] for d in report["diagnostics"]]
    if errors != [["error", "E0405", line, 9]]:
        raise ValueError(f"{name} immutable compound assignment {errors}")
    if report["calls"] != [[fn, x] for fn, x, _ in predictions] or set(report["results"]) != set(BACKENDS):
        raise ValueError(f"wrong calls or backend coverage {name}")
    for backend in BACKENDS:
        for (fn, x, expected), actual in zip(predictions, report["results"][backend], strict=True):
            if type(actual) is not int or expected != actual:
                raise ValueError(f"{name} {backend} {fn}({x}) returned {actual}, expected {expected}")


def invalid(code):
    return code.replace("let mut total", "let total")


def main(args):
    folder = args.directory.resolve()
    binary = args.compiler.resolve(strict=True)
    compiler = sha256(binary.read_bytes()).hexdigest()
    if not args.verify:
        folder.mkdir()
    sources = set()
    total = 0
    for seed, index, *params in cases(args.smoke):
        name = f"boundary_{seed}_{index}"
        code = source(*params)
        expected = list(predictions(*params))
        if not args.verify:
            (folder / f"{name}.slime").write_text(code)
            (folder / f"{name}_invalid.slime").write_text(invalid(code))
            report = execute(binary, folder, name, [[fn, x] for fn, x, _ in expected])
            (folder / f"{name}.json").write_text(json.dumps(report) + "\n")
        verify(folder, name, code, expected)
        sources.update((code, invalid(code)))
        total += len(expected) * len(BACKENDS)
    summary = dict(schema=1, seeds=list(SEEDS), compiler=compiler, sources=len(sources), observations=total)
    path = folder / "boundary.json"
    if not args.verify:
        path.write_text(json.dumps(summary) + "\n")
    if (json.loads(path.read_bytes()) != summary or len(sources) != (4 if args.smoke else 32)
            or sha256(binary.read_bytes()).hexdigest() != compiler):
        raise ValueError("boundary summary, compiler or coverage changed")
    print(json.dumps(summary))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--smoke", action="store_true")
    parser.add_argument("--verify", action="store_true")
    main(parser.parse_args())
