#!/usr/bin/env python3
"""Record CLI binary size and alternating check latency for H13.

Usage: python3 perf_check.py <base-slime> <new-slime>
"""
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    base = Path(sys.argv[1]).resolve()
    new = Path(sys.argv[2]).resolve()
    root = Path(__file__).resolve().parents[5]
    hello_dir = tempfile.mkdtemp(prefix="h13-perf-")
    hello = Path(hello_dir) / "hello.slime"
    hello.write_text("pub fn main() -> i32 { 0 }\n")

    targets = [
        ("hello", hello),
        ("dispatch", root / "apps/dispatch/server/dispatch.slime"),
        ("shop", root / "apps/slime_shop/server/main.slime"),
        ("order_service", root / "apps/order_service/slime_native/src/main.slime"),
    ]
    for name, target in targets:
        times = {"base": [], "new": []}
        for _ in range(9):
            for label, binary in (("base", base), ("new", new)):
                start = time.perf_counter()
                result = subprocess.run(
                    [str(binary), "check", str(target)],
                    capture_output=True,
                    check=False,
                )
                elapsed = (time.perf_counter() - start) * 1000.0
                if result.returncode != 0:
                    raise SystemExit(
                        f"check failed for {name} ({label}): {result.stderr.decode()}"
                    )
                times[label].append(elapsed)
        base_min = min(times["base"])
        new_min = min(times["new"])
        print(
            f"{name}: check_min_ms base={base_min:.2f} new={new_min:.2f} "
            f"delta={(new_min - base_min) / base_min * 100:+.2f}% "
            f"median_ms base={statistics.median(times['base']):.2f} "
            f"new={statistics.median(times['new']):.2f}"
        )
    base_size = base.stat().st_size
    new_size = new.stat().st_size
    print(
        f"binary_bytes: base={base_size} new={new_size} "
        f"delta={new_size - base_size} ({(new_size - base_size) / base_size * 100:+.4f}%)"
    )
    shutil.rmtree(hello_dir, ignore_errors=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
