#!/usr/bin/env python3
"""Generate the E08 30-kernel suite for scalar, SIMD, all-core and GPU paths.

The kernel expressions are a tiny exact-arithmetic AST. Every operation is
evaluated on small integer-valued binary32 inputs, so scalar, NEON and Metal
results are bit-for-bit comparable. The generated C is compiled twice (scalar
and SIMD flags) with a symbol prefix; the generated MSL is compiled at runtime
by the Metal harness. The same AST also evaluates the independent Python
oracle for small sizes.

Usage:
  gen_kernels.py --out BUILD_DIR
  gen_kernels.py --oracle-check DUMP_FILE SIZE
"""
import argparse
import json
import os
import struct
import sys


# --- tiny expression AST ----------------------------------------------------
def var(name):
    return ("var", name)


def const(value):
    return ("const", float(value))


def neg(a):
    return ("neg", a)


def _bin(op, a, b):
    return ("bin", op, a, b)


def add(a, b):
    return _bin("+", a, b)


def sub(a, b):
    return _bin("-", a, b)


def mul(a, b):
    return _bin("*", a, b)


def lt(a, b):
    return ("cmp", "<", a, b)


def gt(a, b):
    return ("cmp", ">", a, b)


def sel(cond, a, b):
    return ("sel", cond, a, b)


def ops(e):
    kind = e[0]
    if kind in ("var", "const"):
        return 0
    if kind == "neg":
        return 1 + ops(e[1])
    if kind == "bin":
        return 1 + ops(e[2]) + ops(e[3])
    if kind == "cmp":
        return 1 + ops(e[2]) + ops(e[3])
    if kind == "sel":
        return 1 + ops(e[1]) + ops(e[2]) + ops(e[3])
    raise ValueError(kind)


def cstr(e):
    kind = e[0]
    if kind == "var":
        return e[1]
    if kind == "const":
        return f"{e[1]!r}f"
    if kind == "neg":
        return f"(-({cstr(e[1])}))"
    if kind == "bin":
        return f"(({cstr(e[2])}) {e[1]} ({cstr(e[3])}))"
    if kind == "cmp":
        return f"(({cstr(e[2])}) {e[1]} ({cstr(e[3])}))"
    if kind == "sel":
        return f"(({cstr(e[1])}) ? ({cstr(e[2])}) : ({cstr(e[3])}))"
    raise ValueError(kind)


def pyval(e, env):
    kind = e[0]
    if kind == "var":
        return env[e[1]]
    if kind == "const":
        return e[1]
    if kind == "neg":
        return -pyval(e[1], env)
    if kind == "bin":
        a = pyval(e[2], env)
        b = pyval(e[3], env)
        if e[1] == "+":
            return a + b
        if e[1] == "-":
            return a - b
        if e[1] == "*":
            return a * b
        raise ValueError(e[1])
    if kind == "cmp":
        a = pyval(e[2], env)
        b = pyval(e[3], env)
        if e[1] == "<":
            return a < b
        if e[1] == ">":
            return a > b
        raise ValueError(e[1])
    if kind == "sel":
        return pyval(e[2], env) if pyval(e[1], env) else pyval(e[3], env)
    raise ValueError(kind)


# --- the 30 kernels ---------------------------------------------------------
X = var("x")
Y = var("y")
L1 = var("l1")
R1 = var("r1")
L2 = var("l2")
R2 = var("r2")


def K(name, category, pattern, temps, out, gather=None):
    if temps is None:
        temps = []
    bodies = [e for _, e in temps] + [out]
    op_count = sum(ops(e) for e in bodies)
    if pattern in ("map",):
        loads = 2
        strided = 0
    elif pattern == "stencil1":
        loads = 4
        strided = 0
    elif pattern == "stencil2":
        loads = 6
        strided = 0
    elif pattern == "gather":
        loads = 2
        strided = 1
    else:
        raise ValueError(pattern)
    return {
        "name": name,
        "category": category,
        "pattern": pattern,
        "gather": gather,
        "temps": temps,
        "out": out,
        "ops": op_count,
        "loads": loads,
        "strided": strided,
    }


