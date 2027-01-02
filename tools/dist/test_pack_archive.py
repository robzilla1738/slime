"""The archive must contain exactly the files covered by its manifest."""
import hashlib
import json
import lzma
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest

from compiler_path import compiler_path


class Pack(unittest.TestCase):
    def test_x86_calls_are_filtered_only_in_linux_kits(self):
        pack = Path(__file__).with_name("pack_archive.py")
        with tempfile.TemporaryDirectory() as work:
            for platform in ["linux-x86_64", "macos-arm64"]:
                with self.subTest(platform=platform):
                    root = Path(work) / f"slime-test-{platform}"
                    (root / "bin").mkdir(parents=True)
                    calls = b"".join(b"\xe8" + (50000 - off).to_bytes(4, "little")
                                     for off in range(0, 50000, 5))
                    (root / "bin/slime").write_bytes(calls)
                    archive = root.with_suffix(".tar.xz")
                    subprocess.run([sys.executable, pack, "sdk", root, "42", archive], check=True)
                    raw = archive.with_suffix("").read_bytes()
                    plain = lzma.compress(raw, preset=9 | lzma.PRESET_EXTREME)
                    if platform == "linux-x86_64":
                        self.assertLess(archive.stat().st_size, len(plain))
                    else:
                        self.assertEqual(archive.read_bytes(), plain)
                    with tarfile.open(archive, "r:xz") as tar:
                        self.assertEqual(tar.extractfile(f"{root.name}/bin/slime").read(), calls)

    def test_sdk_checker_keeps_legacy_gzip_and_checks_the_declared_codec(self):
        repo = Path(__file__).resolve().parents[2]
        checker = repo / "bench/v06/w8/check-kit.py"
        revision = "a" * 40
        with tempfile.TemporaryDirectory() as work:
            home = Path(work)
            root = home / f"slime-test-{revision[:12]}-macos-arm64"
            (root / "bin").mkdir(parents=True)
            (root / "bin/slime").write_bytes(b"test compiler")
            (root / "revision").write_text(revision + "\n")
            clap = repo / "runtime/slime-rt-clap"
            for source in [
                *(clap / "include").rglob("*.h"), clap / "slime_clap_shim.c",
                clap / "slime_clap_hotswap.h", clap / "LICENSE.clap",
                repo / "skills/slime/SKILL.md", repo / "runtime/slime-rt-web/slime_compute.d.mts",
                repo / "examples/dsp_cartridge/src/main.slime",
            ]:
                staged = root / "share/slime" / source.relative_to(repo)
                staged.parent.mkdir(parents=True, exist_ok=True)
                staged.write_bytes(source.read_bytes())
            legacy = home / f"{root.name}.tar.gz"
            current = home / f"{root.name}.tar.xz"
            pack = [sys.executable, Path(__file__).with_name("pack_archive.py"), "sdk", root, "42"]
            subprocess.run([*pack, legacy], check=True)
            original = legacy.with_suffix("").read_bytes()
            subprocess.run([*pack, current], check=True)
            payload = current.read_bytes()
            self.assertEqual(lzma.decompress(payload, format=lzma.FORMAT_XZ), original)
            digest = hashlib.sha256(payload).hexdigest()
            results = subprocess.check_output([sys.executable, checker, legacy, current], text=True)
            old, new = map(json.loads, results.splitlines())
            self.assertEqual(old["manifest"], new["manifest"])
            self.assertEqual(new["sha256"], digest)

            # A matching sidecar must not excuse a misleading filename.
            legacy.write_bytes(payload)
            Path(f"{legacy}.sha256").write_text(f"{digest}  {legacy.name}\n")
            result = subprocess.run([sys.executable, checker, legacy], capture_output=True)
            self.assertNotEqual(result.returncode, 0)

    def test_current_compiler_only(self):
        manifest = Path(__file__).resolve().parents[2] / "crates/slime-cli/Cargo.toml"
        with tempfile.TemporaryDirectory() as work:
            binary = Path(work).resolve() / "custom target" / "release" / "slime"
            binary.parent.mkdir(parents=True)
            binary.write_bytes(b"current")
            binary.chmod(0o755)
            row = dict(reason="compiler-artifact", executable=str(binary), fresh=True,
                       manifest_path=str(manifest), target=dict(name="slime", kind=["bin"]),
                       profile=dict(test=False))
            other = dict(row, manifest_path=str(binary.parent / "Cargo.toml"))
            test = dict(row, profile=dict(test=True))
            finish = dict(reason="build-finished", success=True)

            def select(*rows):
                return compiler_path(map(json.dumps, rows))

            self.assertEqual(select(other, test, row, finish), binary)
            for rows in [(other, test, finish), (row,), (row, row, finish),
                         (row, dict(finish, success=False)), (row, finish, row),
                         (dict(row, executable=str(binary.parent / "missing")), finish)]:
                with self.subTest(rows=rows), self.assertRaises(ValueError):
                    select(*rows)

    def test_normalize_and_cover(self):
        with tempfile.TemporaryDirectory() as work:
            home = Path(work)
            root = home / "slime-test"
            (root / "bin").mkdir(parents=True)
            binary = root / "bin/slime"
            binary.write_bytes(b"tool")
            (root / "LICENSE").write_bytes(b"license")
            for kind, name, suffix in [
                ("toolchain", "SHA256SUMS", ".tar.gz"),
                ("sdk", "files.sha256", ".tar.gz"),
                ("sdk", "files.sha256", ".tar.xz"),
                ("symbols", "symbols.sha256", ".tar.gz"),
            ]:
                with self.subTest(kind=kind, suffix=suffix):
                    target = home / (kind + suffix)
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
