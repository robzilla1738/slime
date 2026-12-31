"""Check the physical evidence collector against incomplete and stale inputs."""
import hashlib
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import metal_report as report


class RequiredEvidence(unittest.TestCase):
    def test_virtual_device_cannot_certify_hardware(self):
        with self.assertRaisesRegex(ValueError, "physical"):
            report.check_device({
                "backend": "metal", "device_name": "Apple Paravirtual device",
                "device_class": "INTEGRATED_GPU", "features": ["matrix_units", "subgroups"],
            })

    def test_shader_and_layout_must_match_the_same_reflection_row(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            row = {"module": "scan"}
            for suffix, key in ((".msl", "msl_sha256"), (".manifest.json", "layout_sha256")):
                (root / ("scan" + suffix)).write_bytes(suffix.encode())
                row[key] = hashlib.sha256(suffix.encode()).hexdigest()
            report.check_kernel(root, row)
            for suffix in (".msl", ".manifest.json"):
                file = root / ("scan" + suffix)
                file.write_bytes(b"stale")
                with self.assertRaisesRegex(ValueError, "scan"):
                    report.check_kernel(root, row)
                file.write_bytes(suffix.encode())

    def test_a_success_exit_with_missing_cases_is_insufficient(self):
        with self.assertRaisesRegex(ValueError, "missing"):
            report.check_tests("test result: ok. 0 passed; 0 failed; 0 ignored")


if __name__ == "__main__":
    unittest.main()
