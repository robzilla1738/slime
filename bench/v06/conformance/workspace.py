"""Retain a reviewable test inventory without temporary paths or fixture output."""
import hashlib
import re
import sys
from pathlib import Path


def inventory(raw):
    suites = []
    current = None
    for line in raw.decode().splitlines():
        start = re.fullmatch(r" +Running (.+) \(target/(debug|release)/build/([^/]+)/.*\)", line)
        doc = re.fullmatch(r" +Doc-tests (\S+)", line)
        if start or doc:
            if current is not None:
                raise ValueError(f"Missing summary for {current}")
            current = (f"{start[3]} / {start[1]}" if start else f"Doc-tests {doc[1]}")
            cases = []
            continue
        case = re.fullmatch(r"test (.+) \.\.\. (ok|ignored(?:, .*)?)", line)
        if case and current:
            cases.append((case[1], case[2]))
        if not line.startswith("test result: ok. "):
            continue
        status = re.fullmatch(
            r"test result: ok\. (\d+) passed; 0 failed; (\d+) ignored; 0 measured; (\d+) filtered out; .*",
            line,
        )
        if not status or not current:
            raise ValueError(line)
        passed, ignored, filtered = map(int, status.groups())
        if len(cases) != passed + ignored or sum(v == "ok" for _, v in cases) != passed:
            raise ValueError(f"Case list differs from Cargo summary for {current}")
        suites.append((current, passed, ignored, filtered, sorted(cases)))
        current = None
    if current or not suites:
        raise ValueError("Incomplete workspace log")
    return suites


def main(log, exit_status):
    if Path(exit_status).read_text().strip() != "0":
        raise ValueError("Cargo exited unsuccessfully")
    raw = Path(log).read_bytes()
    rows = inventory(raw)
    print("Cargo log SHA-256", hashlib.sha256(raw).hexdigest())
    for i, name in enumerate(("passed", "ignored", "filtered"), 1):
        print(name, sum(row[i] for row in rows))
    for target, _, _, filtered, cases in rows:
        if not cases and not filtered:
            continue
        print(f"\n{target}")
        if filtered:
            print("  filtered", filtered)
        for case, status in cases:
            print(" ", case, status)


if __name__ == "__main__":
    main(*sys.argv[1:])
