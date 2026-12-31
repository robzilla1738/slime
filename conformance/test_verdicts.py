"""Negative controls for conformance status, ownership and generated docs."""
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch

import verify


class Verdicts(unittest.TestCase):
    def test_builtin_descriptions_match_the_current_contract(self):
        builtins = verify._contract_builtins()
        for row in verify.load_table()["rows"]:
            key = row.get("contract_key")
            if key in builtins:
                with self.subTest(operation=key):
                    self.assertEqual(row["description"], builtins[key]["doc"])

    def test_tls_fixture_names_the_loopback_server(self):
        cert = verify.HERE / "cases/fixtures/cert.pem"
        result = subprocess.run(
            ["openssl", "x509", "-in", cert, "-noout", "-ext", "subjectAltName"],
            text=True, capture_output=True, check=True,
        )
        self.assertIn("DNS:localhost", result.stdout)

    def test_refusals_require_a_diagnostic(self):
        for status in ("refused:TRAP_TIMEOUT", "refused:TRAP_RUNTIME", "refused:E0000"):
            with self.subTest(status=status):
                self.assertIsNone(verify.STATUS_RE.fullmatch(status))

    def test_docs_must_exist(self):
        with patch.object(verify, "HERE", Path("missing-documents")):
            errors = verify.validate()
        for name in ("TABLE.md", "SPEC_RULES.md"):
            self.assertTrue(any(name in message for message in errors), errors)

    def test_gap_must_match_observed_diagnostic_and_have_real_owner(self):
        table = verify.load_table()
        gap = table["gaps"][0]
        gap.update(owner="   ", observed="refused:E9999")
        table["gaps"].append(gap.copy())
        with patch.object(verify, "load_table", return_value=table):
            errors = verify.validate(check_docs=False)
        for phrase in ("duplicate gap", "missing owner", "observed"):
            self.assertTrue(any(phrase in message for message in errors), errors)

    def verify_one(self, table, row_id, gap_backend):
        row = next(row for row in table["rows"] if row["id"] == row_id)
        argv = ["verify.py", "--slime", sys.executable, "--row", row_id]

        def observe(_slime, _program, backend, _work):
            status = row["cells"][backend]["status"]
            if status == "works":
                return status, "works", ""
            stage = "build" if backend == gap_backend else "run"
            return status, stage, ""

        with (patch.object(sys, "argv", argv), patch.object(verify, "load_table", return_value=table),
              patch.object(verify, "validate", return_value=[]), patch.object(verify, "observe", observe),
              redirect_stdout(StringIO()) as out):
            return verify.main(), out.getvalue()

    def test_unowned_build_failure_cannot_match_even_when_status_matches(self):
        table = verify.load_table()
        gap = table["gaps"].pop(0)
        code, log = self.verify_one(table, gap["row"], gap["backend"])
        self.assertNotEqual(code, 0, log)
        self.assertIn("missing gap", log)
        table["gaps"].append(gap)
        code, log = self.verify_one(table, gap["row"], gap["backend"])
        self.assertEqual(code, 0, log)

    def test_short_circuited_calls_are_not_evidence(self):
        row = next(row for row in verify.load_table()["rows"] if row["id"] == "library.builtin.String.split.method")
        for guard in ("true ||", "false &&"):
            source = f'pub fn main() {{ assert {guard} "a,b".split(",").len() == 2usize }}'
            self.assertTrue(verify.source_issues(row, source), source)

    def test_spec_evidence_requires_real_files_and_valid_kind(self):
        table = verify.load_table()
        ev = table["spec_evidence"][0]
        bad = dict(ev, kind="handwave", reason="  ", evidence=["../escape", "/abs/path", "no/such/file.rs"])
        table["spec_evidence"].extend([dict(ev), bad, dict(ev, rule="99#9")])
        with patch.object(verify, "load_table", return_value=table):
            errors = verify.validate(check_docs=False)
        for phrase in ("duplicate rule", "unknown spec rule", "kind must be one of", "missing reason", "../escape", "/abs/path", "no/such/file.rs"):
            self.assertTrue(any(phrase in message for message in errors), (phrase, errors))


if __name__ == "__main__":
    unittest.main()
