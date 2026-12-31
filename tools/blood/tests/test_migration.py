"""P06 independent boundary and migration checks, using only the standard library."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

TOOL = Path(__file__).resolve().parents[1] / "migrate.py"


class Migration(unittest.TestCase):
    def audit(self, source):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "main.blood"
            path.write_text(source)
            result = subprocess.run([sys.executable, str(TOOL), "inspect", str(path)],
                                    text=True, capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(path.read_text(), source)
            return json.loads(result.stdout)

    def test_effect_error_and_resource_require_explicit_handling(self):
        source = '''// fn ignored() needs Socket
pub fn send(mut body: Vec<u8>) -> u64
    needs { Clock, Socket } fails WriteError {
    let s = "handler { not code }"
    return 17
}'''
        report = self.audit(source)
        self.assertEqual([f["name"] for f in report["functions"]], ["send"])
        actions = {note["kind"] for note in report["notes"]}
        self.assertTrue({"needs", "fails", "mut", "Vec"} <= actions)
        self.assertNotIn("handler", actions)
        self.assertEqual(report["automatic"], 0)

    def test_unsupported_features_do_not_disappear(self):
        report = self.audit("pub fn f() { handler { resume(1) } }")
        self.assertIn("handler", [note["kind"] for note in report["notes"]])
        self.assertFalse(report["ready"])

    def test_empty_source_does_not_count_as_a_port(self):
        report = self.audit('/* fn x() {} */ // pub fn demo() {}')
        self.assertEqual(report["functions"], [])
        self.assertFalse(report["ready"])


if __name__ == "__main__":
    unittest.main()
