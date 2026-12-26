"""Alternate fresh compiler processes and measure peak RSS on F100 or a real project."""
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time


def measure(binary, project, package, packages):
    # Have a small native parent collect its own child's high-water mark.
    # On Linux spawning the compiler from Python can carry the driver's RSS
    # into ru_maxrss and mask the entire peak of a small package.
    mac = sys.platform == "darwin"
    flags = ["-l"] if mac else ["-f", "%M"]
    start = time.monotonic_ns()
    run = subprocess.run(["/usr/bin/time", *flags, binary, "check", project, "--json"],
                         capture_output=True, text=True, check=True)
    elapsed = (time.monotonic_ns() - start) / 1e6
    if json.loads(run.stdout) != {"ok": True, "package": package, "packages": packages}:
        raise RuntimeError(run.stdout)
    if mac:
        match = re.search(r"(\d+)\s+maximum resident set size", run.stderr)
        if not match:
            raise RuntimeError(run.stderr)
        peak = int(match[1]) / 1024
    else:
        peak = int(run.stderr.strip())
    if peak <= 0:
        raise RuntimeError("missing peak RSS")
    return {"elapsedMs": elapsed, "peakKiB": peak}


def snapshot(workload):
    root = Path(__file__).resolve().parents[2]
    project = tempfile.mkdtemp(prefix="slime-check-footprint-")
    if workload != "f100":
        folder, package, packages = {
            "studio": ("slime_studio/core", "slime_studio_core", 1),
            "shop": ("slime_shop", "slime_shop", 3),
        }[workload]
        source = root / "apps" / folder
        hashes = {}
        for pattern in ("slime.toml", "*.slime"):
            for path in sorted(source.rglob(pattern)):
                rel = path.relative_to(source)
                output = Path(project) / rel
                output.parent.mkdir(parents=True, exist_ok=True)
                data = path.read_bytes()
                output.write_bytes(data)
                hashes[str(rel)] = hashlib.sha256(data).hexdigest()
        revision = hashlib.sha256(json.dumps(hashes, sort_keys=True).encode()).hexdigest()
        return project, revision, package, packages

    revision = subprocess.check_output(["node", "--input-type=module", "-e", """
        import { trace } from "./f100/trace.mjs";
        import { materialize } from "./f100/fixture.mjs";
        const {files, id} = trace(1000).next().value;
        materialize(process.argv[1], files);
        console.log(id);
    """, project], cwd=Path(__file__).resolve().parent, text=True).strip()
    pinned = json.loads((root / "bench/v06/f100/pins.json").read_text())
    if revision != pinned["full"]["revisions"]["baseline"]:
        raise ValueError("F100 baseline changed")
    return project, revision, "freight", 20


def main(before, after, workload="f100"):
    if sys.platform not in ("darwin", "linux"):
        raise RuntimeError("requires macOS or GNU time on Linux")
    binaries = [Path(p).resolve(strict=True) for p in (before, after)]
    hashes = [hashlib.sha256(p.read_bytes()).hexdigest() for p in binaries]
    if hashes[0] == hashes[1]:
        raise ValueError("expected different builds")
    project, revision, package, packages = snapshot(workload)
    pairs = 6 if workload == "f100" else 20
    for pair in range(pairs):
        for i in ([1, 0] if pair % 2 else [0, 1]):
            trial = measure(binaries[i], project, package, packages)
            print(json.dumps(dict(pair=pair, compiler=hashes[i], id=revision, **trial)), flush=True)


if __name__ == "__main__":
    main(*sys.argv[1:])
