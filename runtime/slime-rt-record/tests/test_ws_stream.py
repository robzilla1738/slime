"""Build against the actual recorder and inspect its encoded events."""
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]


class WebSocketStream(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        work = tempfile.TemporaryDirectory()
        cls.addClassCleanup(work.cleanup)
        cls.exe = Path(work.name) / "record"
        subprocess.run(["clang", "-std=c11", "-Wall", "-Wextra", "-Werror",
                        "-DSLIME_STORE_RECORDING", "-I.", "-I../slime-rt-c",
                        "tests/ws_stream.c", "slime_runtime_record.c", "-lpthread",
                        "-o", cls.exe], cwd=ROOT, check=True)

    def record(self, kind):
        path = self.exe.with_suffix("." + kind)
        subprocess.run([self.exe, "--record-out", path, kind], check=True, timeout=10)
        data = path.read_bytes()
        self.assertNotIn(b"private-binary", data)
        return data

    def complete(self, kind):
        data = self.record(kind)
        self.assertEqual(data.count(b'"ws":true'), 3)
        for marker in [b'"opcode":1,"masked":1,"len":3', b'"opcode":2,"masked":0,"len":126',
                       b'"opcode":9,"masked":0,"len":0']:
            self.assertIn(marker, data)
        self.assertNotIn(b"truncated_ws_frame", data)

    def test_whole(self):
        self.complete("whole")

    def test_interleaved(self):
        self.complete("split")

    def test_long_length(self):
        data = self.record("large")
        self.assertIn(b'"opcode":2,"masked":1,"len":65536', data)
        self.assertEqual(data.count(b'"ws":true'), 2)
        self.assertNotIn(b"truncated_ws_frame", data)

    def test_failed_direction(self):
        for mode, reason in [("invalid", b"invalid_ws_frame"), ("eof", b"truncated_ws_frame")]:
            data = self.record(mode)
            self.assertIn(reason, data)
            self.assertEqual(data.count(b'"ws":true'), 1)
            self.assertIn(b'"opcode":9,', data)

    def test_incomplete(self):
        for boundary in ("partial", "flush"):
            data = self.record(boundary)
            self.assertIn(b"truncated_ws_frame", data)
            self.assertNotIn(b'"opcode":2,', data)
            self.assertIn(b'"opcode":1,', data)


if __name__ == "__main__":
    unittest.main()
