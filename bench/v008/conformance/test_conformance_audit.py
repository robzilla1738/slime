"""Run with python3 -B test_conformance_audit.py PATH_TO_SMOKE_DIRECTORY.

All alterations are in memory. The original run stays untouched.
"""

import argparse
import hashlib
import json
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

import audit


class Modes(unittest.TestCase):
    def test_million(self):
        for value in (1, 2**32 - 1):
            report = audit.campaign(False, audit.seed(str(value)))
            self.assertEqual(report["seed"], value)
            self.assertEqual(report["uniqueSources"], 1_010_013)
            self.assertEqual(report["backendExecutions"], 4_000_112)
            self.assertEqual(sum(report["categories"].values()), 1_000_000)
            self.assertEqual(sum(report["diagnostics"].values()), 10_002)
            self.assertEqual(report["verdict"], "pass")
        self.assertEqual(audit.campaign(False, None)["positive"], 100_000)
        with self.assertRaises(ValueError):
            audit.campaign(True, 7)
        for value in ("0", "-1", "03", "+1", "1.1", "4294967296", "123\n"):
            with self.assertRaises(argparse.ArgumentTypeError):
                audit.seed(value)


class Evidence(unittest.TestCase):
    root = None

    @classmethod
    def setUpClass(cls):
        if cls.root is None:
            raise unittest.SkipTest("supply the smoke evidence directory")
        if audit.audit(cls.root, True) != 45:
            raise AssertionError("expected a complete smoke run")
        cls.compiler = (cls.root / "slime").read_bytes()

    def reject(self, name, data, reason):
        read = Path.read_bytes

        def replacement(path):
            if path == self.root / name:
                return data
            if path == self.root / "slime":
                return self.compiler
            return read(path)

        with (
            patch.object(Path, "read_bytes", replacement),
            self.assertRaisesRegex(ValueError, reason),
        ):
            audit.audit(self.root, True)

    def test_templates(self):
        for file, before, after, reason in [
            (
                "curated.slime",
                "    if case_0",
                "    return 0i64\n    if case_0",
                "guards",
            ),
            ("group_0.slime", "rotate(x:", "changed(x:", "source"),
            ("group_0/check.c", "case_1(x)", "case_0(x)", "native driver"),
            ("edges/check.c", "text(1)", "text(0)", "native driver"),
        ]:
            with self.subTest(file=file):
                changed = (self.root / file).read_text().replace(before, after)
                self.reject(file, changed.encode(), reason)
        data = json.loads((self.root / "group_0.json").read_bytes())
        row = data["rows"][2]
        row["body"] += " + 0i64"
        row["key"] = hashlib.sha256(row["body"].encode()).hexdigest()
        self.reject("group_0.json", json.dumps(data).encode(), "case 2")

    def test_observations(self):
        for file in ("curated.json", "group_0.json"):
            for change in [
                lambda o: o.pop("jit"),
                lambda o: o.update(vm=False),
                lambda o: o.update(jit=1),
                lambda o: o["native"].pop(),
                lambda o: o["wasm"].append(0),
                lambda o: o["wasm"].reverse(),
            ]:
                data = json.loads((self.root / file).read_bytes())
                change(data["observed"])
                self.reject(file, json.dumps(data).encode(), "backend observations")

    def test_errors(self):
        file = "rejections.jsonl"
        lines = (self.root / file).read_bytes().splitlines()
        for index in (0, 2):
            for errors in ([], [{"code": "E0407", "line": 1}], None):
                row = json.loads(lines[index])
                row["errors"] = errors
                changed = lines.copy()
                changed[index] = json.dumps(row).encode()
                self.reject(file, b"\n".join(changed), "diagnostic|errors")
        row = json.loads(lines[-1])
        row["source"] += "\n"
        row["key"] = hashlib.sha256(row["source"].encode()).hexdigest()
        lines[-1] = json.dumps(row).encode()
        self.reject(file, b"\n".join(lines), "negative case")

    def test_totals(self):
        report = json.loads((self.root / "report.json").read_bytes())
        for key in (
            "seed",
            "duplicates",
            "categories",
            "diagnostics",
            "backendExecutions",
        ):
            self.reject("report.json", json.dumps({**report, key: False}).encode(), key)
        self.reject("report.json", b'{"seed":1,"seed":2}', "ambiguous")
        self.reject("slime", b"changed", "compiler")


if __name__ == "__main__":
    Evidence.root = Path(sys.argv.pop(1))
    unittest.main()