def heavy_chain(name, chain_len):
    """Linear chain of exact integer add/sub steps on small products."""
    temps = [("p0", mul(X, X)), ("p1", mul(X, Y)), ("p2", mul(Y, Y))]
    terms = [var("p0"), var("p1"), var("p2")]
    prev = terms[0]
    for j in range(chain_len):
        term = terms[(j + 1) % 3]
        nxt_name = f"h{j}"
        expr = add(prev, term) if (j % 2 == 0) else sub(prev, term)
        temps.append((nxt_name, expr))
        prev = var(nxt_name)
    return K(name, "compute_heavy", "map", temps, prev)


def heavy_sel(name, chain_len):
    """Compute-heavy chain with a select every few steps."""
    temps = [("p0", mul(X, X)), ("p1", mul(X, Y)), ("p2", mul(Y, Y))]
    prev = add(var("p0"), var("p1"))
    for j in range(chain_len):
        nxt_name = f"h{j}"
        if j % 4 == 3:
            expr = sel(gt(prev, const(32)), sub(prev, const(32)), add(prev, const(16)))
        else:
            expr = add(prev, [var("p1"), var("p2"), var("p0")][j % 3])
        temps.append((nxt_name, expr))
        prev = var(nxt_name)
    return K(name, "compute_heavy", "map", temps, prev)


KERNELS = [
    # map_simple (7)
    K("add", "map_simple", "map", [], add(X, Y)),
    K("sub", "map_simple", "map", [], sub(X, Y)),
    K("axpy", "map_simple", "map", [], add(mul(const(0.5), X), Y)),
    K("affine", "map_simple", "map", [], add(sub(mul(const(3), X), mul(const(2), Y)), const(7))),
    K("quadratic", "map_simple", "map", [], sub(mul(X, X), mul(Y, Y))),
    K("cubic_chain", "map_simple", "map", [("t0", mul(X, Y)), ("t1", mul(var("t0"), X))], add(var("t1"), Y)),
    K("smooth", "map_simple", "map", [], mul(add(X, Y), const(0.5))),
    # compute_heavy (4)
    heavy_chain("heavy_chain16", 16),
    heavy_chain("heavy_chain40", 40),
    heavy_chain("heavy_chain80", 80),
    heavy_sel("heavy_sel24", 24),
    # map_branch (5)
    K("absdiff", "map_branch", "map",
      [("d", sub(X, Y))],
      sel(lt(var("d"), const(0)), neg(var("d")), var("d"))),
    K("clip_sum", "map_branch", "map",
      [("s", add(X, Y))],
      sel(gt(var("s"), const(100)), const(100),
          sel(lt(var("s"), const(-100)), const(-100), var("s")))),
    K("sign_scale", "map_branch", "map", [],
      sel(gt(X, const(0)), sub(mul(X, const(3)), Y), add(mul(Y, const(2)), X))),
    K("step_mix", "map_branch", "map",
      [("s", sel(gt(X, Y), const(1), const(0)))],
      add(mul(var("s"), X), Y)),
    K("cond_chain", "map_branch", "map",
      [("d", sub(X, Y))],
      add(sel(gt(var("d"), const(10)), mul(X, const(2)),
              sel(lt(var("d"), const(-10)), mul(Y, const(2)), var("d"))),
          const(5))),
    # stencil1 (5): l1 = a[i-1], r1 = a[i+1], zero outside
    K("st1_sum4", "stencil1", "stencil1", [], add(add(add(L1, X), R1), Y)),
    K("st1_weighted", "stencil1", "stencil1", [],
      add(add(sub(mul(const(2), L1), X), mul(const(3), R1)), Y)),
    K("st1_absdiff", "stencil1", "stencil1",
      [("d", sub(L1, R1))],
      add(sel(lt(var("d"), const(0)), neg(var("d")), var("d")), Y)),
    K("st1_select", "stencil1", "stencil1",
      [("s", add(L1, R1))],
      sel(gt(X, var("s")), add(mul(X, const(2)), Y), sub(Y, X))),
    K("st1_energy", "stencil1", "stencil1",
      [("e", add(add(mul(X, X), mul(L1, L1)), mul(R1, R1)))],
      add(mul(var("e"), const(0.5)), Y)),
    # stencil2 (4): l1/r1 = a[i-1]/a[i+1], l2/r2 = a[i-2]/a[i+2]
    K("st2_binomial", "stencil2", "stencil2", [],
      add(add(add(add(add(L2, mul(const(2), L1)), mul(const(3), X)),
                  mul(const(2), R1)), R2), Y)),
    K("st2_diff", "stencil2", "stencil2", [],
      add(add(sub(L2, R2), mul(sub(L1, R1), const(2))), Y)),
    K("st2_branch", "stencil2", "stencil2",
      [("s", add(L2, R2))],
      sel(gt(X, var("s")), add(L1, Y), sub(R1, Y))),
    K("st2_mulmix", "stencil2", "stencil2", [], add(add(mul(L1, R1), mul(L2, R2)), mul(X, Y))),
    # gather (5): x = a[g(i,n)], y = b[i]
    K("gather_reverse", "gather", "gather", [], add(mul(X, const(2)), Y), gather="reverse"),
    K("gather_xor3", "gather", "gather", [], add(mul(X, X), Y), gather="xor3"),
    K("gather_shift", "gather", "gather", [], add(X, mul(Y, const(0.5))), gather="shift"),
    K("gather_stride7", "gather", "gather", [("s", add(X, Y))],
      sub(mul(var("s"), X), Y), gather="stride7"),
    K("gather_stride13", "gather", "gather", [], add(mul(X, const(3)), Y), gather="stride13"),
]

