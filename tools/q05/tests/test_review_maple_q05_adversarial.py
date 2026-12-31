"""Blind adversarial review tests for Order Q05 (`helium-maple`).

Written before inspecting `tools/q05/verify_q05.py`.
"""

from __future__ import annotations

import importlib.util
import json
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
BUILD_SCRIPT = ROOT / "tools" / "q05" / "build_offline_help.py"
OFFLINE_HTML = ROOT / "docs" / "book" / "offline-help.html"
FACTS_JSON = ROOT / "docs" / "spec" / "generated" / "facts.json"

CLUSTER_CODES = [
    "E_BAD_GRAD_RESP",
    "E_BAD_SHARD_REQ",
    "E_EMPTY_RANKS",
    "E_NON_FINITE_LOSS",
    "E_NON_FINITE_PARAM",
]

Q05_DOCS = [
    "docs/book/07-working-apps-tour.md",
    "docs/book/08-editions-and-diagrams.md",
    "docs/book/09-deploy-debug-and-limits.md",
    "docs/book/10-pilot-user-kit.md",
    "docs/book/index.md",
    "docs/book/reference.md",
]


def load_builder():
    spec = importlib.util.spec_from_file_location("q05_build_offline_help", BUILD_SCRIPT)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class TestQ05ReviewMapleAdversarial(unittest.TestCase):
    def test_offline_help_purity_and_determinism(self) -> None:
        mod = load_builder()
        html_text = OFFLINE_HTML.read_text(encoding="utf-8")
        self.assertEqual(html_text, mod.build_html(), "offline-help.html is not deterministic/fresh")
        self.assertIn('<meta name="viewport"', html_text)
        # Zero external asset loads, fetches, or XHR calls.
        self.assertIsNone(re.search(r'(?:src|href)\s*=\s*["\']https?://', html_text, re.I))
        self.assertIsNone(re.search(r"url\(\s*['\"]?https?://", html_text, re.I))
        self.assertNotIn("fetch(", html_text)
        self.assertNotIn("XMLHttpRequest", html_text)
        self.assertNotIn("innerHTML", html_text)
        # Zero host path leaks.
        for bad in ("/Users/", "/home/", "C:\\Users\\"):
            self.assertNotIn(bad, html_text)
        # All 20 source sections embedded.
        m = re.search(r"^const DOCS = (\[.*\]);$", html_text, re.M)
        self.assertIsNotNone(m, "missing embedded DOCS JSON array")
        docs = json.loads(m.group(1).replace("<\\/", "</"))
        self.assertEqual(len(docs), len(mod.BOOK_FILES))

    def test_render_page_html_escapes_xss_payloads(self) -> None:
        mod = load_builder()
        facts = {
            "cargo": {"compiler_version": "0.0.10<script>alert(1)</script>"},
            "diagnostics": [],
            "stdlib_modules": [],
            "packages": [],
            "targets": [],
        }
        docs = [
            {
                "id": "evil-id",
                "path": "docs/evil.md",
                "title": "<script>alert(1)</script>",
                "body": "</script><img src=x onerror=alert(1)>",
            }
        ]
        out = mod.render_page_html(facts, docs)
        self.assertNotIn("<script>alert(1)</script>", out)
        self.assertNotIn("</script><img", out)
        self.assertIn("&lt;script&gt;alert(1)&lt;/script&gt;", out)
        self.assertNotIn("innerHTML", out)
        self.assertNotIn("outerHTML", out)

    def test_new_cluster_error_codes_synced_into_facts_and_offline_help(self) -> None:
        facts = json.loads(FACTS_JSON.read_text(encoding="utf-8"))
        diag_codes = {d["code"] for d in facts["diagnostics"]}
        offline_text = OFFLINE_HTML.read_text(encoding="utf-8")
        explain_src = (ROOT / "crates" / "slime-diagnostics" / "src" / "explain.rs").read_text(
            encoding="utf-8"
        )
        for code in CLUSTER_CODES:
            self.assertIn(code, explain_src, f"{code} missing from explain.rs")
            self.assertIn(code, diag_codes, f"{code} missing from facts.json")
            self.assertIn(code, offline_text, f"{code} missing from offline-help.html")

    def test_new_book_chapters_no_host_paths_and_honest_pilot(self) -> None:
        for rel in Q05_DOCS:
            text = (ROOT / rel).read_text(encoding="utf-8")
            for bad in ("/Users/", "/home/", "C:\\Users\\"):
                self.assertNotIn(bad, text, f"host path {bad} leaked in {rel}")
        pilot = (ROOT / "docs/book/10-pilot-user-kit.md").read_text(encoding="utf-8")
        self.assertIn("OPEN", pilot)
        self.assertIn("five pilot users", pilot.lower())
        ref = (ROOT / "docs/book/reference.md").read_text(encoding="utf-8")
        self.assertNotIn("253 cataloged", ref)
        self.assertNotIn("std.a11y", ref)


if __name__ == "__main__":
    unittest.main()
