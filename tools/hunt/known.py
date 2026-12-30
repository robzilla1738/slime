"""Known-failure register and untracked-failure gate.

Every historical failed test, expected ignored test and newly observed failure
must have an entry with an owner and a test name. `match-log` refuses any
failure or ignore that is not in the register.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

from common import read_json, write_json

REGISTER = Path(__file__).with_name("known-failures.json")

FAIL_PATTERNS = (
    re.compile(r"^test (?P<name>\S+) \.\.\. FAILED$"),
    re.compile(r"^---- (?P<name>.+?) stdout ----$"),
    re.compile(r"^test (?P<name>\S+) \.\.\. ignored(?:,.*)?$"),
)


def load_register(path: Path = REGISTER) -> dict:
    data = read_json(path)
    verify_register(data)
    return data


def verify_register(data: dict) -> None:
    if data.get("schema") != 1:
        raise ValueError("known-failures register schema must be 1")
    seen = set()
    for section in ("failures", "expected_skips"):
        entries = data.get(section)
        if not isinstance(entries, list):
            raise ValueError(f"{section} must be a list")
        for entry in entries:
            for field in ("id", "test", "owner", "reason", "source"):
                if not isinstance(entry.get(field), str) or not entry[field].strip():
                    raise ValueError(f"{section} entry missing {field}: {entry}")
            if entry["id"] in seen:
                raise ValueError(f"duplicate known-failure id {entry['id']}")
            seen.add(entry["id"])


def parse_log(text: str) -> tuple[list[str], list[str]]:
    failed, ignored = [], []
    for line in text.splitlines():
        match = FAIL_PATTERNS[0].match(line) or FAIL_PATTERNS[1].match(line)
        if match:
            failed.append(match.group("name"))
            continue
        match = FAIL_PATTERNS[2].match(line)
        if match:
            ignored.append(match.group("name"))
    return sorted(set(failed)), sorted(set(ignored))


def match_log(text: str, register: dict) -> dict:
    failed, ignored = parse_log(text)
    failures = {entry["test"]: entry for entry in register["failures"]}
    skips = {entry["test"]: entry for entry in register["expected_skips"]}
    untracked_failures = [name for name in failed if name not in failures]
    unreported_ignores = [name for name in ignored if name not in skips]
    return {
        "failed": [{"test": name, "owner": failures[name]["owner"],
                    "status": failures[name]["status"], "reason": failures[name]["reason"]}
                   for name in failed if name in failures],
        "untracked_failures": untracked_failures,
        "ignored": [{"test": name, "reason": skips[name]["reason"]}
                    for name in ignored if name in skips],
        "unreported_ignores": unreported_ignores,
        "ok": not untracked_failures and not unreported_ignores,
    }


def add_failure(register: dict, *, test: str, owner: str, reason: str, source: str,
                status: str = "open", test_file: str) -> dict:
    if not all(part.strip() for part in (test, owner, reason, source, test_file)):
        raise ValueError("a new failure needs a test, owner, reason, source and test file")
    verify_register(register)
    if any(entry["test"] == test for entry in register["failures"]):
        raise ValueError(f"failure {test!r} is already tracked")
    entry = {
        "id": f"F-{len(register['failures']) + 1:03d}",
        "test": test,
        "owner": owner,
        "status": status,
        "reason": reason,
        "source": source,
        "test_file": test_file,
        "found": "2026-12-29",
    }
    register["failures"].append(entry)
    verify_register(register)
    return entry


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    sub.add_parser("verify")

    match = sub.add_parser("match-log")
    match.add_argument("--log", required=True)
    match.add_argument("--json-out")

    add = sub.add_parser("add-failure")
    add.add_argument("--test", required=True)
    add.add_argument("--owner", required=True)
    add.add_argument("--reason", required=True)
    add.add_argument("--source", required=True)
    add.add_argument("--test-file", required=True)
    add.add_argument("--status", default="open", choices=["open", "repaired", "fixture"])

    args = parser.parse_args(argv)
    register = load_register()
    if args.command == "verify":
        print(f"known-failures ok: {len(register['failures'])} failures, "
              f"{len(register['expected_skips'])} expected skips")
        return 0
    if args.command == "match-log":
        result = match_log(Path(args.log).read_text(encoding="utf-8", errors="replace"), register)
        if args.json_out:
            write_json(args.json_out, result)
        print(f"known failures matched={len(result['failed'])} "
              f"untracked={len(result['untracked_failures'])} "
              f"ignored={len(result['ignored'])} unreported_ignores={len(result['unreported_ignores'])}")
        for name in result["untracked_failures"]:
            print(f"UNTRACKED FAILURE: {name}", file=sys.stderr)
        for name in result["unreported_ignores"]:
            print(f"UNREPORTED IGNORE: {name}", file=sys.stderr)
        return 0 if result["ok"] else 2

    entry = add_failure(register, test=args.test, owner=args.owner, reason=args.reason,
                        source=args.source, test_file=args.test_file, status=args.status)
    write_json(REGISTER, register)
    print(f"tracked {entry['id']} {entry['test']} owner={entry['owner']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
