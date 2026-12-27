"""Check relocation and rejected evidence on a disposable copy of a complete run."""
from argparse import ArgumentParser
import json
from pathlib import Path
import shutil
import tempfile

from dispatch import audit


def expect_rejection(folder, slime, field):
    try:
        audit(folder, slime)
    except ValueError as error:
        if str(error) != f"wrong or missing Dispatch {field}":
            raise
    else:
        raise AssertionError(f"accepted stale {field}")


def check(source, slime):
    with tempfile.TemporaryDirectory(dir=source.parent) as temp:
        copy = shutil.copytree(source, Path(temp) / "relocated")
        audit(copy, slime)
        path = copy / "results.json"
        original = path.read_bytes()
        report = json.loads(original)
        for field in ("scope", "platform", "commands", "versions", "sha256"):
            missing = report.copy()
            del missing[field]
            path.write_text(json.dumps(missing))
            expect_rejection(copy, slime, field)
        for field, changed in (
            ("scope", "speed comparison"),
            ("platform", "different host"),
            ("commands", report["commands"][:-1]),
            ("versions", report["versions"][::-1]),
        ):
            path.write_text(json.dumps(report | {field: changed}))
            expect_rejection(copy, slime, field)
        path.write_bytes(original)
        for name in ("rust.o", "libdispatch_score.a"):
            member = copy / name
            cached = member.read_bytes()
            member.write_bytes(cached + b"changed")
            expect_rejection(copy, slime, "sha256")
            member.write_bytes(cached)
    print("Relocated evidence passed. Rejected 9 missing or changed metadata fields and 2 changed link inputs.")


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    check(args.out.resolve(), args.slime.resolve())
