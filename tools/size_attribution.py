#!/usr/bin/env python3
"""Reproducible binary ownership attribution, PR cause-diff, isolation trials,
and raised-bar 50-sample + app sweep for Slime v0.1.0 order B05.

Uses only the Python 3.9+ standard library and never honors perf overrides.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile

A38_HELLO_NATIVE_MAX_BYTES = 14_504
A38_HELLO_WEB_MAX_BYTES = 181

BYTE_CLASSES = (
    "application",
    "private_dependency",
    "release_runtime",
    "host_glue",
    "dynamic_library",
    "shader",
    "font",
    "asset",
    "debug_payload",
    "container_overhead",
    "unassigned",
)

# 50 distinct self-contained Slime programs spanning scalars, math, control
# flow, structs, enums, tuples, arrays, generics, traits, errors, strings,
# recursion, closures, and capability provider stubs.
SAMPLES_50: list[tuple[str, str]] = [
    ("s01_hello", "pub fn main() -> i32 { 0 }\n"),
    ("s02_const_i32", "pub fn main() -> i32 { 42 }\n"),
    ("s03_add_param", "@export\npub fn f(x: i32) -> i32 { x + 7 }\npub fn main() -> i32 { f(3) }\n"),
    ("s04_mul_sub", "@export\npub fn f(a: i32, b: i32) -> i32 { a * b - 1 }\npub fn main() -> i32 { f(6, 7) }\n"),
    ("s05_i64_arith", "@export\npub fn f(x: i64) -> i64 { x * 3i64 + 11i64 }\npub fn main() -> i32 { (f(5i64) % 100i64).to_i32() }\n"),
    ("s06_u32_hash", "@export\npub fn f(x: u32) -> u32 { (x ^ 2166136261u32).wrapping_mul(16777619u32) }\npub fn main() -> i32 { (f(7u32) & 127u32).to_i32() }\n"),
    ("s07_u64_mix", "@export\npub fn f(x: u64) -> u64 { x.wrapping_mul(6364136223846793005u64).wrapping_add(1u64) }\npub fn main() -> i32 { (f(9u64) & 63u64).to_i32() }\n"),
    ("s08_bool_logic", "@export\npub fn f(a: bool, b: bool) -> bool { (a && !b) || (!a && b) }\npub fn main() -> i32 { if f(true, false) { 1 } else { 0 } }\n"),
    ("s09_if_chain", "@export\npub fn f(x: i32) -> i32 { if x < 0 { -1 } else if x == 0 { 0 } else { 1 } }\npub fn main() -> i32 { f(5) }\n"),
    ("s10_while_sum", "@export\npub fn f(n: i32) -> i32 {\n    let mut i = 0\n    let mut s = 0\n    while i < n {\n        s = s + i\n        i = i + 1\n    }\n    s\n}\npub fn main() -> i32 { f(10) }\n"),
    ("s11_for_range", "@export\npub fn f(n: i32) -> i32 {\n    let mut s = 0\n    for i in 0..n { s = s + i }\n    s\n}\npub fn main() -> i32 { f(10) }\n"),
    ("s12_nested_loop", "@export\npub fn f(n: i32) -> i32 {\n    let mut s = 0\n    for i in 0..n {\n        for j in 0..n { s = s + i + j }\n    }\n    s\n}\npub fn main() -> i32 { f(4) }\n"),
    ("s13_bit_ops", "@export\npub fn f(x: u32) -> u32 { ((x << 3u32) | (x >> 29u32)) & 255u32 }\npub fn main() -> i32 { f(19u32).to_i32() }\n"),
    ("s14_abs_i32", "@export\npub fn f(x: i32) -> i32 { if x < 0 { -x } else { x } }\npub fn main() -> i32 { f(-12) }\n"),
    ("s15_min_max", "@export\npub fn f(a: i32, b: i32) -> i32 { if a < b { a } else { b } }\npub fn main() -> i32 { f(8, 3) }\n"),
    ("s16_fib_iter", "@export\npub fn f(n: i32) -> i32 {\n    let mut a = 0\n    let mut b = 1\n    for _ in 0..n {\n        let t = a + b\n        a = b\n        b = t\n    }\n    a\n}\npub fn main() -> i32 { f(10) }\n"),
    ("s17_fib_rec", "@export\npub fn f(n: i32) -> i32 { if n <= 1 { n } else { f(n - 1) + f(n - 2) } }\npub fn main() -> i32 { f(8) }\n"),
    ("s18_gcd", "@export\npub fn f(a0: i32, b0: i32) -> i32 {\n    let mut a = a0\n    let mut b = b0\n    while b != 0 {\n        let t = a % b\n        a = b\n        b = t\n    }\n    a\n}\npub fn main() -> i32 { f(48, 18) }\n"),
    ("s19_collatz_steps", "@export\npub fn f(n0: i32) -> i32 {\n    let mut n = n0\n    let mut s = 0\n    while n > 1 {\n        if n % 2 == 0 { n = n / 2 } else { n = n * 3 + 1 }\n        s = s + 1\n    }\n    s\n}\npub fn main() -> i32 { f(27) }\n"),
    ("s20_f32_lerp", "@export\npub fn f(a: f32, b: f32, t: f32) -> f32 { a + (b - a) * t }\npub fn main() -> i32 { if f(0.0, 10.0, 0.5) > 4.0 { 1 } else { 0 } }\n"),
    ("s21_f64_poly", "@export\npub fn f(x: f64) -> f64 { x * x * 0.5f64 - x * 1.25f64 + 3.0f64 }\npub fn main() -> i32 { if f(2.0f64) > 2.0f64 { 1 } else { 0 } }\n"),
    ("s22_f32_clamp", "@export\npub fn f(x: f32, lo: f32, hi: f32) -> f32 { if x < lo { lo } else if x > hi { hi } else { x } }\npub fn main() -> i32 { if f(2.5, 0.0, 1.0) == 1.0 { 1 } else { 0 } }\n"),
    ("s23_struct_pair", "@copy\nstruct Pair { a: i32, b: i32 }\n@export\npub fn f(x: i32) -> i32 {\n    let p = Pair { a: x, b: x + 1 }\n    p.a + p.b\n}\npub fn main() -> i32 { f(5) }\n"),
    ("s24_struct_vec3", "@copy\nstruct V3 { x: f32, y: f32, z: f32 }\nfn dot(a: V3, b: V3) -> f32 { a.x * b.x + a.y * b.y + a.z * b.z }\n@export\npub fn f(k: f32) -> f32 { dot(V3 { x: k, y: 2.0, z: 3.0 }, V3 { x: 1.0, y: k, z: 1.0 }) }\npub fn main() -> i32 { if f(2.0) > 8.0 { 1 } else { 0 } }\n"),
    ("s25_struct_nested", "@copy\nstruct A { v: i32 }\n@copy\nstruct B { a: A, w: i32 }\n@export\npub fn f(x: i32) -> i32 {\n    let b = B { a: A { v: x }, w: 4 }\n    b.a.v * b.w\n}\npub fn main() -> i32 { f(3) }\n"),
    ("s26_enum_unit", "@copy\nenum Dir { N, E, S, W }\nfn code(d: Dir) -> i32 { match d { .N => 0, .E => 1, .S => 2, .W => 3 } }\n@export\npub fn f(x: i32) -> i32 {\n    let d = if x == 0 { Dir.N } else { Dir.E }\n    code(d)\n}\npub fn main() -> i32 { f(1) }\n"),
    ("s27_enum_payload", "@copy\nenum Val { Empty, Int(i32), Pair(i32, i32) }\nfn eval(v: Val) -> i32 { match v { .Empty => 0, .Int(x) => x, .Pair(a, b) => a + b } }\n@export\npub fn f(x: i32) -> i32 { eval(Val.Pair(x, 7)) }\npub fn main() -> i32 { f(5) }\n"),
    ("s28_option_match", "@export\npub fn f(x: i32) -> i32 {\n    let o: Option<i32> = if x > 0 { Some(x) } else { None }\n    match o { Some(v) => v, None => 0 }\n}\npub fn main() -> i32 { f(9) }\n"),
    ("s29_result_ok_err", "fn div_pos(a: i32, b: i32) -> Result<i32, i32> { if b == 0 { Err(1) } else { Ok(a / b) } }\n@export\npub fn f(a: i32, b: i32) -> i32 { match div_pos(a, b) { Ok(q) => q, Err(e) => -e } }\npub fn main() -> i32 { f(20, 4) }\n"),
    ("s30_result_try", "fn step(x: i32) -> Result<i32, i32> { if x < 0 { Err(2) } else { Ok(x + 1) } }\nfn chain(x: i32) -> Result<i32, i32> {\n    let a = step(x)?\n    let b = step(a)?\n    Ok(b)\n}\n@export\npub fn f(x: i32) -> i32 { match chain(x) { Ok(v) => v, Err(e) => -e } }\npub fn main() -> i32 { f(10) }\n"),
    ("s31_tuple_swap", "@export\npub fn f(a: i32, b: i32) -> i32 {\n    let t = (b, a)\n    t.0 * 10 + t.1\n}\npub fn main() -> i32 { f(3, 4) }\n"),
    ("s32_tuple_triple", "@export\npub fn f(x: i32) -> i32 {\n    let t = (x, x + 1, x + 2)\n    t.0 + t.1 + t.2\n}\npub fn main() -> i32 { f(2) }\n"),
    ("s33_generic_id", "fn id<T>(x: T) -> T { x }\n@export\npub fn f(x: i32) -> i32 { id(x) }\npub fn main() -> i32 { f(11) }\n"),
    ("s34_generic_phantom", "fn const_add<T>(x: i32) -> i32 { x + 42 }\n@export\npub fn f(x: i32) -> i32 { const_add.<i32>(x) + const_add.<u64>(x) + const_add.<bool>(x) }\npub fn main() -> i32 { f(1) % 100 }\n"),
    ("s35_generic_ord", "fn clamp_t<T: Ord>(v: T, lo: T, hi: T) -> T { if v < lo { lo } else if v > hi { hi } else { v } }\n@export\npub fn f(x: i32) -> i32 { clamp_t(x, 0, 10) }\npub fn main() -> i32 { f(15) }\n"),
    ("s36_generic_pair", "@copy\nstruct Boxed<T> { val: T }\n@export\npub fn f(x: i32) -> i32 {\n    let a = Boxed { val: x }\n    let b = Boxed { val: x + 2 }\n    a.val + b.val\n}\npub fn main() -> i32 { f(4) }\n"),
    ("s37_trait_impl", "trait Score { fn score(self) -> i32 }\n@copy\nstruct Item { n: i32 }\nimpl Score for Item { fn score(self) -> i32 { self.n * 3 } }\n@export\npub fn f(x: i32) -> i32 { Item { n: x }.score() }\npub fn main() -> i32 { f(7) }\n"),
    ("s38_closure_local", "@export\npub fn f(x: i32) -> i32 {\n    let add = |y: i32| y + x\n    add(5)\n}\npub fn main() -> i32 { f(6) }\n"),
    ("s39_match_guard", "@export\npub fn f(x: i32) -> i32 { match x { 0 => 10, 1 => 20, _ => x + 1 } }\npub fn main() -> i32 { f(5) }\n"),
    ("s40_array_sum", "@export\npub fn f(k: i32) -> i32 {\n    let xs = [k, k + 1, k + 2, k + 3]\n    xs[0] + xs[1] + xs[2] + xs[3]\n}\npub fn main() -> i32 { f(2) }\n"),
    ("s41_array_mut", "@export\npub fn f(k: i32) -> i32 {\n    let mut xs = [1, 2, 3, 4]\n    xs[2] = k\n    xs[0] + xs[2]\n}\npub fn main() -> i32 { f(9) }\n"),
    ("s42_helper_chain", "fn h1(x: i32) -> i32 { x + 1 }\nfn h2(x: i32) -> i32 { h1(x) * 2 }\nfn h3(x: i32) -> i32 { h2(x) - 3 }\n@export\npub fn f(x: i32) -> i32 { h3(x) }\npub fn main() -> i32 { f(10) }\n"),
    ("s43_wrapping_add", "@export\npub fn f(x: i32) -> i32 { x.wrapping_add(100) }\npub fn main() -> i32 { f(5) }\n"),
    ("s44_checked_div", "@export\npub fn f(a: i32, b: i32) -> i32 { match a.checked_div(b) { Some(q) => q, None => -1 } }\npub fn main() -> i32 { f(15, 3) }\n"),
    ("s45_assert_live", "@export\npub fn f(x: i32) -> i32 {\n    assert x >= 0, \"neg\"\n    x + 1\n}\npub fn main() -> i32 { f(4) }\n"),
    ("s46_dead_helper", "fn dead(x: i32) -> i32 { x * 99999 + 12345 }\n@export\npub fn f(x: i32) -> i32 { x + 1 }\npub fn main() -> i32 { f(2) }\n"),
    ("s47_dead_generic", "fn dead_g<T>(x: i32) -> i32 { x + 777 }\n@export\npub fn f(x: i32) -> i32 { x + 2 }\npub fn main() -> i32 { f(2) }\n"),
    ("s48_multi_export", "@export\npub fn a(x: i32) -> i32 { x + 1 }\n@export\npub fn b(x: i32) -> i32 { x * 2 }\npub fn main() -> i32 { a(b(3)) }\n"),
    ("s49_switch_heavy", "@export\npub fn f(x: i32) -> i32 { match x { 0 => 3, 1 => 1, 2 => 4, 3 => 1, 4 => 5, 5 => 9, 6 => 2, 7 => 6, _ => 0 } }\npub fn main() -> i32 { f(5) }\n"),
    ("s50_const_fold_guard", "const FACTOR: i32 = 7\nconst BIAS: i32 = 13\n@export\npub fn f(x: i32) -> i32 { x * FACTOR + BIAS }\npub fn main() -> i32 { f(3) }\n"),
]

SWEEP_EXAMPLES = [
    "examples/01_hello_math.slime",
    "examples/02_particle_arena.slime",
    "examples/03_audio_synth.slime",
    "examples/05_web_physics_lib.slime",
    "examples/06_indexed_mesh.slime",
    "examples/07_cpu_gpu.slime",
    "examples/v007_single_file_server.slime",
]

SWEEP_APPS = [
    ("dispatch", "apps/dispatch/server/dispatch.slime", "native"),
    ("shop", "apps/slime_shop/server/main.slime", "native"),
    ("order_service", "apps/order_service/slime_native/src/main.slime", "native"),
    ("lens_core", "packages/lens_core/src/lib.slime", "web"),
    ("order_policy", "packages/order_policy/src/lib.slime", "web"),
    ("slime_asteroids", "apps/slime_asteroids/main.slime", "web"),
    ("slime_synth", "apps/slime_synth/main.slime", "web"),
]


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def tool_version(cmd: str) -> str | None:
    exe = shutil.which(cmd)
    if not exe:
        return None
    proc = subprocess.run([exe, "--version"], capture_output=True, text=True, check=False)
    if proc.returncode != 0:
        return None
    return (proc.stdout or proc.stderr).splitlines()[0].strip()


def run_slime_json(slime: Path, args: list[str], cwd: Path | None = None) -> dict:
    proc = subprocess.run(
        [str(slime), *args],
        cwd=cwd,
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"slime {' '.join(args)} failed ({proc.returncode}):\n{proc.stderr}{proc.stdout}"
        )
    return json.loads(proc.stdout)


def build_metadata(slime: Path, repo_root: Path) -> dict:
    rev = subprocess.run(
        ["git", "-C", str(repo_root), "rev-parse", "HEAD"],
        capture_output=True,
        text=True,
        check=False,
    )
    return {
        "git_commit": rev.stdout.strip() if rev.returncode == 0 else "unknown",
        "compiler_path": str(slime),
        "compiler_sha256": sha256_file(slime),
        "compiler_bytes": slime.stat().st_size,
        "platform": platform.platform(),
        "machine": platform.machine(),
        "python": platform.python_version(),
        "clang": tool_version("clang"),
        "wasm_ld": tool_version("wasm-ld"),
    }


def verify_reconciliation(report: dict) -> None:
    totals = report["class_totals"]
    class_sum = sum(totals[k] for k in BYTE_CLASSES)
    shipped = report["shipped_total_bytes"]
    primary = report["primary_raw_bytes"]
    sidecar = report["shipped_sidecar_bytes"]
    if shipped != primary + sidecar:
        raise ValueError(f"shipped_total_bytes ({shipped}) != primary ({primary}) + sidecar ({sidecar})")
    if class_sum != shipped:
        raise ValueError(f"class_totals sum ({class_sum}) != shipped_total_bytes ({shipped})")


def cmd_attribute(args: argparse.Namespace) -> int:
    slime = Path(args.slime).resolve()
    cli = ["size", args.artifact, "--attribution", "--json"]
    if args.source:
        cli.extend(["--source", args.source])
    if args.bundle_dir:
        cli.extend(["--bundle-dir", args.bundle_dir])
    if args.manifest:
        cli.extend(["--manifest", args.manifest])
    if args.target:
        cli.extend(["--target", args.target])
    if args.opt:
        cli.extend(["--opt", args.opt])
    report = run_slime_json(slime, cli)
    verify_reconciliation(report)
    repo_root = Path(__file__).resolve().parent.parent
    report["build_metadata"] = build_metadata(slime, repo_root)
    rendered = json.dumps(report, indent=2, sort_keys=True) + "\n"
    if args.out:
        out_path = Path(args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(rendered, encoding="utf-8")
    sys.stdout.write(rendered)
    return 0


def cmd_diff(args: argparse.Namespace) -> int:
    slime = Path(args.slime).resolve()
    cli = ["size", args.new, "--diff-causes", args.old]
    if args.source:
        cli.extend(["--source", args.source])
    if args.old_source:
        cli.extend(["--old-source", args.old_source])
    if args.bundle_dir:
        cli.extend(["--bundle-dir", args.bundle_dir])
    if args.old_bundle_dir:
        cli.extend(["--old-bundle-dir", args.old_bundle_dir])
    if args.max_growth_bytes is not None:
        cli.extend(["--max-growth-bytes", str(args.max_growth_bytes)])
    if args.max_growth_pct is not None:
        cli.extend(["--max-growth-pct", str(args.max_growth_pct)])
    if args.json:
        cli.append("--json")
    else:
        cli.append("--markdown")
    proc = subprocess.run([str(slime), *cli], capture_output=True, text=True, check=False)
    sys.stdout.write(proc.stdout)
    sys.stderr.write(proc.stderr)
    if proc.returncode != 0:
        return proc.returncode
    if args.fail_on_unaccounted:
        if Path(args.new).suffix == ".json":
            data = json.loads(Path(args.new).read_text(encoding="utf-8"))
        else:
            attr_cli = ["size", args.new, "--attribution", "--json"]
            if args.source:
                attr_cli.extend(["--source", args.source])
            if args.bundle_dir:
                attr_cli.extend(["--bundle-dir", args.bundle_dir])
            data = run_slime_json(slime, attr_cli)
            verify_reconciliation(data)
        if data.get("unassigned_bytes", 0) > 0:
            sys.stderr.write(f"unaccounted bytes: {data['unassigned_bytes']}\n")
            return 1
    return 0


def write_trial_pkg(pkg_dir: Path, src: str, dep_path: Path | None = None) -> None:
    (pkg_dir / "src").mkdir(parents=True, exist_ok=True)
    dep = f'[dependencies]\nlens_core = {{ path = "{dep_path}" }}\n' if dep_path else ""
    (pkg_dir / "slime.toml").write_text(
        f'[package]\nname = "trial"\nversion = "0.1.0"\nedition = "2026"\n[lib]\npath = "src/lib.slime"\n{dep}',
        encoding="utf-8",
    )
    (pkg_dir / "src" / "lib.slime").write_text(src, encoding="utf-8")


def build_and_attribute(
    slime: Path,
    source: Path,
    out_dir: Path,
    target: str,
    opt: str = "size",
    *,
    lib: bool = False,
) -> tuple[dict, dict, Path]:
    out_dir.mkdir(parents=True, exist_ok=True)
    cmd = ["build", str(source), "--release", "--opt", opt, "--target", target, "--out", str(out_dir), "--json"]
    if lib and target == "web":
        cmd.append("--lib")
    build = run_slime_json(slime, cmd)
    primary = Path(build["size"]["artifact"])
    bundle_dir = str(out_dir) if target == "web" and not lib else None
    attr_cmd = ["size", str(primary), "--attribution", "--source", str(source), "--target", target, "--opt", opt, "--json"]
    if bundle_dir:
        attr_cmd.extend(["--bundle-dir", bundle_dir])
    attr = run_slime_json(slime, attr_cmd)
    verify_reconciliation(attr)
    return build, attr, primary


def cmd_trials(args: argparse.Namespace) -> int:
    slime = Path(args.slime).resolve()
    repo_root = Path(__file__).resolve().parent.parent
    lens_core = repo_root / "packages" / "lens_core"
    large_blob = "X" * 65536
    trial_sources = {
        "minimum": (
            "@export\npub fn run(x: u32) -> u32 { x }\n"
            "pub fn main(argc: i32, _argv: usize) -> i32 { run(argc.to_u32()).to_i32() }\n",
            None,
        ),
        "unused_large_asset": (
            "@export\npub fn run(x: u32) -> u32 { x }\n"
            "pub fn main(argc: i32, _argv: usize) -> i32 { run(argc.to_u32()).to_i32() }\n"
            f'fn unused_blob() -> str {{ "{large_blob}" }}\n'
            "fn unused_clock() -> u64 uses { Clock } { Clock.now_ns() }\n",
            lens_core,
        ),
        "reachable_provider": (
            "use lens_core.{component_id_u32}\n"
            "@export\npub fn run(x: u32) -> u32 { component_id_u32([x]) }\n"
            "pub fn main(argc: i32, _argv: usize) -> i32 { (run(argc.to_u32()) & 127u32).to_i32() }\n",
            lens_core,
        ),
        "reachable_generic": (
            "fn mix<T>(x: u32, y: u32) -> u32 { (x ^ y).wrapping_mul(16777619u32) }\n"
            "@export\npub fn run(x: u32) -> u32 { mix.<i32>(x, 11u32) + mix.<u64>(x, 11u32) + mix.<bool>(x, 11u32) }\n"
            "pub fn main(argc: i32, _argv: usize) -> i32 { (run(argc.to_u32()) & 127u32).to_i32() }\n",
            None,
        ),
    }

    results: dict = {"metadata": build_metadata(slime, repo_root), "targets": {}}
    with tempfile.TemporaryDirectory(prefix="slime-b05-trials-") as tmp:
        tmp_path = Path(tmp)
        for target in ("web", "native"):
            t_rows: dict = {}
            for name, (src, dep) in trial_sources.items():
                pkg_dir = tmp_path / target / name / "pkg"
                out_dir = tmp_path / target / name / "out"
                write_trial_pkg(pkg_dir, src, dep)
                build, attr, primary = build_and_attribute(
                    slime, pkg_dir, out_dir, target, opt="size", lib=(target == "web")
                )
                t_rows[name] = {
                    "primary_bytes": attr["primary_raw_bytes"],
                    "gzip_bytes": attr["compression"]["gzip_bytes"],
                    "shipped_total_bytes": attr["shipped_total_bytes"],
                    "sha256": sha256_file(primary),
                    "blake3": attr["blake3"],
                    "class_totals": attr["class_totals"],
                    "source_paths_count": len(attr["source_paths"]),
                    "specializations_count": len(build.get("specializations", [])),
                    "loader": attr["loader"],
                    "dynamic_libs": attr["dynamic_libs"],
                    "sample_paths": attr["source_paths"][:5],
                }
            base = t_rows["minimum"]
            unused = t_rows["unused_large_asset"]
            prov = t_rows["reachable_provider"]
            gen = t_rows["reachable_generic"]
            # Check strict B05 isolation invariants.
            if unused["primary_bytes"] != base["primary_bytes"]:
                raise RuntimeError(
                    f"{target}: unused 64 KiB asset changed binary size: {base['primary_bytes']} -> {unused['primary_bytes']}"
                )
            if unused["sha256"] != base["sha256"]:
                raise RuntimeError(
                    f"{target}: unused 64 KiB asset changed binary sha256"
                )
            if prov["primary_bytes"] <= base["primary_bytes"]:
                raise RuntimeError(
                    f"{target}: reachable provider did not grow binary as expected: {base['primary_bytes']} -> {prov['primary_bytes']}"
                )
            if gen["specializations_count"] != 1:
                raise RuntimeError(
                    f"{target}: expected 3 phantom generic calls to dedup to 1 spec, got {gen['specializations_count']}"
                )
            # Speed-vs-size tradeoff trial on reachable_provider.
            speed_pkg = tmp_path / target / "reachable_provider" / "pkg"
            speed_out = tmp_path / target / "reachable_provider_speed" / "out"
            _, speed_attr, _ = build_and_attribute(
                slime, speed_pkg, speed_out, target, opt="speed", lib=(target == "web")
            )
            t_rows["speed_vs_size_provider"] = {
                "size_opt_bytes": prov["primary_bytes"],
                "size_opt_gzip": prov["gzip_bytes"],
                "speed_opt_bytes": speed_attr["primary_raw_bytes"],
                "speed_opt_gzip": speed_attr["compression"]["gzip_bytes"],
                "delta_bytes": speed_attr["primary_raw_bytes"] - prov["primary_bytes"],
                "delta_gzip": speed_attr["compression"]["gzip_bytes"] - prov["gzip_bytes"],
            }
            results["targets"][target] = t_rows

    rendered = json.dumps(results, indent=2, sort_keys=True) + "\n"
    if args.out:
        out_path = Path(args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(rendered, encoding="utf-8")
    sys.stdout.write(rendered)
    return 0


def cmd_sweep(args: argparse.Namespace) -> int:
    slime = Path(args.slime).resolve()
    repo_root = Path(__file__).resolve().parent.parent
    results: dict = {
        "metadata": build_metadata(slime, repo_root),
        "hello": {},
        "samples": [],
        "examples": [],
        "apps": [],
    }
    with tempfile.TemporaryDirectory(prefix="slime-b05-sweep-") as tmp:
        tmp_path = Path(tmp)
        # 1. A38 Hello gate.
        hello_src = tmp_path / "hello.slime"
        hello_src.write_text("pub fn main() -> i32 { 0 }\n", encoding="utf-8")
        for target, cap in (("native", A38_HELLO_NATIVE_MAX_BYTES), ("web", A38_HELLO_WEB_MAX_BYTES)):
            _, attr, _ = build_and_attribute(
                slime, hello_src, tmp_path / f"hello_{target}", target, opt="size", lib=(target == "web")
            )
            raw = attr["primary_raw_bytes"]
            results["hello"][target] = {
                "raw_bytes": raw,
                "gzip_bytes": attr["compression"]["gzip_bytes"],
                "shipped_sidecar_bytes": attr["shipped_sidecar_bytes"],
                "shipped_total_bytes": attr["shipped_total_bytes"],
                "unassigned_bytes": attr["unassigned_bytes"],
                "cap_bytes": cap,
                "passed": raw <= cap,
                "class_totals": attr["class_totals"],
                "loader": attr["loader"],
                "dynamic_libs": attr["dynamic_libs"],
            }

        # 2. 50 distinct sample programs across native and web.
        for name, code in SAMPLES_50:
            src = tmp_path / "samples" / f"{name}.slime"
            src.parent.mkdir(parents=True, exist_ok=True)
            src.write_text(code, encoding="utf-8")
            row: dict = {"name": name}
            for target in ("native", "web"):
                try:
                    _, attr, _ = build_and_attribute(
                        slime, src, tmp_path / "samples_out" / target / name, target, opt="size", lib=(target == "web")
                    )
                    row[target] = {
                        "ok": True,
                        "raw_bytes": attr["primary_raw_bytes"],
                        "gzip_bytes": attr["compression"]["gzip_bytes"],
                        "shipped_sidecar_bytes": attr["shipped_sidecar_bytes"],
                        "shipped_total_bytes": attr["shipped_total_bytes"],
                        "unassigned_bytes": attr["unassigned_bytes"],
                    }
                except RuntimeError as exc:
                    row[target] = {"ok": False, "error": str(exc).splitlines()[0]}
            results["samples"].append(row)

        # 3. Repository examples.
        for rel in SWEEP_EXAMPLES:
            src = repo_root / rel
            if not src.is_file():
                continue
            row = {"path": rel}
            try:
                _, attr, _ = build_and_attribute(
                    slime, src, tmp_path / "examples_out" / src.stem, "web", opt="size", lib=True
                )
                row["web"] = {
                    "ok": True,
                    "raw_bytes": attr["primary_raw_bytes"],
                    "gzip_bytes": attr["compression"]["gzip_bytes"],
                    "shipped_sidecar_bytes": attr["shipped_sidecar_bytes"],
                    "shipped_total_bytes": attr["shipped_total_bytes"],
                    "unassigned_bytes": attr["unassigned_bytes"],
                }
            except RuntimeError as exc:
                row["web"] = {"ok": False, "error": str(exc).splitlines()[0]}
            results["examples"].append(row)

        # 4. Registered apps & packages.
        for name, rel, target in SWEEP_APPS:
            src = repo_root / rel
            if not src.is_file():
                results["apps"].append({"name": name, "path": rel, "target": target, "ok": False, "error": "missing"})
                continue
            try:
                _, attr, _ = build_and_attribute(
                    slime, src, tmp_path / "apps_out" / name, target, opt="size", lib=(target == "web" and name not in ("slime_asteroids",))
                )
                results["apps"].append({
                    "name": name,
                    "path": rel,
                    "target": target,
                    "ok": True,
                    "raw_bytes": attr["primary_raw_bytes"],
                    "gzip_bytes": attr["compression"]["gzip_bytes"],
                    "shipped_sidecar_bytes": attr["shipped_sidecar_bytes"],
                    "shipped_total_bytes": attr["shipped_total_bytes"],
                    "unassigned_bytes": attr["unassigned_bytes"],
                    "loader": attr["loader"],
                    "dynamic_libs": attr["dynamic_libs"],
                    "class_totals": attr["class_totals"],
                })
            except RuntimeError as exc:
                results["apps"].append({
                    "name": name,
                    "path": rel,
                    "target": target,
                    "ok": False,
                    "error": str(exc).splitlines()[0],
                })

    rendered = json.dumps(results, indent=2, sort_keys=True) + "\n"
    if args.out:
        out_path = Path(args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(rendered, encoding="utf-8")
    sys.stdout.write(rendered)
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_attr = sub.add_parser("attribute", help="Emit reproducible attribution JSON")
    p_attr.add_argument("--slime", required=True)
    p_attr.add_argument("artifact")
    p_attr.add_argument("--source")
    p_attr.add_argument("--bundle-dir")
    p_attr.add_argument("--manifest")
    p_attr.add_argument("--target", choices=("native", "web", "component"))
    p_attr.add_argument("--opt", choices=("size", "speed"))
    p_attr.add_argument("--out")
    p_attr.set_defaults(func=cmd_attribute)

    p_diff = sub.add_parser("diff", help="Emit PR size diff by ownership cause")
    p_diff.add_argument("--slime", required=True)
    p_diff.add_argument("old")
    p_diff.add_argument("new")
    p_diff.add_argument("--source")
    p_diff.add_argument("--old-source")
    p_diff.add_argument("--bundle-dir")
    p_diff.add_argument("--old-bundle-dir")
    p_diff.add_argument("--max-growth-bytes", type=int)
    p_diff.add_argument("--max-growth-pct", type=float)
    p_diff.add_argument("--json", action="store_true")
    p_diff.add_argument("--fail-on-unaccounted", action="store_true")
    p_diff.set_defaults(func=cmd_diff)

    p_trials = sub.add_parser("trials", help="Run provider, generic, and unused-asset trials")
    p_trials.add_argument("--slime", required=True)
    p_trials.add_argument("--out")
    p_trials.set_defaults(func=cmd_trials)

    p_sweep = sub.add_parser("sweep", help="Run A38 hello, 50 samples, examples, and app sweep")
    p_sweep.add_argument("--slime", required=True)
    p_sweep.add_argument("--out")
    p_sweep.set_defaults(func=cmd_sweep)

    args = parser.parse_args()
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
