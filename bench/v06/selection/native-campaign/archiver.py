"""Compare two LLVM-aware compilers with identical hit and miss expectations."""
import json
from pathlib import Path
import platform
import statistics
import sys
import tempfile

from latency import digest, sequence, STAGES


def measure(before, after):
    binaries = {"serial": Path(before).resolve(), "overlap": Path(after).resolve()}

    def inputs():
        return {name: digest(path) for name, path in binaries.items()}

    ids = inputs()
    assert ids["serial"] != ids["overlap"]
    trials = []
    for index in range(30):
        root = Path(tempfile.mkdtemp(prefix="slime-ar-")).resolve()
        results = {}
        for name in (reversed(binaries) if index % 2 else binaries):
            directory = root / name
            directory.mkdir()
            results[name] = sequence(directory, binaries[name], "current")
        trials.append(results)
    assert inputs() == ids
    return dict(compilers=ids, host=platform.system(), arch=platform.machine(), trials=trials,
                driver=digest(Path(__file__)), fixture=digest(Path(__file__).with_name("latency.py")))


def verify(data):
    assert data["driver"] == digest(Path(__file__))
    assert data["fixture"] == digest(Path(__file__).with_name("latency.py"))
    assert len(data["trials"]) == 30
    for i, trial in enumerate(data["trials"]):
        assert list(trial) == (["overlap", "serial"] if i % 2 else ["serial", "overlap"])
        for stage in STAGES:
            basis = {"relocation": "llvm", "repeat": "mir"}.get(stage)
            for run in trial.values():
                row = run[stage]
                assert row["basis"] == basis and row["reuse"] == ("hit" if basis else "miss")
                assert row["ns"] > 0 and len(row["files"]) == 5
                assert row["files"] == trial["serial"][stage]["files"]
                if basis:
                    assert row["files"] == run["initial"]["files"]
                elif stage == "asset":
                    assert row["files"][1] != run["initial"]["files"][1]


def report(data):
    for stage in STAGES:
        def times(name):
            return [trial[name][stage]["ns"] / 1e6 for trial in data["trials"]]
        serial, overlap = times("serial"), times("overlap")
        deltas = [b - a for a, b in zip(serial, overlap)]
        print(stage, *[round(statistics.median(v), 2) for v in (serial, overlap, deltas)],
              sum(t < 0 for t in deltas), "/ 30")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Assertions must be enabled")
    if sys.argv[1] == "--report":
        saved = json.loads(Path(sys.argv[2]).read_text())
        verify(saved)
        report(saved)
    else:
        result = measure(*sys.argv[1:])
        verify(result)
        print(json.dumps(result))
