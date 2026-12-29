"""Check the toolchain comparison independently of the packaging scripts."""
import gzip
import hashlib
import io
import tarfile
import tempfile
import unittest
from pathlib import Path, PurePosixPath

from compare_toolchains import COMPILER, LIMITS, MANIFEST, REQUIRED, compare, inspect

ROOT = "slime-0.0.8-linux-x86_64"
MODULE = "share/slime/demo.slime"


def package(folder, compiler=b"small", *, omit=None, data=b"source", mode=0o644,
            stale=False, extra=None, dispatch=None):
    folder.mkdir(exist_ok=True)
    path = folder / f"{ROOT}.tar.gz"
    files = {key: b"example" for key in REQUIRED - {MANIFEST}}
    files[COMPILER] = compiler
    files[MODULE] = data
    if dispatch:
        files.update({"share/slime/" + key: value for key, value in dispatch.items()})
    if omit:
        del files[omit]
    manifest = "".join(f"{hashlib.sha256(files[key]).hexdigest()}  ./{key}\n"
                       for key in sorted(files, key=PurePosixPath))
    files[MANIFEST] = manifest.encode()
    if stale:
        files[COMPILER] += b"changed"
    with tarfile.open(path, "w:gz") as tar:
        for directory in sorted({parent for key in files for parent in PurePosixPath(key).parents}):
            item = tarfile.TarInfo(str(ROOT / directory))
            item.type = tarfile.DIRTYPE
            item.mode = 0o755
            tar.addfile(item)
        for key, value in files.items():
            item = tarfile.TarInfo(f"{ROOT}/{key}")
            item.size = len(value)
            item.mode = 0o755 if key == COMPILER else 0o644
            if key == MODULE:
                item.mode = mode
            tar.addfile(item, io.BytesIO(value))
        if extra:
            tar.addfile(extra)
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    path.with_name(path.name + ".sha256").write_text(f"{digest}  {path.name}\n")
    return path


class Comparison(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.compact = Path(tmp.name) / "compact"
        self.standard = package(Path(tmp.name) / "standard", b"standard")

    def test_compiler_only(self):
        report = compare(self.standard, package(self.compact))
        self.assertEqual(report["standard"]["compiler_bytes"], 8)
        self.assertEqual(report["compact"]["compiler_sha256"], hashlib.sha256(b"small").hexdigest())
        self.assertEqual(report["identical_payload_files"], len(REQUIRED) - 1)

    def test_common_drift_against_checkout(self):
        checkout = self.compact.parent / "checkout"
        client = "apps/dispatch/start.sh"
        score = "packages/dispatch_score/src/lib.slime"
        sources = {client: b"launch", score: b"rule"}
        for name, data in sources.items():
            path = checkout / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        (checkout / "apps/dispatch/example.files").write_text(f"{client}\n{score}\n")
        cargo = checkout / "Cargo.toml"
        cargo.write_text('[workspace.package]\nversion="0.0.8"\n')

        def pair(payload):
            normal = package(self.standard.parent, b"standard", dispatch=payload)
            small = package(self.compact, dispatch=payload)
            return compare(normal, small, checkout=checkout)

        self.assertEqual(pair(sources)["dispatch_checkout_files"], 2)
        for data in [{client: b"launch"}, {client: b"launch", score: b"old"},
                     {**sources, "apps/dispatch/stale": b"leftover"}]:
            with self.subTest(data=data), self.assertRaisesRegex(ValueError, "Dispatch checkout"):
                pair(data)
        (checkout / client).chmod(0o755)
        with self.assertRaisesRegex(ValueError, "Dispatch checkout"):
            pair(sources)
        cargo.write_text('[workspace.package]\nversion="0.0.9"\n')
        with self.assertRaisesRegex(ValueError, "archive version"):
            pair(sources)

    def test_payload_drift_even_when_both_manifests_pass(self):
        for changes, reason in [({"omit": MODULE}, "missing"), ({"data": b"modified"}, "changed"),
                                ({"mode": 0o755}, "changed")]:
            with self.subTest(changes=changes), self.assertRaisesRegex(ValueError, f"{reason} {MODULE}"):
                compare(self.standard, package(self.compact, **changes))

    def test_compiler_still_checked(self):
        for changes, reason in [({"stale": True}, "SHA256SUMS"), ({"omit": COMPILER}, COMPILER),
                                ({"compiler": b"standard"}, "not smaller")]:
            with self.subTest(changes=changes), self.assertRaisesRegex(ValueError, reason):
                compare(self.standard, package(self.compact, **changes))

    def test_sidecar(self):
        archive = package(self.compact)
        archive.with_name(archive.name + ".sha256").write_text("wrong")
        with self.assertRaisesRegex(ValueError, "adjacent checksum"):
            compare(self.standard, archive)

    def test_invalid_members(self):
        link = tarfile.TarInfo(f"{ROOT}/shortcut")
        link.type = tarfile.SYMTYPE
        link.linkname = COMPILER
        for extra, reason in [(link, "type"), (tarfile.TarInfo(f"{ROOT}/{MODULE}"), "duplicate"),
                              (tarfile.TarInfo(f"{ROOT}/../escape"), "unexpected path")]:
            with self.subTest(extra=extra), self.assertRaisesRegex(ValueError, reason):
                compare(self.standard, package(self.compact, extra=extra))

    def test_record_boundary_and_trailing_data(self):
        # Shift the last member to leave exactly one block in the record.
        with tarfile.open(self.standard) as tar:
            tar.getmembers()
            extra = (-tar.offset - tarfile.BLOCKSIZE) % tarfile.RECORDSIZE
        archive = package(self.compact, data=b"x" * (extra + 1))
        inspect(archive, "compact")
        raw = gzip.decompress(archive.read_bytes())
        for invalid in (raw[:-1], raw + b"\0", raw[:-1] + b"x"):
            archive.write_bytes(gzip.compress(invalid))
            sha = hashlib.sha256(archive.read_bytes()).hexdigest()
            archive.with_name(archive.name + ".sha256").write_text(f"{sha}  {archive.name}\n")
            with self.assertRaisesRegex(ValueError, "invalid tar end padding"):
                inspect(archive, "compact")

    def test_limits_are_exclusive(self):
        for profile, limit in LIMITS.items():
            with self.subTest(profile=profile), self.assertRaisesRegex(ValueError, str(limit)):
                with self.standard.open("r+b") as archive:
                    archive.truncate(limit)
                inspect(self.standard, profile)


if __name__ == "__main__":
    unittest.main()
