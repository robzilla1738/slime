"""Measure one resident native Slime image filter with two forced CPU paths."""
import argparse
import hashlib
import json
import math
import os
import platform
import random
import re
import statistics as stats
import subprocess
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
SIZES = (0, 1, 3, 4, 5, 37, 63, 64, 65, 255, 256, 257, 4096, 100003, 1000000)
BLOCKS = 30
SEED = 8004


def run(*args):
    return subprocess.run(args, text=True, stdout=subprocess.PIPE, check=True).stdout


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def hardware():
    system = platform.system()
    if system == "Darwin":
        cpu = run("sysctl", "-n", "machdep.cpu.brand_string").strip()
    elif system == "Linux":
        info = Path("/proc/cpuinfo").read_text()
        cpu = next((line.split(":", 1)[1].strip() for line in info.splitlines()
                    if line.startswith(("model name", "Hardware"))), platform.machine())
    else:
        raise SystemExit("Requires macOS or Linux")
    return dict(cpu=cpu, machine=platform.machine(), os=platform.platform(),
                logical_cpus=os.cpu_count(), load_average=os.getloadavg())


def build(slime, out):
    source, driver = HERE / "blend.slime", HERE / "native_pair.c"
    exe, obj, archive = out / "pair", out / "libblend.o", out / "libblend.a"
    commands = [
        [str(slime), "build", str(source), "--lib", "--target", "native", "--release",
         "--emit-compute", "--simd128", "--out", str(out)],
        ["clang", "-O2", "-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic",
         "-ffp-contract=off", "-fno-lto", "-I", str(out), str(driver), str(archive), "-o", str(exe)],
        ["llvm-objdump", "-d", "--no-show-raw-insn", str(exe)],
    ]
    (out / "build.log").write_text(run(*commands[0]) + run(*commands[1]))
    assembly = run(*commands[2])
    (out / "instructions.txt").write_text(assembly)
    for mode in ("scalar", "simd"):
        _, symbol, rest = assembly.partition(f"slime_map_blend_{mode}>:")
        if not symbol:
            raise ValueError(f"missing {mode} in linked executable")
        body = rest.split("\n\n", 1)[0]
        for op in ("sub", "mul", "add"):
            packed = re.search(rf"\b(?:f{op}\.4s|v?{op}ps)\b", body)
            scalar = re.search(rf"\b(?:f{op}|v?{op}ss)\s", body)
            if mode == "scalar" and not scalar:
                raise ValueError(f"missing scalar {op} in {body}")
            if bool(packed) != (mode == "simd"):
                raise ValueError(f"unexpected {mode} packed {op} in {body}")
    run(exe, "--check")
    files = (Path(__file__), source, driver, slime, obj, archive, exe, out / "instructions.txt")
    return exe, dict(commands=commands, sha256={p.name: sha(p) for p in files},
                     slime=run(slime, "--version").strip(), clang=run("clang", "--version").splitlines()[0],
                     objdump=run("llvm-objdump", "--version").splitlines()[0])


def parse_pair(lines, n, first):
    pair = {"n": n, "first": ("scalar", "simd")[first]}
    for i, line in enumerate(lines):
        count, mode, result, reps, ns, inputs, output = line.split()
        expected = n if mode == "scalar" else n // 4
        runs = math.ceil(262144 / n) if expected else 0
        if (int(count) != n or mode != ("scalar", "simd")[first ^ i] or int(result) != expected
                or int(reps) != runs or (int(ns) > 0) != bool(runs)):
            raise ValueError(f"unexpected observation: {line}")
        pair[mode] = dict(returned=expected, calls=runs, elapsed_ns=int(ns),
                          input_checksum=inputs, output_checksum=output if runs else None)
    for field in ("input_checksum", "output_checksum"):
        if field == "output_checksum" and n < 4:
            continue
        if pair["scalar"][field] != pair["simd"][field]:
            raise ValueError(f"unmatched pair: {pair}")
    return pair


def summarize(rows):
    def describe(xs):
        return dict(median_ns=stats.median(xs), p95_ns=sorted(xs)[math.ceil(.95 * len(xs)) - 1],
                    variance_ns2=stats.variance(xs), stdev_ns=stats.stdev(xs))

    samples = {}
    for mode in ("scalar", "simd"):
        if rows[0][mode]["calls"]:
            samples[mode] = [r[mode]["elapsed_ns"] / r[mode]["calls"] for r in rows]
    result = {mode: describe(xs) for mode, xs in samples.items()}
    if "simd" in samples:
        ratios = [a / b for a, b in zip(samples["scalar"], samples["simd"])]
        rng = random.Random(SEED)
        boot = sorted(stats.median(rng.choices(ratios, k=BLOCKS)) for _ in range(5000))
        result.update(paired_scalar_over_simd=stats.median(ratios), bootstrap95=[boot[124], boot[4874]])
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--slime", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--check-only", action="store_true", help="build, inspect instructions and run controls")
    args = p.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    exe, build_info = build(args.slime.resolve(strict=True), out)
    report = dict(schema="slime-native-pair/1", hardware=hardware(), build=build_info, seed=SEED,
                  scope="warm resident C ABI, one process per block, no release or energy claim",
                  started_unix_ns=time.time_ns(), sizes=SIZES, blocks=[])
    if args.check_only:
        print("PASS native blend disassembly, parity and mutation controls")
        return
    rng = random.Random(SEED)
    orders = {n: [0, 1] * (BLOCKS // 2) for n in SIZES}
    for sequence in orders.values():
        rng.shuffle(sequence)
    checksums = {}
    for block in range(BLOCKS):
        order = rng.sample(SIZES, len(SIZES))
        argv = [str(v) for n in order for v in (n, orders[n][block])]
        raw = run(exe, *argv)
        (out / f"block-{block:02}.txt").write_text(raw)
        lines = raw.splitlines()
        if len(lines) != 2 * len(SIZES):
            raise ValueError("incomplete block")
        pairs = []
        for i, n in enumerate(order):
            pair = parse_pair(lines[2*i:2*i+2], n, orders[n][block])
            hashes = pair["scalar"]["input_checksum"], pair["scalar"]["output_checksum"]
            if checksums.setdefault(n, hashes) != hashes:
                raise ValueError(f"fixture drift at {n}")
            pairs.append(pair)
        report["blocks"].append(dict(index=block, pairs=pairs, load_average=os.getloadavg()))
    report["finished_unix_ns"] = time.time_ns()
    report["summary"] = {n: summarize([row for b in report["blocks"] for row in b["pairs"]
                                       if row["n"] == n]) for n in SIZES}
    (out / "report.json").write_text(json.dumps(report, indent=2, allow_nan=False) + "\n")
    print(out / "report.json")


if __name__ == "__main__":
    main()
