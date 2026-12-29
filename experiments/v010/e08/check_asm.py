#!/usr/bin/env python3
"""Check which E08 kernels actually received ARM64 NEON vector code.

Runs llvm-objdump on the scalar and SIMD kernel objects and counts vector
floating-point/select instructions per generated function. Exits nonzero if
the scalar object contains any vector FP instruction or the SIMD object
contains none across the suite.
"""
import csv
import os
import re
import subprocess
import sys


def objdump():
    for name in ("llvm-objdump", "/opt/homebrew/opt/llvm/bin/llvm-objdump"):
        try:
            out = subprocess.run([name, "--version"], capture_output=True, text=True)
            if out.returncode == 0:
                return name
        except FileNotFoundError:
            pass
    raise SystemExit("llvm-objdump not found on PATH")


VEC_FP_RE = re.compile(r"\b(fadd|fsub|fmul|fdiv|fneg|fabs|fmax|fmin|fcmp|fsel|bsl|bit|bif)[a-z0-9.]*\b")
VEC_REG_RE = re.compile(r"\b[vq][0-9]+\b")
ANY_VEC_OP_RE = re.compile(r"\b(v|q)[0-9]+\b")


def disasm_symbol(tool, obj, symbol):
    proc = subprocess.run(
        [tool, "-d", "--no-show-raw-insn", f"--disassemble-symbols={symbol}", obj],
        capture_output=True, text=True,
    )
    if proc.returncode != 0:
        raise SystemExit(f"objdump failed for {symbol}: {proc.stderr}")
    return proc.stdout.splitlines()


def count_symbol(tool, obj, symbol):
    lines = disasm_symbol(tool, obj, symbol)
    vec_fp = 0
    vec_any = 0
    insns = 0
    for line in lines:
        if ":" not in line or "\t" not in line:
            continue
        insn = line.split("\t", 1)[1].strip()
        if not insn:
            continue
        insns += 1
        mnemonic = insn.split()[0]
        if VEC_FP_RE.search(mnemonic) and VEC_REG_RE.search(insn):
            vec_fp += 1
        if ANY_VEC_OP_RE.search(insn):
            vec_any += 1
    return vec_fp, vec_any, insns


def insn_count(lines):
    return sum(1 for line in lines if ":" in line and "\t" in line)


def main():
    if len(sys.argv) != 4:
        raise SystemExit("usage: check_asm.py SCALAR_OBJ SIMD_OBJ OUT_CSV")
    scalar_obj, simd_obj, out_csv = sys.argv[1:]
    tool = objdump()
    import json
    meta_path = os.path.join(os.path.dirname(scalar_obj), "kernel_meta.json")
    meta = json.load(open(meta_path))
    rows = []
    scalar_vec_total = 0
    simd_vec_total = 0
    for k in meta["kernels"]:
        idx = k["id"]
        sfp, sany, sins = count_symbol(tool, scalar_obj, f"_scalar_k{idx}")
        vfp, vany, vins = count_symbol(tool, simd_obj, f"_simd_k{idx}")
        scalar_vec_total += sfp
        simd_vec_total += vfp
        rows.append({
            "kernel_id": idx,
            "kernel_name": k["name"],
            "category": k["category"],
            "ops": k["ops"],
            "scalar_vec_fp": sfp,
            "scalar_vec_any": sany,
            "scalar_insns": sins,
            "simd_vec_fp": vfp,
            "simd_vec_any": vany,
            "simd_insns": vins,
            "simd_vectorized": int(vfp > 0 or vany > 0),
        })
    with open(out_csv, "w", newline="") as f:
        w = csv.DictWriter(f, fieldnames=list(rows[0].keys()))
        w.writeheader()
        w.writerows(rows)
    print(f"asm check scalar_vec_fp_total={scalar_vec_total} simd_vec_fp_total={simd_vec_total} "
          f"simd_vectorized_kernels={sum(r['simd_vectorized'] for r in rows)}/{len(rows)}")
    if scalar_vec_total != 0:
        print("FAIL: scalar object contains vector FP instructions", file=sys.stderr)
        return 1
    if simd_vec_total == 0:
        print("FAIL: SIMD object contains no vector FP instructions", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
