"""Pool raw samples from comparable runs and print median times in milliseconds."""
import json
from pathlib import Path
from statistics import median
import sys


def summarize(paths: list[Path]) -> None:
    runs = [json.loads(path.read_text()) for path in paths]
    first = runs[0]
    for run in runs[1:]:
        if run["cases"].keys() != first["cases"].keys():
            raise ValueError("different workloads")
        for key in ("cpu", "platform", "input", "binaries", "versions"):
            if run[key] != first[key]:
                raise ValueError(f"different {key}")

    print("| Query | Slimecsv | DuckDB | Polars via Python | Polars after import | xsv | CLI wins |")
    print("| --- | ---: | ---: | ---: | ---: | ---: | ---: |")
    for name, case in first["cases"].items():
        samples = []
        for run in runs:
            trial = run["cases"][name]
            if trial["commands"] != case["commands"] or trial["core"] != case["core"]:
                raise ValueError(f"different commands or CPU affinity for {name}")
            if len(trial["rounds_ns"]) != run["runs"]:
                raise ValueError(f"incomplete run for {name}")
            samples.extend(trial["rounds_ns"])
        wins = sum(s["slimecsv"] < min(s[t] for t in case["commands"] if t != "slimecsv")
                   for s in samples)
        cells = [name]
        for tool in ("slimecsv", "duckdb", "polars", "polars_after_import", "xsv"):
            if tool not in samples[0]:
                cells.append("—")
            else:
                cells.append(f"{median(s[tool] for s in samples) / 1e6:.2f}")
        cells.append(f"{wins}/{len(samples)}")
        print("| " + " | ".join(cells) + " |")


if __name__ == "__main__":
    if len(sys.argv) < 2:
        raise SystemExit("usage: summarize.py RESULT.json [RESULT.json ...]")
    summarize([Path(arg) for arg in sys.argv[1:]])
