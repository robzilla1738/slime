#!/usr/bin/env python3
"""Verify that exam/v010 has not changed since its hash freeze."""
from __future__ import annotations

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import freeze_lib


def main() -> int:
    ok, errs = freeze_lib.verify(freeze_lib.ROOT)
    if ok:
        m = __import__("json").loads((freeze_lib.ROOT / freeze_lib.MANIFEST_NAME).read_text(encoding="utf-8"))
        print(f"FROZEN OK root_sha256={m['root_sha256']} files={m['file_count']}")
        return 0
    for err in errs:
        print(f"FAIL: {err}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
