"""Check an offline kit against its manifest and the checkout that supplied its runtime."""

import hashlib
import json
import sys
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]


def digest(data):
    return hashlib.sha256(data).hexdigest()


def inspect(archive):
    size = archive.stat().st_size
    assert 0 < size < 10_000_000, size
    checksum = digest(archive.read_bytes())
    assert Path(str(archive) + ".sha256").read_text() == f"{checksum}  {archive.name}\n"
    if archive.name.endswith(".tar.xz"):
        prefix, mode = archive.name.removesuffix(".tar.xz"), "r:xz"
    elif archive.name.endswith(".tar.gz"):
        prefix, mode = archive.name.removesuffix(".tar.gz"), "r:gz"
    else:
        raise ValueError(f"expected a .tar.xz or .tar.gz SDK: {archive.name}")
    hashes = {}
    metadata = {}
    with tarfile.open(archive, mode) as bundle:
        for entry in bundle:
            if entry.isdir():
                continue
            name = Path(entry.name).relative_to(prefix).as_posix()
            assert entry.isfile() and name not in hashes and ".." not in Path(name).parts, name
            payload = bundle.extractfile(entry).read()
            hashes[name] = digest(payload)
            if name in ("files.sha256", "revision", "share/slime/lens/archive.sha256"):
                metadata[name] = payload.decode()
    manifest = hashes.pop("files.sha256")
    assert metadata["files.sha256"] == "".join(
        f"{hashes[name]}  ./{name}\n" for name in sorted(hashes)
    )
    revision = metadata["revision"].strip()
    assert len(revision) == 40 and int(revision, 16) and f"-{revision[:12]}-" in prefix
    clap = ROOT / "runtime/slime-rt-clap"
    headers = sorted((clap / "include").rglob("*.h"))
    assert headers
    for file in [
        *headers, clap / "slime_clap_shim.c", clap / "slime_clap_hotswap.h", clap / "LICENSE.clap",
        ROOT / "skills/slime/SKILL.md", ROOT / "runtime/slime-rt-web/slime_compute.d.mts",
        ROOT / "examples/dsp_cartridge/src/main.slime",
    ]:
        assert hashes["share/slime/" + file.relative_to(ROOT).as_posix()] == digest(file.read_bytes()), file
    lens = None
    if prefix.endswith("-linux-x86_64"):
        lens = hashes["share/slime/lens/lens-embed.tar.gz"]
        assert metadata["share/slime/lens/archive.sha256"].strip() == lens
        assert hashes["share/slime/lens/public-pin.json"] == digest((ROOT / "bench/v03/w8/public-pin.json").read_bytes())
    else:
        assert prefix.endswith("-macos-arm64")
    return dict(archive=archive.name, bytes=size, sha256=checksum, revision=revision,
                compiler=hashes["bin/slime"], manifest=manifest, files=len(hashes),
                clapHeaders=len(headers), lens=lens)


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) < 2:
        sys.exit("usage: python3 -B check-kit.py ARCHIVE.tar.{xz,gz} ...")
    for arg in sys.argv[1:]:
        print(json.dumps(inspect(Path(arg))))
