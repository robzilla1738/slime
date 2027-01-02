"""Independent adversarial review tests for helium-dist-e2b (X03 & Q09)."""

from __future__ import annotations

import gzip
import hashlib
import io
import json
import lzma
import os
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "tools" / "dist"))

import desktop_installers as di  # noqa: E402


def _ar_archive(members: list[tuple[str, bytes]]) -> bytes:
    chunks = [b"!<arch>\n"]
    for name, data in members:
        hdr = (
            f"{name:<16}"
            f"{'0':<12}"
            f"{'0':<6}"
            f"{'0':<6}"
            f"{'100644':<8}"
            f"{len(data):<10}"
            "`\n"
        ).encode("ascii")
        chunks.append(hdr)
        chunks.append(data)
        if len(data) % 2 == 1:
            chunks.append(b"\n")
    return b"".join(chunks)


def _tar_gz_with_member(info: tarfile.TarInfo, payload: bytes = b"") -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tf:
        if info.isfile():
            info.size = len(payload)
            tf.addfile(info, io.BytesIO(payload))
        else:
            tf.addfile(info)
    return buf.getvalue()


def _tar_xz_simple(entries: dict[str, bytes]) -> bytes:
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w:") as tf:
        for name, data in entries.items():
            info = tarfile.TarInfo(name=name)
            info.size = len(data)
            info.mode = 0o755 if name.endswith("/demo") else 0o644
            tf.addfile(info, io.BytesIO(data))
    return lzma.compress(raw.getvalue())


def _ctrl_tar_gz(app_id: str = "dev.slime.adv", slug: str = "adv", version: str = "0.1.0") -> bytes:
    ctrl = (
        f"Package: {slug}\n"
        f"Version: {version}\n"
        "Architecture: amd64\n"
        "Maintainer: Test <test@example.com>\n"
        f"X-Slime-App-Id: {app_id}\n"
        "Description: Adv\n"
    ).encode("utf-8")
    ti = tarfile.TarInfo("./control")
    ti.mode = 0o644
    return _tar_gz_with_member(ti, ctrl)


def _valid_spec() -> di.AppSpec:
    return di.AppSpec(
        key="adv",
        source_rel=".",
        name="Adv",
        app_id="dev.slime.adv",
        slug="adv",
        categories="Utility;",
    )