SIZES = [16, 64, 256, 1024, 4096, 16384, 65536, 262144, 1048576, 8388608]

assert len(KERNELS) == 30
assert len(SIZES) == 10
assert len({k["name"] for k in KERNELS}) == 30


def gather_c(gather):
    if gather == "reverse":
        return "(n - 1 - i)"
    if gather == "xor1":
        return "(i ^ 1)"
    if gather == "xor3":
        return "(i ^ 3)"
    if gather == "shift":
        return "((i + n / 2) % n)"
    if gather == "stride3":
        return "((i * 3 + 1) % n)"
    if gather == "stride7":
        return "((i * 7 + 3) % n)"
    if gather == "stride13":
        return "((i * 13 + 5) % n)"
    raise ValueError(gather)


def c_kernel_body(k, index):
    lines = []
    if k["pattern"] == "gather":
        lines.append(f"    const float x = a[{gather_c(k['gather'])}];")
        lines.append("    const float y = b[i];")
    else:
        lines.append("    const float x = a[i];")
        lines.append("    const float y = b[i];")
    if k["pattern"] == "stencil1":
        lines.append("    const float l1 = (i > 0) ? a[i - 1] : 0.0f;")
        lines.append("    const float r1 = (i + 1 < n) ? a[i + 1] : 0.0f;")
        lines.append("    (void)l1; (void)r1;")
    elif k["pattern"] == "stencil2":
        lines.append("    const float l1 = (i > 0) ? a[i - 1] : 0.0f;")
        lines.append("    const float r1 = (i + 1 < n) ? a[i + 1] : 0.0f;")
        lines.append("    const float l2 = (i > 1) ? a[i - 2] : 0.0f;")
        lines.append("    const float r2 = (i + 2 < n) ? a[i + 2] : 0.0f;")
        lines.append("    (void)l1; (void)r1; (void)l2; (void)r2;")
    lines.append("    (void)n; (void)x; (void)y;")
    for name, expr in k["temps"]:
        lines.append(f"    const float {name} = {cstr(expr)};")
    lines.append(f"    out[i] = {cstr(k['out'])};")
    return "\n".join(lines)


def msl_kernel_body(k, index):
    lines = []
    if k["pattern"] == "gather":
        lines.append(f"    float x = a[{gather_c(k['gather'])}];")
        lines.append("    float y = b[i];")
    else:
        lines.append("    float x = a[i];")
        lines.append("    float y = b[i];")
    if k["pattern"] == "stencil1":
        lines.append("    float l1 = (i > 0) ? a[i - 1] : 0.0f;")
        lines.append("    float r1 = (i + 1 < n) ? a[i + 1] : 0.0f;")
    elif k["pattern"] == "stencil2":
        lines.append("    float l1 = (i > 0) ? a[i - 1] : 0.0f;")
        lines.append("    float r1 = (i + 1 < n) ? a[i + 1] : 0.0f;")
        lines.append("    float l2 = (i > 1) ? a[i - 2] : 0.0f;")
        lines.append("    float r2 = (i + 2 < n) ? a[i + 2] : 0.0f;")
    for name, expr in k["temps"]:
        lines.append(f"    float {name} = {cstr(expr)};")
    lines.append(f"    out[i] = {cstr(k['out'])};")
    return "\n".join(lines)


