"""Exercise the same SDK through both compressors and the shipped kit validator."""

import gzip
import hashlib
import lzma
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[3]
PACK = ROOT / "tools/dist/pack_archive.py"
CHECK = ROOT / "bench/v06/w8/check-kit.py"


class CompatibleSDK(unittest.TestCase):
    def test_manifest_and_payload_survive_both_encoders(self):
        with tempfile.TemporaryDirectory(prefix="SDK compatibility ") as tmp:
            revision = "abcdef0123456789" * 2 + "12345678"
            kit = Path(tmp) / f"slime-{revision[:12]}-macos-arm64"
            data = kit / "share/slime"
            shutil.copytree(ROOT / "runtime/slime-rt-clap", data / "runtime/slime-rt-clap")
            for name in (
                "skills/slime/SKILL.md",
                "runtime/slime-rt-web/slime_compute.d.mts",
                "examples/dsp_cartridge/src/main.slime",
            ):
                (data / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(ROOT / name, data / name)
            (kit / "revision").write_text(revision + "\n")
            (kit / "bin").mkdir()
            binary = kit / "bin/slime"
            binary.write_bytes(bytes(range(256)) * 300)
            binary.chmod(0o755)
            streams = []
            for ext, decode in (("gz", gzip.decompress), ("xz", lzma.decompress)):
                archive = Path(tmp) / f"{kit.name}.tar.{ext}"
                subprocess.run(
                    [sys.executable, "-B", PACK, "sdk", kit, "123456789", archive],
                    check=True, capture_output=True,
                )
                check = [sys.executable, "-B", CHECK, archive]
                subprocess.run(check, check=True, stdout=subprocess.PIPE)
                streams.append(decode(archive.read_bytes()))

                # Exercise the decoder even with a matching outer checksum.
                broken = archive.read_bytes()[:32]
                archive.write_bytes(broken)
                Path(f"{archive}.sha256").write_text(
                    f"{hashlib.sha256(broken).hexdigest()}  {archive.name}\n"
                )
                self.assertNotEqual(subprocess.run(check, capture_output=True).returncode, 0)
            self.assertEqual(*streams)


if __name__ == "__main__":
    unittest.main()
