#!/usr/bin/env python3
"""Create the content hash freeze manifest for exam/v010."""
from __future__ import annotations

import datetime as _dt
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import freeze_lib
import challenge_data


def main() -> int:
    root = freeze_lib.ROOT
    bundle = freeze_lib.challenge_dir()
    commitment = freeze_lib.challenge_manifest(bundle)
    independent = json.loads((bundle / "cases.json").read_text(encoding="utf-8"))
    if independent != challenge_data.corpus(bundle):
        raise ValueError("Sealed corpus differs from its independent generators")
    (root / "CHALLENGE.json").write_text(
        json.dumps(commitment, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    tasks = sorted((root / "tasks").glob("*.json"))
    hidden = sorted((root / "hidden").glob("*.json"))
    refs = sorted(p for p in (root / "reference").iterdir() if p.is_dir())
    extra = {
        "exam": "slime-v0.1.0-final-exam",
        "frozen_utc": _dt.datetime.now(_dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "counts": {
            "tasks": len(tasks),
            "hidden_sets": len(hidden),
            "independent_sets": len(independent),
            "independent_cases": sum(map(len, independent.values())),
            "reference_answers": len(refs),
        },
    }
    manifest = freeze_lib.build_manifest(root, extra)
    (root / freeze_lib.MANIFEST_NAME).write_text(
        json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    print(f"wrote {freeze_lib.MANIFEST_NAME} root_sha256={manifest['root_sha256']} files={manifest['file_count']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
