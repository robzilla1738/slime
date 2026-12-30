#!/usr/bin/env python3
"""Build the registered web fixtures and enforce the A15 artifact limits."""
from __future__ import annotations

import argparse
import gzip
import hashlib
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[2]
WORKLOADS = {
    "parser": ("packages/lens_core/src/lib.slime", ["--lib", "--locked", "--offline"]),
    "compute": ("bench/v03/slime/w2_stable_filter.slime", ["--lib"]),
    "dsp": ("apps/slime_synth/main.slime", ["--lib"]),
    "showcase": ("apps/slime_asteroids/main.slime", ["--bundle-html"]),
    "policy": ("packages/order_policy", ["--lib", "--locked", "--offline"]),
}
LIMITS = {"parser": 35000, "compute": 35000, "dsp": 35000, "showcase": 1000000, "policy": 1024}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--slime", default="target/debug/slime")
    parser.add_argument("--out", type=pathlib.Path)
    args = parser.parse_args()
    slime = (ROOT / args.slime).resolve() if not pathlib.Path(args.slime).is_absolute() else pathlib.Path(args.slime)
    own_tmp = args.out is None
    outroot = pathlib.Path(tempfile.mkdtemp(prefix="slime-a15-")) if own_tmp else args.out
    outroot.mkdir(parents=True, exist_ok=True)
    failures: list[str] = []
    rows = []
    try:
        for name, (source, extra) in WORKLOADS.items():
            out = outroot / name
            if out.exists():
                shutil.rmtree(out)
            out.mkdir(parents=True)
            cmd = [str(slime), "build", source, *extra, "--release", "--opt", "size",
                   "--target", "web", "--out", str(out), "--json"]
            proc = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True, timeout=240)
            if proc.returncode != 0:
                failures.append(f"{name}: build failed: {proc.stderr[-500:]}")
                continue
            build = json.loads(proc.stdout)
            primary = pathlib.Path(build["size"]["artifact"])
            raw = primary.stat().st_size
            digest = hashlib.sha256(primary.read_bytes()).hexdigest()
            why_proc = subprocess.run(
                [str(slime), "size", str(primary), "--why", "--source", str(ROOT / source),
                 "--target", "web", "--json"],
                cwd=ROOT, capture_output=True, text=True, timeout=60,
            )
            unassigned = None
            if why_proc.returncode == 0:
                unassigned = json.loads(why_proc.stdout).get("unassigned_bytes")
            if raw >= LIMITS[name]:
                failures.append(f"{name}: {raw} is not below {LIMITS[name]} raw bytes")
            if unassigned != 0:
                failures.append(f"{name}: unassigned bytes = {unassigned} (must be 0)")
            row = {"fixture": name, "raw": raw, "sha256": digest, "unassigned": unassigned}
            if name == "showcase":
                html = out / "main.html"
                if not html.is_file():
                    failures.append("showcase: missing bundled main.html")
                else:
                    html_raw = html.stat().st_size
                    row["html_raw"] = html_raw
                    if html_raw >= LIMITS[name]:
                        failures.append(f"showcase HTML: {html_raw} is not below {LIMITS[name]} raw bytes")
            if name == "parser":
                ship = [p for p in map(pathlib.Path, build.get("artifacts", []))
                        if p.is_file() and p.parent == out
                        and p.name.endswith((".wasm", ".mjs", ".d.ts", ".d.mts"))]
                gz = sum(len(gzip.compress(p.read_bytes(), 9)) for p in ship)
                row["ts_wasm_gzip"] = gz
                if gz >= 50000:
                    failures.append(f"parser TS+Wasm gzip {gz} not < 50000")
            rows.append(row)
            print(f"{name}: raw={raw} unassigned={unassigned} sha256={digest}")
            if name == "showcase":
                print(f"showcase HTML raw: {row.get('html_raw')}")
            if name == "parser":
                print(f"parser TS+Wasm gzip: {row['ts_wasm_gzip']}")
        print(json.dumps({"rows": rows, "limits": LIMITS}, indent=2))
    finally:
        if own_tmp:
            shutil.rmtree(outroot, ignore_errors=True)
    if failures:
        for failure in failures:
            print("FAIL:", failure, file=sys.stderr)
        return 1
    print("A15 fixture limits passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
