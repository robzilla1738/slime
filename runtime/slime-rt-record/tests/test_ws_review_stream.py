"""Independent upgrade and WebSocket frame boundary checks through the public recorder API."""
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]


class WebSocketBoundaryReview(unittest.TestCase):
    def test_upgrade_partition_and_control_lengths(self):
        with tempfile.TemporaryDirectory() as work:
            path = Path(work)
            exe = path / "ws_review"
            subprocess.run([
                os.environ.get("CC", "cc"), "-std=c11", "-Wall", "-Wextra", "-Werror",
                "-DSLIME_STORE_RECORDING", "tests/ws_review_stream.c",
                "slime_runtime_record.c", "slime_record.c", "-pthread", "-o", exe,
            ], cwd=ROOT, check=True)
            for mode in ("valid", "control", "unfinished", "close", "continuation"):
                for split in range(1, 19) if mode == "valid" else [1]:
                    with self.subTest(mode=mode, split=split):
                        archive = path / f"{mode}-{split}.slimerun"
                        subprocess.run([exe, "--record-out", archive, mode, str(split)], check=True)
                        data = archive.read_bytes()
                        self.assertEqual(data[:8], b"SLMRUN02")
                        n = int.from_bytes(data[8:12], "little")
                        header = json.loads(data[20:20+n])
                        self.assertEqual(header["complete"], mode == "valid")
                        self.assertNotIn(b"unique_bytes", data)
                        frames = [json.loads(raw) for raw in re.findall(rb'\{"ws":true,[^}]+\}', data)]
                        self.assertEqual(
                            [(f["opcode"], f["fin"], f["len"]) for f in frames if f["masked"]],
                            [(2, False, 0), (9, True, 0), (0, True, 1)],
                        )
                        self.assertEqual(
                            [(f["opcode"], f["len"]) for f in frames if not f["masked"]],
                            [(2, 12), (10, 0)],
                        )


if __name__ == "__main__":
    unittest.main()
