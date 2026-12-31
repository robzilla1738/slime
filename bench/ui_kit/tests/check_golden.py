#!/usr/bin/env python3
"""Compare captured PNG screenshots against golden baselines using PIL."""
import hashlib
import json
import sys
from pathlib import Path
from PIL import Image, ImageChops

def sha256_file(p: Path) -> str:
    return hashlib.sha256(p.read_bytes()).hexdigest()

def main() -> int:
    if len(sys.argv) != 3:
        print("Usage: check_golden.py <golden-dir> <actual-dir>", file=sys.stderr)
        return 2
    golden_dir = Path(sys.argv[1])
    actual_dir = Path(sys.argv[2])
    expected = sorted(golden_dir.glob("*.png"))
    if not expected:
        print(f"No golden PNGs found in {golden_dir}", file=sys.stderr)
        return 1

    manifest = {}
    failed = False
    for g in expected:
        a = actual_dir / g.name
        if not a.exists():
            print(f"MISSING: {a.name}", file=sys.stderr)
            failed = True
            continue
        ig = Image.open(g).convert("RGBA")
        ia = Image.open(a).convert("RGBA")
        if ig.size != ia.size:
            print(f"SIZE MISMATCH {g.name}: golden={ig.size} actual={ia.size}", file=sys.stderr)
            failed = True
            continue
        diff = ImageChops.difference(ig, ia)
        bbox = diff.getbbox()
        changed_px = 0
        if bbox is not None:
            px = list(diff.getdata())
            changed_px = sum(1 for r, gr, bl, al in px if max(r, gr, bl, al) > 2)
        total_px = ig.size[0] * ig.size[1]
        ratio = changed_px / max(1, total_px)
        manifest[g.name] = {
            "size": list(ig.size),
            "bytes": g.stat().st_size,
            "sha256": sha256_file(g),
            "changed_px": changed_px,
            "diff_ratio": round(ratio, 6),
        }
        if ratio > 0.005:
            print(f"PIXEL DRIFT {g.name}: {changed_px}/{total_px} ({ratio:.4%})", file=sys.stderr)
            failed = True
        else:
            print(f"OK {g.name}: {ig.size[0]}x{ig.size[1]} changed={changed_px} ({ratio:.4%})")

    (golden_dir / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    return 1 if failed else 0

if __name__ == "__main__":
    raise SystemExit(main())
