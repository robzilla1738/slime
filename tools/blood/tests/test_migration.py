"""P06 independent boundary and migration checks, using only the standard library."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

TOOL = Path(__file__).resolve().parents[1] / "migrate.py"


class Migration(unittest.TestCase):
    def audit(self, source, port=None):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "main.blood"
            path.write_text(source)
            command = [sys.executable, str(TOOL), "inspect", str(path)]
            if port is not None:
                destination = path.with_suffix(".slime")
                destination.write_text(port)
                command += ["--port", str(destination)]
            result = subprocess.run(command,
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

    def test_replay_rejects_an_unpinned_toolchain_before_building(self):
        with tempfile.TemporaryDirectory() as tmp:
            report = subprocess.run(
                [sys.executable, str(TOOL), "replay", "--slime", sys.executable,
                 "--blood", sys.executable, "--out", tmp], text=True, capture_output=True,
            )
            self.assertNotEqual(report.returncode, 0)
            self.assertIn("blood", report.stderr.lower())
            self.assertEqual(list(Path(tmp).iterdir()), [])

    def test_empty_source_does_not_count_as_a_port(self):
        report = self.audit('/* fn x() {} */ // pub fn demo() {}')
        self.assertEqual(report["functions"], [])
        self.assertFalse(report["ready"])

    def test_overloads_and_visibility_count_once_each(self):
        source = "pub fn f(x: u32) -> u32 { x }\npriv fn f(x: i32) -> i32 { x }"
        self.assertEqual(self.audit(source, source)["automatic"], 2)
        changed = self.audit(source, source.replace("priv", "pub"))
        self.assertEqual(changed["automatic"], 1)
        self.assertFalse(changed["ready"])

    def test_effects_are_not_bodies_and_comments_are_not_code(self):
        source = '''/* outer /* fn dummy() {} */ */
        fn load() needs { Files } { if ok { let val = "}" } else { handler {} } }
        fn tail() { 2 }'''
        report = self.audit(source, source.replace("handler {}", ""))
        self.assertEqual(report["automatic"], 1)
        self.assertEqual([n["kind"] for n in report["notes"]], ["needs", "handler"])
        self.assertEqual([n["line"] for n in report["notes"]], [2, 2])


if __name__ == "__main__":
    unittest.main()
