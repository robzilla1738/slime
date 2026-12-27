"""The archive must contain exactly the files covered by its manifest."""
import hashlib
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest


class Pack(unittest.TestCase):
    def test_normalize_and_cover(self):
        with tempfile.TemporaryDirectory() as work:
            home = Path(work)
            root = home / "slime-test"
            (root / "bin").mkdir(parents=True)
            binary = root / "bin/slime"
            binary.write_bytes(b"tool")
            (root / "LICENSE").write_bytes(b"license")
            for kind, name in (("toolchain", "SHA256SUMS"), ("sdk", "files.sha256")):
                with self.subTest(kind=kind):
                    target = home / (kind + ".tar.gz")
                    cmd = [sys.executable, Path(__file__).with_name("pack_archive.py"),
                           kind, root, "42", target]
                    binary.chmod(0o700)
                    subprocess.run(cmd, check=True)
                    first = target.read_bytes()
                    binary.chmod(0o755)
                    subprocess.run(cmd, check=True)
                    self.assertEqual(first, target.read_bytes())
                    with tarfile.open(target) as tar:
                        items = {}
                        for entry in tar:
                            self.assertEqual((entry.uid, entry.gid, entry.mtime), (0, 0, 42))
                            if entry.isdir():
                                continue
                            key = "./" + entry.name.removeprefix(root.name + "/")
                            self.assertNotIn(key, items)
                            self.assertTrue(entry.isfile())
                            items[key] = tar.extractfile(entry).read()
                        self.assertEqual(tar.getmember(root.name + "/bin/slime").mode, 0o755)
                        checks = items.pop("./" + name).decode().splitlines()
                        self.assertEqual(sorted(checks), sorted(
                            hashlib.sha256(v).hexdigest() + "  " + k for k, v in items.items()))
                    # Isolate the manifest for the other archive format.
                    (root / name).unlink()


if __name__ == "__main__":
    unittest.main()