def emit(outdir):
    os.makedirs(outdir, exist_ok=True)
    names = [k["name"] for k in KERNELS]
    cats = [k["category"] for k in KERNELS]
    ops_list = [k["ops"] for k in KERNELS]
    loads_list = [k["loads"] for k in KERNELS]
    strided_list = [k["strided"] for k in KERNELS]
    patterns = [k["pattern"] for k in KERNELS]
    gathers = [k["gather"] or "-" for k in KERNELS]

    def carr(ctype, name, vals):
        return f"static const {ctype} {name}[E08_NUM_KERNELS] = {{\n" + \
            "    " + ", ".join(str(v) for v in vals) + "\n};\n"

    header = f"""#ifndef E08_KERNELS_H
#define E08_KERNELS_H
#define E08_NUM_KERNELS {len(KERNELS)}
#define E08_NUM_SIZES {len(SIZES)}
typedef void (*e08_kernel_fn)(const float *, const float *, float *, int, int, int);
extern e08_kernel_fn scalar_kernel_table[E08_NUM_KERNELS];
extern e08_kernel_fn simd_kernel_table[E08_NUM_KERNELS];
static const char *e08_kernel_names[E08_NUM_KERNELS] = {{
    {", ".join(json.dumps(n) for n in names)}
}};
static const char *e08_kernel_categories[E08_NUM_KERNELS] = {{
    {", ".join(json.dumps(c) for c in cats)}
}};
static const char *e08_kernel_patterns[E08_NUM_KERNELS] = {{
    {", ".join(json.dumps(p) for p in patterns)}
}};
static const char *e08_kernel_gathers[E08_NUM_KERNELS] = {{
    {", ".join(json.dumps(g) for g in gathers)}
}};
{carr("int", "e08_kernel_ops", ops_list)}{carr("int", "e08_kernel_loads", loads_list)}{carr("int", "e08_kernel_strided", strided_list)}{carr("int", "e08_default_sizes", SIZES)}
#endif
"""
    with open(os.path.join(outdir, "kernels.h"), "w") as f:
        f.write(header)

    c_lines = ['#include "kernels.h"', "#include <stdint.h>", "",
               "#define E08_CAT2(a, b) a##b",
               "#define E08_CAT(a, b) E08_CAT2(a, b)",
               "#define KFN(n) E08_CAT(E08_PREFIX, n)", ""]
    for idx, k in enumerate(KERNELS):
        c_lines.append(
            f"void KFN(k{idx})(const float * restrict a, const float * restrict b,\n"
            f"             float * restrict out, int start, int end, int n) {{")
        c_lines.append("  for (int i = start; i < end; i++) {")
        c_lines.append(c_kernel_body(k, idx))
        c_lines.append("#ifdef E08_MUTANT")
        if idx == 0:
            c_lines.append("    if (i == 0) out[i] = out[i] + 1.0f;")
        c_lines.append("#endif")
        c_lines.append("  }")
        c_lines.append("}")
        c_lines.append("")
    c_lines.append("e08_kernel_fn KFN(kernel_table)[E08_NUM_KERNELS] = {")
    c_lines.append("    " + ", ".join(f"KFN(k{i})" for i in range(len(KERNELS))))
    c_lines.append("};")
    c_lines.append("")
    with open(os.path.join(outdir, "kernels.c"), "w") as f:
        f.write("\n".join(c_lines))

    m_lines = ["#include <metal_stdlib>", "using namespace metal;", ""]
    for idx, k in enumerate(KERNELS):
        m_lines.append(
            f"kernel void gpu_k{idx}(device const float *a [[buffer(0)]],\n"
            f"                       device const float *b [[buffer(1)]],\n"
            f"                       device float *out [[buffer(2)]],\n"
            f"                       constant int &n [[buffer(3)]],\n"
            f"                       uint gid [[thread_position_in_grid]]) {{")
        m_lines.append("  int i = (int)gid;")
        m_lines.append("  if (i >= n) return;")
        m_lines.append(msl_kernel_body(k, idx))
        m_lines.append("}")
        m_lines.append("")
    with open(os.path.join(outdir, "kernels.metal"), "w") as f:
        f.write("\n".join(m_lines))

    meta = {
        "kernels": [
            {
                "id": i,
                "name": k["name"],
                "category": k["category"],
                "pattern": k["pattern"],
                "gather": k["gather"],
                "ops": k["ops"],
                "loads": k["loads"],
                "strided": k["strided"],
                "c_expression": cstr(k["out"]),
            }
            for i, k in enumerate(KERNELS)
        ],
        "sizes": SIZES,
    }
    with open(os.path.join(outdir, "kernel_meta.json"), "w") as f:
        json.dump(meta, f, indent=2)
        f.write("\n")
    print(f"wrote {len(KERNELS)} kernels to {outdir}")


