"""Exercise archive and prefix identity on tiny local fixtures, without a build."""
import contextlib
import io
import os
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import verify


class Install(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name).resolve()
        self.download = self.work / "release files"
        self.download.mkdir()

    def prefix(self, version="0.0.8"):
        source = self.work / f"prefix-{version}"
        payload = ["LICENSE", "share/slime/skills/slime/SKILL.md",
                   "share/slime/runtime/slime-rt-record/slime_record.c"]
        if version == "0.0.8":
            payload.extend(["share/slime/lib/libslime_net_ffi.a",
                            "share/slime/runtime/slime-rt-record/slime_runtime_record.c"])
        for name in payload:
            path = source / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(name)
        cli = source / "bin/slime"
        cli.parent.mkdir()
        cli.write_text(f'#!/bin/sh\necho "slime {version}"\n')
        cli.chmod(0o755)
        # Deliberately put the compiler last. Older releases used host ordering.
        lines = [f"{verify.digest(source / name)}  ./{name}\n" for name in [*payload, "bin/slime"]]
        (source / "SHA256SUMS").write_text("".join(lines))
        return source

    def archive(self, version, root=None):
        source = self.prefix(version)
        host = os.uname()
        platform = "macos" if host.sysname == "Darwin" else "linux"
        machine = "arm64" if host.machine == "aarch64" else host.machine
        name = f"slime-{version}-{platform}-{machine}"
        path = self.download / (name + ".tar.gz")
        with tarfile.open(path, "w:gz") as archive:
            archive.add(source, arcname=root or name)
        (self.download / (path.name + ".sha256")).write_text(f"{verify.digest(path)}  {path.name}\n")
        return path

    def install(self, source, version):
        with contextlib.redirect_stdout(io.StringIO()):
            return verify.install(source, version, self.work)

    def test_archives(self):
        for version in ("0.0.6", "0.0.7", "0.0.8"):
            with self.subTest(version=version):
                cli = self.install(self.archive(version), version)
                self.assertEqual(cli, self.work / version / "bin/slime")

    def test_ignore_unrelated_prefix_contents(self):
        source = self.prefix()
        for name in ("bin/other", "bin-links", "share/other"):
            (source / name).symlink_to(source / "bin/slime")
        self.install(source, "0.0.8")
        for name in ("bin/other", "bin-links", "share/other"):
            self.assertFalse((self.work / "0.0.8" / name).is_symlink())

    def test_omitted_compiler_and_duplicate_entry(self):
        source = self.prefix()
        manifest = source / "SHA256SUMS"
        lines = manifest.read_text().splitlines(keepends=True)
        for rows, reason in [(lines[:-1], "mismatch at bin/slime"), (lines + lines[:1], "duplicate")]:
            manifest.write_text("".join(rows))
            with self.assertRaisesRegex(ValueError, reason):
                self.install(source, "0.0.8")
        self.assertFalse((self.work / "0.0.8").exists())

    def test_unlisted_and_changed_files(self):
        source = self.prefix()
        extra = source / "share/slime/runtime/old.c"
        extra.write_text("stale")
        with self.assertRaisesRegex(ValueError, "old.c"):
            self.install(source, "0.0.8")
        extra.unlink()
        (source / "bin/slime").write_text("different")
        with self.assertRaisesRegex(ValueError, "bin/slime"):
            self.install(source, "0.0.8")

    def test_required_member_even_with_consistent_manifest(self):
        source = self.prefix()
        name = "share/slime/lib/libslime_net_ffi.a"
        (source / name).unlink()
        manifest = source / "SHA256SUMS"
        manifest.write_text("".join(line for line in manifest.read_text().splitlines(keepends=True)
                                    if name not in line))
        with self.assertRaisesRegex(ValueError, "missing or empty"):
            self.install(source, "0.0.8")

    def test_reject_live_payload_link(self):
        source = self.prefix()
        path = source / "share/slime/skills/slime/SKILL.md"
        live = path.rename(self.work / "live-skill")
        path.symlink_to(live)
        with self.assertRaisesRegex(ValueError, "ordinary installed member"):
            self.install(source, "0.0.8")

    def test_wrong_root(self):
        source = self.archive("0.0.8", root="old")
        with self.assertRaisesRegex(ValueError, "archive manifest"):
            self.install(source, "0.0.8")

    def test_exact_archive_filename(self):
        actual = self.archive("0.0.7")
        # The old substring check confused this distinct file with the real archive.
        other = actual.with_suffix("")
        other.write_bytes(b"other download")
        other.with_name(other.name + ".sha256").write_text(f"{verify.digest(other)}  {other.name}\n")
        with self.assertRaisesRegex(ValueError, "expected toolchain"):
            self.install(other, "0.0.7")
        self.assertFalse((self.work / "0.0.7").exists())

    def test_checksum_identity(self):
        source = self.archive("0.0.8")
        sidecar = source.with_name(source.name + ".sha256")
        correct = sidecar.read_text()
        env = dict(os.environ, SLIME_VERSION="0.0.8", SLIME_DOWNLOAD_BASE=self.download.as_uri(),
                   SLIME_INSTALL_DIR=str(self.work / "prefix"), SLIME_BIN_DIR=str(self.work / "links"))
        for data in ("", correct * 2, correct.replace(source.name, "other.tar.gz")):
            sidecar.write_text(data)
            output = verify.run("sh", verify.ROOT / "tools/dist/install.sh", env=env, code=1)
            self.assertIn("Expected one checksum", output.stderr)
            self.assertFalse((self.work / "prefix").exists())
            self.assertFalse((self.work / "links").exists())

    def test_stale_and_missing_checksum(self):
        source = self.archive("0.0.8")
        sidecar = source.with_name(source.name + ".sha256")
        sidecar.write_text("0"*64 + "  " + source.name + "\n")
        with self.assertRaisesRegex(ValueError, "checksum mismatch"):
            self.install(source, "0.0.8")
        sidecar.unlink()
        with self.assertRaises(FileNotFoundError):
            self.install(source, "0.0.8")
        self.assertFalse((self.work / "0.0.8").exists())

    def test_release_requires_archive(self):
        with self.assertRaisesRegex(ValueError, "release archive"):
            verify.install(self.prefix("0.0.7"), "0.0.7", self.work, require_release=True)

    def test_release_identity(self):
        archive = self.archive("0.0.7")
        prefix = self.work / "prefix-0.0.7"
        pin = dict(file=archive.name, sha256=verify.digest(archive),
                   installed_binary_sha256=verify.digest(prefix / "bin/slime"),
                   files_sha256=verify.digest(prefix / "SHA256SUMS"))
        for key in ("file", "sha256", "installed_binary_sha256", "files_sha256"):
            with self.subTest(key=key), patch.object(verify, "recorded_v007", return_value={**pin, key: "stale"}):
                with self.assertRaisesRegex(ValueError, "recorded release"):
                    verify.install(archive, "0.0.7", self.work / key, require_release=True)
        with patch.object(verify, "recorded_v007", return_value=pin), contextlib.redirect_stdout(io.StringIO()):
            cli = verify.install(archive, "0.0.7", self.work, require_release=True)
            self.assertEqual(cli, self.work / "0.0.7/bin/slime")

    def test_changed_manifest_identity(self):
        source = self.prefix()
        identity = verify.digest(source / "SHA256SUMS")
        with (source / "SHA256SUMS").open("a") as manifest:
            manifest.write("extra\n")
        with self.assertRaisesRegex(ValueError, "differs"):
            verify.verify_payload(source, "0.0.8", identity)


if __name__ == "__main__":
    unittest.main()
