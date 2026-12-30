#!/usr/bin/env python3
"""Filed failing regression for H07 (owner) found by H15 on 2026-12-29.

Run against the pinned v0.1.0/next checkout:

    H15_NEXT_REPO=/path/to/next python3 -B tools/hunt/tests/filed/H07_refusal_borrow_parent_contract.py

On next at c009ebe9 the H04 table cell and the compiler report E0404 for
feature.refusal_borrow_parent while H07 features.rs still asserts E0409, so
`slime-fuzz features --table conformance/table.toml` exits 2 after 70/70
coverage. This check passes once the table and H07 metadata agree.
"""

from __future__ import annotations

import os
import re
import sys
from pathlib import Path


def main() -> int:
    repo = Path(os.environ.get("H15_NEXT_REPO", "")).resolve()
    if not os.environ.get("H15_NEXT_REPO") or not repo.is_dir():
        print("set H15_NEXT_REPO to the v0.1.0/next checkout", file=sys.stderr)
        return 2
    table = (repo / "conformance/table.toml").read_text(encoding="utf-8")
    block = None
    for candidate in re.split(r"\[\[rows\]\]", table)[1:]:
        if re.search(r'^id = "feature\.refusal_borrow_parent"$', candidate, re.M):
            block = candidate
            break
    if block is None:
        print("feature.refusal_borrow_parent row missing from H04 table", file=sys.stderr)
        return 1
    vm = re.search(r"\[rows\.cells\.vm\](.*?)(?=\n\[|\Z)", block, re.S)
    status = re.search(r'status = "refused:([^"]+)"', vm.group(1)) if vm else None
    features = (repo / "crates/slime-fuzz/src/features.rs").read_text(encoding="utf-8")
    row = re.search(r'key: "feature\.refusal_borrow_parent".*?refusal_code: Some\("([^"]+)"\)',
                    features, re.S)
    if not status or not row:
        print("cannot read table status or H07 refusal_code", file=sys.stderr)
        return 1
    if status.group(1) != row.group(1):
        print(f"FAIL H04 table expects refused:{status.group(1)} but H07 features.rs expects "
              f"refused:{row.group(1)}", file=sys.stderr)
        return 1
    print(f"PASS H04 table and H07 features.rs agree on refused:{status.group(1)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
