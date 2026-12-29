"""Count the actual Shop units and test reuse after one invalid entry."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import zlib

sys.path.insert(0, str(Path.cwd() / "tools"))
from ci_perf_guard import cache_ledger


def probe(cli, work):
    cache = work / "cache"
    target = Path("apps/slime_shop/server/main.slime")

    def build(label):
        result = subprocess.run(
            [cli, "build", target, "--target", "native", "--release", "--json", "--out", work / label],
            capture_output=True, env=dict(os.environ, SLIME_CACHE_DIR=str(cache)),
            timeout=180, check=True,
        )
        info = json.loads(result.stdout)

        size = sum(p.stat().st_size for p in cache.rglob("*") if p.is_file())
        ledger = cache_ledger(cache)
        assert sum(ledger["bytes_by_dependency_group"].values()) == size
        assert sum(slot["bytes"] for slot in ledger["slots"]) == size
        measured = (info["codegen_units"], info["reused_units"])
        print(label, measured, size, ledger["bytes_by_dependency_group"], flush=True)
        return measured

    units, reused = build("cold")
    assert units and units > 1 and reused == 0
    paths = sorted(cache.glob("llvm-units-v2/*/unit*"))
    assert len(paths) == units
    original = {path: path.read_bytes() for path in paths}
    data = [zlib.decompress(value[36:]) for value in original.values()]
    assert all(value.startswith(b"SLZ1") for value in original.values())
    assert sum(map(len, data)) > sum(map(len, original.values()))
    assert build("warm") == (units, units)
    assert all(p.read_bytes() == value for p, value in original.items())
    # Only damage a reviewer-created, isolated cache slot. A decoder must
    # consume the complete entry even if its object contents are intact.
    paths[-1].write_bytes(original[paths[-1]] + b"!")
    assert build("restored") == (units, units - 1)
    assert all(p.read_bytes() == value for p, value in original.items())
    assert build("again") == (units, units)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="r18-shop-") as directory:
        probe(Path(sys.argv[1]).resolve(), Path(directory))