class HeliumReviewDistTests(unittest.TestCase):
    def test_deb_tar_compression_rejects_unknown_and_accepts_xz(self) -> None:
        with self.assertRaises(tarfile.ReadError):
            di._open_deb_tar("data.tar.lz4", b"not-lz4")
        with self.assertRaises(tarfile.ReadError):
            di._open_deb_tar("data.tar.bz2", b"not-bz2")
        with self.assertRaises(tarfile.ReadError):
            di._open_deb_tar("data.tar", b"plain")
        with self.assertRaises((lzma.LZMAError, tarfile.ReadError)):
            di._open_deb_tar("data.tar.xz", b"not-valid-xz")
        zst_errs: list[type[BaseException]] = [OSError, ValueError, tarfile.ReadError]
        try:
            from compression.zstd import ZstdError  # type: ignore[import-not-found]
            zst_errs.append(ZstdError)
        except ImportError:
            pass
        with self.assertRaises(tuple(zst_errs)):
            di._open_deb_tar("data.tar.zst", b"not-valid-zst")

        xz = _tar_xz_simple({"./usr/bin/adv": b"hello"})
        with di._open_deb_tar("data.tar.xz", xz) as tf:
            self.assertEqual(tf.extractfile("./usr/bin/adv").read(), b"hello")

        with tempfile.TemporaryDirectory() as td:
            deb = Path(td) / "bad_lz4.deb"
            deb.write_bytes(
                _ar_archive([
                    ("debian-binary", b"2.0\n"),
                    ("control.tar.gz", _ctrl_tar_gz()),
                    ("data.tar.lz4", b"junk"),
                ])
            )
            res = di.verify_deb(deb, "dev.slime.adv", "adv", "0.1.0")
            self.assertFalse(res["ok"])
            self.assertTrue(any("unexpected ar members" in e for e in res["errors"]))

    def test_corrupt_ar_headers_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            bad_magic = Path(td) / "m.deb"
            bad_magic.write_bytes(b"NOT_AR")
            with self.assertRaises(ValueError):
                di.parse_ar_members(bad_magic)

            trunc_hdr = Path(td) / "th.deb"
            trunc_hdr.write_bytes(b"!<arch>\nshort")
            with self.assertRaises(ValueError):
                di.parse_ar_members(trunc_hdr)

            bad_trailer = Path(td) / "tr.deb"
            bad_trailer.write_bytes(b"!<arch>\n" + b"a" * 58 + b"XX")
            with self.assertRaises(ValueError):
                di.parse_ar_members(bad_trailer)

            trunc_body = Path(td) / "tb.deb"
            hdr = f"{'debian-binary':<16}{'0':<12}{'0':<6}{'0':<6}{'100644':<8}{'99':<10}`\n".encode("ascii")
            trunc_body.write_bytes(b"!<arch>\n" + hdr + b"2.0\n")
            with self.assertRaises(ValueError):
                di.parse_ar_members(trunc_body)

    def test_rehearse_linux_deb_blocks_tar_traversal_symlinks_and_devices(self) -> None:
        spec = _valid_spec()
        parent = tarfile.TarInfo("../escape.txt")
        parent.type = tarfile.REGTYPE
        absolute = tarfile.TarInfo("/tmp/slime_abs_escape.txt")
        absolute.type = tarfile.REGTYPE
        symlink_out = tarfile.TarInfo("./usr/bin/link")
        symlink_out.type = tarfile.SYMTYPE
        symlink_out.linkname = "../../../../etc/passwd"
        chr_dev = tarfile.TarInfo("./usr/bin/dev0")
        chr_dev.type = tarfile.CHRTYPE
        chr_dev.devmajor = 1
        chr_dev.devminor = 3

        cases = [
            ("dotdot", parent, b"owned"),
            ("absolute", absolute, b"owned"),
            ("symlink_escape", symlink_out, b""),
            ("char_device", chr_dev, b""),
        ]
        for label, info, payload in cases:
            with self.subTest(case=label):
                with tempfile.TemporaryDirectory() as td:
                    root = Path(td)
                    deb = root / f"{label}.deb"
                    deb.write_bytes(
                        _ar_archive([
                            ("debian-binary", b"2.0\n"),
                            ("control.tar.gz", _ctrl_tar_gz()),
                            ("data.tar.gz", _tar_gz_with_member(info, payload)),
                        ])
                    )
                    escaped = root / "escape.txt"
                    with self.assertRaises((tarfile.FilterError, tarfile.TarError, ValueError, OSError)):
                        di._rehearse_linux_deb(spec, deb, root / "rehearse")
                    self.assertFalse(escaped.exists(), f"{label} escaped destination root")

    def test_deterministic_tar_gz_entries_independent_of_mtime_and_order(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d1 = Path(td) / "a"
            d2 = Path(td) / "b"
            d1.mkdir()
            d2.mkdir()
            f1a = d1 / "libalpha.so.1.sym"
            f1b = d1 / "libbeta.so.1.sym"
            f2a = d2 / "libalpha.so.1.sym"
            f2b = d2 / "libbeta.so.1.sym"
            f1a.write_bytes(b"ALPHA")
            f1b.write_bytes(b"BETA")
            f2a.write_bytes(b"ALPHA")
            f2b.write_bytes(b"BETA")
            os.utime(f1a, (1000, 1000))
            os.utime(f1b, (2000, 2000))
            os.utime(f2a, (1700000000, 1700000000))
            os.utime(f2b, (1800000000, 1800000000))

            out1 = Path(td) / "out1.tar.gz"
            out2 = Path(td) / "out2.tar.gz"
            di._write_deterministic_tar_gz_entries(
                [("libbeta.so.1.sym", f1b), ("libalpha.so.1.sym", f1a)], out1
            )
            di._write_deterministic_tar_gz_entries(
                [("libalpha.so.1.sym", f2a), ("libbeta.so.1.sym", f2b)], out2
            )
            self.assertEqual(out1.read_bytes(), out2.read_bytes())

    def test_upgrade_ld_library_path_hygiene_and_rollback(self) -> None:
        spec = _valid_spec()
        script = (
            "#!/usr/bin/env python3\n"
            "import os, sys\n"
            "if os.environ.get('SLIME_GRANT_DESKTOP') == '0':\n"
            "    sys.stderr.write('permission denied\\n')\n"
            "    sys.exit(1)\n"
            "ld = os.environ.get('LD_LIBRARY_PATH', '')\n"
            "ver = '{ver}'\n"
            "if ver == '0.1.1' and 'root/usr/lib/adv' in ld:\n"
            "    sys.stderr.write('stale 0.1.0 LD_LIBRARY_PATH leaked: ' + ld + '\\n')\n"
            "    sys.exit(2)\n"
            "if ver == '0.1.1' and 'upgrade_011/usr/lib/adv' not in ld:\n"
            "    sys.stderr.write('missing 0.1.1 LD_LIBRARY_PATH: ' + ld + '\\n')\n"
            "    sys.exit(3)\n"
            "print(ver)\n"
        )

        def make_deb(path: Path, ver: str) -> None:
            buf = io.BytesIO()
            with tarfile.open(fileobj=buf, mode="w:gz") as tf:
                exe = script.format(ver=ver).encode("utf-8")
                ti = tarfile.TarInfo("./usr/lib/adv/adv")
                ti.size = len(exe)
                ti.mode = stat.S_IRWXU | stat.S_IRGRP | stat.S_IXGRP | stat.S_IROTH | stat.S_IXOTH
                tf.addfile(ti, io.BytesIO(exe))
                lib = b"dummy"
                lti = tarfile.TarInfo("./usr/lib/adv/libver.so.1")
                lti.size = len(lib)
                lti.mode = 0o644
                tf.addfile(lti, io.BytesIO(lib))
            path.write_bytes(
                _ar_archive([
                    ("debian-binary", b"2.0\n"),
                    ("control.tar.gz", _ctrl_tar_gz(version=ver)),
                    ("data.tar.gz", buf.getvalue()),
                ])
            )

        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            d0 = root / "adv_0.1.0.deb"
            d1 = root / "adv_0.1.1.deb"
            make_deb(d0, "0.1.0")
            make_deb(d1, "0.1.1")
            rep = di._rehearse_linux_deb(spec, d0, root / "rehearse", upgrade_deb_path=d1)
            self.assertTrue(rep["offline_restart_ok"], rep)
            self.assertTrue(rep["permission_revocation_ok"], rep)
            self.assertTrue(rep["upgrade_ok"], rep)
            self.assertTrue(rep["anti_downgrade_rejected"], rep)
            self.assertTrue(rep["rollback_ok"], rep)
            self.assertTrue(rep["uninstall_ok"], rep)
            self.assertTrue(rep["user_docs_intact"], rep)

    def test_public_pin_matches_repo_and_10mb_limit_intact(self) -> None:
        pin = json.loads((ROOT / "bench/v03/w8/public-pin.json").read_text(encoding="utf-8"))
        for rel, want in pin["files"].items():
            got = hashlib.sha256((ROOT / rel).read_bytes()).hexdigest()
            self.assertEqual(got, want, f"SHA-256 mismatch for {rel}")
        pack_src = (ROOT / "tools/dist/pack_archive.py").read_text(encoding="utf-8")
        self.assertIn('args.kind == "sdk" and size >= 10_000_000', pack_src)


if __name__ == "__main__":
    unittest.main()
