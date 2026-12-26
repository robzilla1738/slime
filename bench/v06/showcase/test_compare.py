"""Changes that both hosts could otherwise agree on."""
import json
from pathlib import Path
import unittest
from unittest.mock import patch

from compare import manifest


class ManifestTest(unittest.TestCase):
    def setUp(self):
        self.source = Path(__file__).with_name("apple-m5-max-sizes.json")
        self.apps = json.loads(self.source.read_text())["apps"]

    def reject(self, reason):
        with patch.object(Path, "read_text", return_value=json.dumps({"apps": self.apps})):
            with self.assertRaisesRegex(ValueError, reason):
                manifest(self.source)

    def test_cross_host_reference(self):
        linux = self.source.parents[1] / "linux-x64" / "sizes.json"
        self.assertEqual(manifest(self.source), manifest(linux))

    def test_increased_limit(self):
        self.apps["Studio"]["limit"] += 1
        self.reject("changed budget")

    def test_missing_service(self):
        self.apps["Relay"].pop("server")
        self.reject("incomplete roles")

    def test_omitted_runtime_even_with_adjusted_totals(self):
        client = self.apps["Editor"]["client"]
        runtime = next(row for row in client["files"] if row["file"].startswith("slime_host."))
        client["files"].remove(runtime)
        for metric in ("raw", "gzip", "referenceGzip", "brotli"):
            client[metric] -= runtime[metric]
        self.reject("unexpected file list")

    def test_underreported_total(self):
        self.apps["Editor"]["server"]["referenceGzip"] -= 1
        self.reject("inconsistent referenceGzip")

    def test_either_compressor_can_fail_budget(self):
        for metric in ("referenceGzip", "gzip"):
            with self.subTest(metric=metric):
                app = self.apps["Orbit"]
                client = app["client"]
                original = client[metric]
                client[metric] = client["files"][0][metric] = app["limit"] + 1
                self.reject("exceeded budget")
                client[metric] = client["files"][0][metric] = original


if __name__ == "__main__":
    unittest.main()
