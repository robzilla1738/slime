"""Small offline controls for the recording-cost verifier."""
from hashlib import sha256
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from record_perf_verify import timing, verify


class VerifyControls(unittest.TestCase):
    def test_raw_timings(self):
        metrics = dict(elapsed_ns=10000, shutdown_ns=10, samples_ns=list(range(1, 101)),
                       p99_ns=99, rps=1e7)
        timing(metrics, 100, 1)
        for change in (dict(p99_ns=100), dict(rps=9999999), dict(elapsed_ns=5000, rps=2e7),
                       dict(samples_ns=[1]*99), dict(samples_ns=[-1]*100)):
            with self.assertRaises(ValueError):
                timing(metrics | change, 100, 1)

    def test_missing_arm_and_altered_control(self):
        with TemporaryDirectory() as scratch:
            root = Path(scratch)
            binaries = {name: root / name for name in ("default", "record")}
            binaries["default"].write_bytes(b"stub")
            binaries["record"].write_bytes(b"SLIME_RECORD_OUT")
            plan = dict(service="w5", pairs=5, ladder=[1, 4, 16, 32], smoke=False,
                        warmup=32, measured=100, binary_sha256={
                            arm: sha256(path.read_bytes()).hexdigest() for arm, path in binaries.items()})
            (root / "plan.json").write_text(json.dumps(plan))
            with self.assertRaisesRegex(ValueError, "missing .*c1-p1-default"):
                verify(root, binaries, root / "log")
            binaries["default"].write_bytes(b"altered")
            with self.assertRaisesRegex(ValueError, "binary hashes"):
                verify(root, binaries, root / "log")


if __name__ == "__main__":
    unittest.main()