# --- deterministic inputs and independent oracle ----------------------------
def fill_inputs(kernel_id, n):
    state = (0x9E3779B97F4A7C15 ^ ((kernel_id + 1) * 0xD1B54A32D192ED03) ^ n) & 0xFFFFFFFFFFFFFFFF
    a = []
    b = []
    for _ in range(n):
        state = (state * 6364136223846793005 + 1442695040888963407) & 0xFFFFFFFFFFFFFFFF
        a.append(float(int((state >> 33) % 17) - 8))
        state = (state * 6364136223846793005 + 1442695040888963407) & 0xFFFFFFFFFFFFFFFF
        b.append(float(int((state >> 33) % 17) - 8))
    return a, b


def gather_i(gather, i, n):
    if gather == "reverse":
        return n - 1 - i
    if gather == "xor1":
        return i ^ 1
    if gather == "xor3":
        return i ^ 3
    if gather == "shift":
        return (i + n // 2) % n
    if gather == "stride3":
        return (i * 3 + 1) % n
    if gather == "stride7":
        return (i * 7 + 3) % n
    if gather == "stride13":
        return (i * 13 + 5) % n
    raise ValueError(gather)


def oracle_values(kernel, a, b, n):
    out = []
    for i in range(n):
        env = {}
        if kernel["pattern"] == "gather":
            env["x"] = a[gather_i(kernel["gather"], i, n)]
        else:
            env["x"] = a[i]
        env["y"] = b[i]
        if kernel["pattern"] == "stencil1":
            env["l1"] = a[i - 1] if i > 0 else 0.0
            env["r1"] = a[i + 1] if i + 1 < n else 0.0
        elif kernel["pattern"] == "stencil2":
            env["l1"] = a[i - 1] if i > 0 else 0.0
            env["r1"] = a[i + 1] if i + 1 < n else 0.0
            env["l2"] = a[i - 2] if i > 1 else 0.0
            env["r2"] = a[i + 2] if i + 2 < n else 0.0
        for name, expr in kernel["temps"]:
            env[name] = pyval(expr, env)
        out.append(pyval(kernel["out"], env))
    return out


def float_bits(value):
    return struct.unpack("<I", struct.pack("<f", value))[0]


def oracle_check(path, size):
    expected = []
    for kid, k in enumerate(KERNELS):
        a, b = fill_inputs(kid, size)
        vals = oracle_values(k, a, b, size)
        expected.append([float_bits(v) for v in vals])
    with open(path) as f:
        lines = [line.strip() for line in f if line.strip()]
    if len(lines) != len(KERNELS):
        print(f"oracle mismatch: expected {len(KERNELS)} lines, got {len(lines)}")
        return 1
    mismatches = 0
    for kid, line in enumerate(lines):
        parts = line.split()
        if parts[0] != str(kid) or len(parts) != size + 1:
            print(f"oracle format error on kernel {kid}: got {len(parts)} fields")
            return 1
        got = [int(x, 16) for x in parts[1:]]
        exp = expected[kid]
        for i, (g, e) in enumerate(zip(got, exp)):
            if g != e:
                if mismatches < 5:
                    print(f"oracle mismatch kernel={KERNELS[kid]['name']} i={i} got=0x{g:08x} expected=0x{e:08x}")
                mismatches += 1
    print(f"oracle size={size} kernels={len(KERNELS)} values={len(KERNELS)*size} mismatches={mismatches}")
    return 0 if mismatches == 0 else 1


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out")
    ap.add_argument("--oracle-check", nargs=2, metavar=("DUMP", "SIZE"))
    args = ap.parse_args()
    if args.out:
        emit(args.out)
    if args.oracle_check:
        sys.exit(oracle_check(args.oracle_check[0], int(args.oracle_check[1])))
    if not args.out and not args.oracle_check:
        ap.error("need --out or --oracle-check")


if __name__ == "__main__":
    main()
