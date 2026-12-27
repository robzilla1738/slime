"""Select the toolchain executable from the current Cargo build's JSON stream."""

import json
import os
from pathlib import Path
import sys


def compiler_path(messages):
    candidates = []
    manifest = Path(__file__).resolve().parents[2] / "crates/slime-cli/Cargo.toml"
    finished = False
    for line in messages:
        if finished:
            raise ValueError("unexpected output after Cargo build-finished")
        row = json.loads(line)
        if row["reason"] == "build-finished":
            if row["success"] is not True:
                raise ValueError("Cargo build failed")
            finished = True
        elif row["reason"] == "compiler-artifact" and row.get("executable"):
            target = row["target"]
            if (target["name"] == "slime" and target["kind"] == ["bin"]
                    and row["profile"]["test"] is False
                    and Path(row["manifest_path"]).resolve() == manifest):
                candidates.append(Path(row["executable"]))
    if not finished or len(candidates) != 1:
        raise ValueError("expected one slime executable from a completed Cargo build")
    path = candidates[0]
    if not path.is_absolute() or not path.is_file() or not os.access(path, os.X_OK) or "\n" in str(path):
        raise ValueError(f"invalid Cargo executable path {path!r}")
    return path


if __name__ == "__main__":
    print(compiler_path(sys.stdin))
