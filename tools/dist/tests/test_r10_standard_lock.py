"""The JSON client pins the whole std package, even unused HTTP source."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[3]
SLIME = Path(os.environ.get("SLIME", ROOT / "target/debug/slime")).resolve()


class StandardLock(unittest.TestCase):
    def test_unused_http_edit_invalidates_immutable_lock(self):
        with tempfile.TemporaryDirectory(prefix="R10 std β ") as directory:
            root = Path(directory)
            ignore = shutil.ignore_patterns("target", ".*")
            std = shutil.copytree(ROOT / "std", root / "std", ignore=ignore)
            parser = Path("packages/stream_parser")
            shutil.copytree(ROOT / parser, root / parser, ignore=ignore)
            lock = root / parser / "slime.lock"
            original = lock.read_bytes()

            def check():
                result = subprocess.run(
                    [SLIME, "check", parser, "--offline", "--locked"],
                    cwd=root, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                )
                self.assertEqual(lock.read_bytes(), original)
                return result

            valid = check()
            self.assertEqual(valid.returncode, 0, valid.stdout)
            with (std / "http.slime").open("ab") as http:
                http.write(b"\n// unrelated HTTP edit\n")
            stale = check()
            self.assertNotEqual(stale.returncode, 0, stale.stdout)
            self.assertIn("E0221", stale.stdout)


if __name__ == "__main__":
    unittest.main()
