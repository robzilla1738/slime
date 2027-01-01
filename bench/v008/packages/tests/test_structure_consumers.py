"""Execute README examples in independent dependency-only consumers."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
PACKAGES = (
    "bit_stream",
    "circular_deque",
    "disjoint_set",
    "fenwick_tree",
    "interval_set",
    "kmp_search",
    "move_to_front",
    "permutation",
    "radix_sort",
    "range_min",
)


class StructureConsumers(unittest.TestCase):
    def test_examples(self):
        for name in ("cobs", *PACKAGES):
            with self.subTest(package=name), tempfile.TemporaryDirectory() as folder:
                path = ROOT / "packages" / name
                code = (path / "README.md").read_text().split("```slime\n", 1)[1].split("```", 1)[0]
                client = Path(folder)
                (client / "src").mkdir()
                (client / "src/main.slime").write_text(code)
                (client / "slime.toml").write_text(
                    '[package]\nname = "consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
                    f'[dependencies]\n{name} = {{ path = "{path}" }}\n'
                )
                result = subprocess.run([SLIME, "test", ".", "--offline", "--no-record", "--json"],
                                        cwd=client, text=True, capture_output=True, timeout=30)
                self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
                report = json.loads(result.stdout)
                self.assertEqual(report["executed"], 1)
                self.assertEqual(report["passed"], 1)


if __name__ == "__main__":
    unittest.main()
