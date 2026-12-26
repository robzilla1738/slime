"""Balanced order, full web builds. Compare every reported file and size."""
import hashlib
import json
from pathlib import Path
import platform
import subprocess as sp
import sys
import tempfile
import time

before, journal, *candidate = map(lambda p: Path(p).resolve(), sys.argv[1:])
tools = {"before": before, "journal": journal}
orders = ["bj", "jb"] * 4
names = dict(b="before", j="journal", c="current", r="reuse")
if candidate:
    tools.update(current=candidate[0], reuse=candidate[0])
    orders = ["bjrc", "jcbr", "crjb", "rbcj"] * 2


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def emit(**record):
    print(json.dumps(record, separators=(",", ":")), flush=True)


def identity():
    return dict(harness=sha(Path(__file__)), **{k: sha(p) for k, p in tools.items()})


def run(root, label, source, target, *flags):
    print(label, file=sys.stderr, flush=True)
    reference = None
    stamps = {}

    def build(mode, index):
        nonlocal reference
        dest = root / label / mode
        args = [tools[mode], "build", source, "--lib", "--release", "--target", target,
                "--offline", "--locked", "--json", "-o", dest, *flags]
        if mode == "reuse":
            args.append("--reuse")
        start = time.perf_counter_ns()
        result = sp.check_output(args, timeout=180)
        ms = (time.perf_counter_ns() - start) / 1e6
        report = json.loads(result)
        assert report["ok"]
        paths = list(map(Path, report["artifacts"]))
        assert set(paths) == {p for p in dest.iterdir() if p.is_file()}
        files = {p.name: sha(p) for p in paths}
        report["size"]["artifact"] = Path(report["size"]["artifact"]).name
        data = dict(files=files, size=report["size"], simd128=report["simd128"],
                    optimization=report["optimization"], debug=report["debug_bytes"])
        if reference is None:
            reference = data
            emit(case=label, files=files, bytes=sum(p.stat().st_size for p in paths))
        assert reference == data, (label, mode, index)
        if mode == "reuse":
            assert report["wasm_reuse"] == ("miss" if index < 0 else "hit"), report
            now = {p: p.stat().st_mtime_ns for p in paths}
            if index >= 0:
                assert stamps == now
            stamps.update(now)
        emit(case=label, mode=mode, trial=index, ms=ms)

    for mode in tools:
        build(mode, -1)
    for index, order in enumerate(orders):
        for key in order:
            build(names[key], index)


inputs = identity()
emit(inputs=inputs, host=platform.system(), arch=platform.machine(), orders=orders)
with tempfile.TemporaryDirectory(prefix="slime-web-builds-") as tmp:
    base = Path(tmp)
    run(base, "Relay", "apps/relay/relay.slime", "web")
    run(base, "Editor", "apps/slime_editor/highlight.slime", "web")
    run(base, "Studio", "apps/slime_studio/core", "web-worklet", "--simd128", "--emit-shaders")
assert inputs == identity()
emit(complete=True, repeats=len(orders), cases=3)
