"""Measure paired CLI calls. Run with JOURNAL_COMPILER CURRENT_COMPILER [BLOCKS]."""
import hashlib
import itertools
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import tempfile
import time

SOURCE = """fn first<T: Ord>(x: T, y: T) -> T { if x < y { x } else { y } }
pub fn value() -> i32 {
    let data = embed("asset.bin")
    first(data[0usize].to_i32(), 100i32)
}
"""
FILES = ("engine.h", "libengine.a", "libengine.o", "engine.ll", "engine.slime-native.json")
STAGES = ("initial", "relocation", "repeat", "asset")
MODES = ("fresh", "journal", "current")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def sequence(root, compiler, mode):
    out = root / mode
    env = dict(os.environ, SLIME_CACHE_DIR=str(root / (mode + "-cache")))
    command = [compiler, "build", "engine.slime", "--lib", "--target", "c",
               "--offline", "--release", "--emit-llvm", "--json", "-o", out]
    if mode != "fresh":
        command.append("--reuse")
    rows = {}
    for stage in STAGES:
        if stage == "initial":
            (root / "engine.slime").write_text(SOURCE)
        elif stage == "relocation":
            (root / "engine.slime").write_text("// shifted\n" + SOURCE)
        if stage in ("initial", "asset"):
            (root / "asset.bin").write_bytes(b"B" if stage == "asset" else b"A")
        for name in ("asset.bin", "engine.slime"):
            os.utime(root / name, (1700000000, 1700000000))
        start = time.monotonic_ns()
        result = subprocess.run(command, cwd=root, env=env, stdout=subprocess.PIPE,
                                timeout=60, check=True)
        duration = time.monotonic_ns() - start
        info = json.loads(result.stdout)
        hit = mode != "fresh" and (stage == "repeat" or
                                   (stage == "relocation" and mode == "current"))
        if mode == "fresh":
            assert "native_reuse" not in info
        else:
            assert info["native_reuse"] == ("hit" if hit else "miss")
        if mode == "current" and hit:
            assert info["native_reuse_basis"] == ("llvm" if stage == "relocation" else "mir")
        files = [digest(out / name) for name in FILES]
        rows[stage] = {"ns": duration, "files": files, "reuse": info.get("native_reuse"),
                       "basis": info.get("native_reuse_basis")}
        if stage in ("relocation", "repeat"):
            assert files == rows["initial"]["files"]
        if stage == "asset":
            assert files[1] != rows["initial"]["files"][1]
    return rows


def measure(journal, current, blocks=5):
    assert __debug__ and int(blocks) > 0
    compilers = dict(fresh=Path(current).resolve(), journal=Path(journal).resolve(),
                     current=Path(current).resolve())

    def identity():
        return {mode: digest(path) for mode, path in compilers.items()}

    before = identity()
    assert before["journal"] != before["current"]
    runs = []
    for _ in range(int(blocks)):
        for order in itertools.permutations(MODES):
            root = Path(tempfile.mkdtemp(prefix="slime-paired-")).resolve()
            run = {mode: sequence(root, compilers[mode], mode) for mode in order}
            for stage in STAGES:
                assert all(run[m][stage]["files"] == run["fresh"][stage]["files"] for m in MODES)
            runs.append(run)
    assert identity() == before
    cpu = platform.processor()
    if platform.system() == "Darwin":
        cpu = subprocess.check_output(["sysctl", "-n", "machdep.cpu.brand_string"], text=True).strip()
    print(json.dumps(dict(driver=digest(Path(__file__)), host=platform.system(), cpu=cpu,
                          clang=subprocess.check_output(["clang", "--version"], text=True).splitlines()[0],
                          arch=platform.machine(), compilers=before, runs=runs)))


def report(path):
    data = json.loads(Path(path).read_text())
    assert data["driver"] == digest(Path(__file__))
    runs = data["runs"]
    orders = list(itertools.permutations(MODES))
    assert runs and [tuple(run) for run in runs] == orders * (len(runs) // len(orders))
    assert data["compilers"]["current"] == data["compilers"]["fresh"] != data["compilers"]["journal"]
    for stage in STAGES:
        times = {mode: [row[mode][stage]["ns"] for row in runs] for mode in MODES}
        for run in runs:
            expected = run["fresh"][stage]["files"]
            assert len(expected) == len(FILES)
            assert all(run[m][stage]["files"] == expected and run[m][stage]["ns"] > 0 for m in MODES)
            assert run["fresh"][stage]["reuse"] is None
            assert run["journal"][stage]["reuse"] == ("hit" if stage == "repeat" else "miss")
            basis = {"relocation": "llvm", "repeat": "mir"}.get(stage)
            assert run["current"][stage]["basis"] == basis
            assert run["current"][stage]["reuse"] == ("hit" if basis else "miss")
            if stage in ("repeat", "relocation"):
                assert expected == run["fresh"]["initial"]["files"]
            if stage == "asset":
                assert expected[1] != run["fresh"]["initial"]["files"][1]
        medians = {m: round(statistics.median(t) / 1e6, 2) for m, t in times.items()}
        wins = sum(a < b for a, b in zip(times["current"], times["journal"]))
        delta = statistics.median(a - b for a, b in zip(times["current"], times["journal"]))
        print(stage, medians, "current faster than journal", wins, "/", len(runs),
              "median paired change (ms)", round(delta / 1e6, 2))


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Assertions must be enabled")
    if sys.argv[1] == "--report":
        report(sys.argv[2])
    else:
        measure(*sys.argv[1:])
