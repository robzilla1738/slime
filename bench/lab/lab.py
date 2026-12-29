#!/usr/bin/env python3
"""Slime v0.1.0 H06 speed lab command line.

Examples:
  python3 -B bench/lab/lab.py build --role old --slime target/release/slime \\
      --workloads bench/lab/workloads --out /tmp/lab-old
  python3 -B bench/lab/lab.py compare --old-build /tmp/lab-old \\
      --new-build /tmp/lab-new --old-slime target/release/slime \\
      --new-slime target/release/slime --out /tmp/compare.json
  python3 -B bench/lab/lab.py prove --slime target/release/slime --out /tmp/proof
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

LAB_ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(LAB_ROOT))

from speedlab import compare as compare_mod
from speedlab import build as build_mod
from speedlab import plant as plant_mod
from speedlab import prove as prove_mod
from speedlab.manifest import load_manifest


def cmd_build(args) -> int:
    meta = build_mod.build(
        LAB_ROOT,
        role=args.role,
        slime_path=Path(args.slime),
        workloads_dir=Path(args.workloads),
        out_dir=Path(args.out),
        oracle_cache=Path(args.oracle_cache) if args.oracle_cache else None,
        overwrite=args.overwrite,
    )
    print(
        f"built {args.role} build {meta['build_id']} "
        f"({len(meta['workloads'])} workloads) in {args.out}"
    )
    return 0


def cmd_compare(args) -> int:
    manifest = load_manifest(LAB_ROOT)
    try:
        report = compare_mod.compare_builds(
            LAB_ROOT,
            manifest,
            Path(args.old_build),
            Path(args.new_build),
            Path(args.old_slime),
            Path(args.new_slime),
        )
    except (ValueError, FileNotFoundError, FileExistsError) as exc:
        print(f"speed-lab compare error: {exc}", file=sys.stderr)
        return 2
    print(compare_mod.render_summary(report))
    if args.out:
        out_path = Path(args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return 0 if report["status"] == "PASS" else 1


def cmd_plant(args) -> int:
    out = Path(args.out)
    plant_mod.copy_workloads_tree(Path(args.src_workloads), out)
    if args.kind == "slowdown":
        plant_mod.plant_slowdown(out, args.percent)
    elif args.kind == "quadratic":
        plant_mod.plant_quadratic(out)
    else:
        raise ValueError(args.kind)
    print(f"planted {args.kind} workloads in {out}")
    return 0


def cmd_prove(args) -> int:
    try:
        summary = prove_mod.prove(
            LAB_ROOT,
            slime_path=Path(args.slime),
            out_dir=Path(args.out),
            oracle_cache=Path(args.oracle_cache) if args.oracle_cache else None,
        )
    except (ValueError, FileNotFoundError, FileExistsError, RuntimeError) as exc:
        print(f"speed-lab proof error: {exc}", file=sys.stderr)
        return 2
    return 0 if summary["pass"] else 1


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    p_build = sub.add_parser("build", help="build all registered workloads for one role")
    p_build.add_argument("--role", choices=["old", "new"], required=True)
    p_build.add_argument("--slime", required=True, help="slime compiler executable")
    p_build.add_argument("--workloads", default=str(LAB_ROOT / "workloads"))
    p_build.add_argument("--out", required=True)
    p_build.add_argument("--oracle-cache")
    p_build.add_argument("--overwrite", action="store_true")
    p_build.set_defaults(func=cmd_build)

    p_cmp = sub.add_parser("compare", help="compare old and new builds with alternating trials")
    p_cmp.add_argument("--old-build", required=True)
    p_cmp.add_argument("--new-build", required=True)
    p_cmp.add_argument("--old-slime", required=True)
    p_cmp.add_argument("--new-slime", required=True)
    p_cmp.add_argument("--out", help="write full JSON report")
    p_cmp.set_defaults(func=cmd_compare)

    p_plant = sub.add_parser("plant", help="stage a workload tree with a planted control")
    p_plant.add_argument("--kind", choices=["slowdown", "quadratic"], required=True)
    p_plant.add_argument("--src-workloads", default=str(LAB_ROOT / "workloads"))
    p_plant.add_argument("--out", required=True)
    p_plant.add_argument("--percent", type=float, default=2.0)
    p_plant.set_defaults(func=cmd_plant)

    p_prove = sub.add_parser("prove", help="run 20/20 slowdown, 20/20 quadratic, 0/100 unchanged")
    p_prove.add_argument("--slime", required=True)
    p_prove.add_argument("--out", required=True)
    p_prove.add_argument("--oracle-cache")
    p_prove.set_defaults(func=cmd_prove)

    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
