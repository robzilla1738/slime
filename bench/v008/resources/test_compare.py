# /// script
# requires-python = ">=3.11"
# dependencies = ["psutil==7.2.2"]
# ///
"""Boundary controls for independently audited resource reports."""
from copy import deepcopy
import unittest
from unittest.mock import patch
import json

import audit

import compare


class Delta(unittest.TestCase):
    def setUp(self):
        self.pin = "a" * 40
        self.a = {
            "profile": compare.ledger.PROFILE, "platform": "test", "revision": self.pin,
            "build": {"stripped_sections": [{"section": "text", "bytes": 9}], "inputs": {}},
            "run": {"data": {"sha256": "points"}},
            "summary": {"metrics": dict.fromkeys(compare.ledger.PROFILE["stretch"], 1000)},
        }
        self.b = deepcopy(self.a)
        self.b["revision"] = "b" * 40

    def test_strict_boundary_and_attribution(self):
        self.b["build"]["stripped_sections"].append({"section": "text", "bytes": 51})
        self.b["summary"]["metrics"]["native_download_bytes"] = 1050
        result = compare.compare(self.a, self.b, self.pin)
        self.assertEqual(result["verdict"], "PASS")
        self.assertEqual(result["native_section_delta_bytes"], {"text": 51})
        self.b["summary"]["metrics"]["native_download_bytes"] += 1
        self.assertEqual(compare.compare(self.a, self.b, self.pin)["verdict"], "REVIEW")

    def test_resource_verdict_must_match_the_recomputed_summary(self):
        summary = {"verdict": "FAIL", "observations": 1}
        report = {"build": {}, "run": {}, "verdict": "FAIL", "summary": summary.copy()}
        with patch.object(audit.ledger, "evaluate", return_value=summary):
            self.assertEqual(audit.check_summary(report), summary)
            with self.assertRaisesRegex(AssertionError, "verdict"):
                audit.check_summary(dict(report, verdict="PASS"))
            report["summary"]["observations"] = True
            with self.assertRaisesRegex(AssertionError, "summary"):
                audit.check_summary(report)
        with self.assertRaisesRegex(ValueError, "duplicate"):
            json.loads('{"run":{"cpu":1,"cpu":2}}', object_pairs_hook=audit.unique)

    def test_static_sqlite(self):
        ledger = compare.ledger
        defined = "00000012 T sqlite3_open_v2"
        ledger.check_sqlite(defined, ["libc.so.6"])
        for symbols, deps in [("", []), ("    U sqlite3_open_v2", []),
                              (defined, ["libsqlite3.so.0"])]:
            with self.assertRaises(ValueError):
                ledger.check_sqlite(symbols, deps)
        self.a["build"]["inputs"][ledger.SQLITE] = "a" * 64
        with self.assertRaisesRegex(ValueError, "SQLite"):
            compare.compare(self.a, self.b, self.pin)
        self.b["build"]["inputs"][ledger.SQLITE] = "b" * 64
        with self.assertRaisesRegex(ValueError, "SQLite"):
            compare.compare(self.a, self.b, self.pin)

    def test_mismatched_inputs(self):
        with self.assertRaises(ValueError):
            compare.compare(self.a, self.b, self.b["revision"])
        for path, value in [
            (["profile"], {}), (["platform"], "other"), (["build", "inputs"], {"proof.json": "proof"}),
            (["run", "data"], {}), (["summary", "metrics", "tree_rss_bytes"], None),
        ]:
            candidate = deepcopy(self.b)
            obj = candidate
            for key in path[:-1]:
                obj = obj[key]
            obj[path[-1]] = value
            with self.assertRaises(ValueError):
                compare.compare(self.a, candidate, self.pin)


if __name__ == "__main__":
    unittest.main()
