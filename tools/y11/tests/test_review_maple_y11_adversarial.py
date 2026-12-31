"""Blind adversarial review tests for Order Y11 (`helium-maple`).

Written before inspecting `tools/y11/verify_y11.py`.
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
CHECK_RULE = ROOT / "tools" / "y11" / "sample_ext" / "custom_diag" / "check_rule.py"
FACTS_JSON = ROOT / "docs" / "spec" / "generated" / "facts.json"
Y11_DOCS = [
    "docs/contributing/README.md",
    "docs/contributing/architecture.md",
    "docs/contributing/governance.md",
    "docs/contributing/outside-contributor-protocol.md",
    "docs/rfcs/TEMPLATE.md",
    "docs/rfcs/0001-extension-model.md",
]


def run_rule(path: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-B", str(CHECK_RULE), str(path)],
        capture_output=True,
        text=True,
        check=False,
    )


class TestY11ReviewMapleAdversarial(unittest.TestCase):
    def test_check_rule_strings_comments_and_real_violations(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tdp = Path(td)

            # Control: real unsafe on line 2 and TODO( on line 3.
            bad = tdp / "bad.slime"
            bad.write_text(
                "pub fn f() -> i32 {\n"
                "    unsafe { return 0i32 }\n"
                "    // fine comment unsafe\n"
                '    let s = "literal unsafe and TODO(x)"\n'
                "    TODO(fix)\n"
                "}\n",
                encoding="utf-8",
            )
            r = run_rule(bad)
            self.assertEqual(r.returncode, 1)
            diags = json.loads(r.stdout)["diagnostics"]
            hits = [(d["code"], d["line"]) for d in diags]
            self.assertEqual(hits, [("Y11_NO_UNSAFE", 2), ("Y11_NO_TODO_MARKER", 5)])

            # Block comment containing `unsafe` must NOT trigger false positive.
            blk = tdp / "block_comment.slime"
            blk.write_text(
                "/*\n"
                " * documented example: unsafe { x }\n"
                " */\n"
                "pub fn clean() -> i32 { return 1i32 }\n",
                encoding="utf-8",
            )
            rb = run_rule(blk)
            self.assertEqual(
                rb.returncode,
                0,
                f"block comment falsely flagged: stdout={rb.stdout} stderr={rb.stderr}",
            )

            # Missing file must fail closed cleanly (non-zero, no Python traceback).
            rm = run_rule(tdp / "does_not_exist.slime")
            self.assertNotEqual(rm.returncode, 0)
            self.assertNotIn("Traceback (most recent call last)", rm.stderr)

    def test_docs_no_host_paths_and_cli_count_matches_facts(self) -> None:
        facts = json.loads(FACTS_JSON.read_text(encoding="utf-8"))
        cli_count = len(facts["cli_commands"])
        for rel in Y11_DOCS:
            text = (ROOT / rel).read_text(encoding="utf-8")
            for bad in ("/Users/", "/home/", "C:\\Users\\"):
                self.assertNotIn(bad, text, f"host path {bad} leaked in {rel}")
            # Reject hardcoded stale CLI counts like "`49` CLI commands" or "| CLI subcommands | `49` |".
            for m in re.finditer(r"`(\d+)`\s+CLI commands", text):
                self.assertEqual(
                    int(m.group(1)),
                    cli_count,
                    f"{rel} reports {m.group(1)} CLI commands, facts.json has {cli_count}",
                )
            for m in re.finditer(r"\|\s*CLI subcommands\s*\|\s*`(\d+)`\s*\|", text):
                self.assertEqual(
                    int(m.group(1)),
                    cli_count,
                    f"{rel} table reports {m.group(1)} CLI subcommands, facts.json has {cli_count}",
                )

    def test_extension_manifests_and_sources_present(self) -> None:
        expected = [
            "tools/y11/sample_ext/cap_meter/slime.toml",
            "tools/y11/sample_ext/cap_meter/src/lib.slime",
            "tools/y11/sample_ext/platform_adapter/slime.toml",
            "tools/y11/sample_ext/platform_adapter/src/lib.slime",
            "tools/y11/sample_ext/dep_graph/ext_lib_v1/slime.toml",
            "tools/y11/sample_ext/dep_graph/ext_lib_v2/slime.toml",
        ]
        for rel in expected:
            self.assertTrue((ROOT / rel).is_file(), f"missing {rel}")


if __name__ == "__main__":
    unittest.main()
