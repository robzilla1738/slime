"""Package exactly the five self-contained pages from a verified showcase build."""
from hashlib import sha256
from io import BytesIO
from pathlib import Path
import sys
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED

from compare import CLIENTS, SERVICES, manifest


def package(directory):
    entries = manifest(directory / "sizes.json")
    files = {"README.txt": Path(__file__).with_name("README.txt").read_bytes()}
    checksums = []
    for app in sorted(set(CLIENTS) - SERVICES):
        name = app + ".html"
        raw, digest, _ = entries[app, "client", name]
        content = (directory / name).read_bytes()
        if len(content) != raw or sha256(content).hexdigest() != digest:
            raise ValueError(f"{name} differs from the measured build")
        files[name] = content
        checksums.append(f"{digest}  {name}\n")
    files["SHA256SUMS"] = "".join(checksums).encode()
    archive = BytesIO()
    with ZipFile(archive, "w") as output:
        for name, data in files.items():
            entry = ZipInfo(name)
            entry.create_system = 3
            entry.external_attr = 0o100644 << 16
            output.writestr(entry, data, compress_type=ZIP_DEFLATED, compresslevel=9)
    with ZipFile(archive) as check:
        if check.namelist() != list(files) or any(check.read(k) != v for k, v in files.items()):
            raise ValueError("Offline archive failed round trip")
    for name in ("README.txt", "SHA256SUMS"):
        (directory / name).write_bytes(files[name])
    (directory / "Slime-offline-demos.zip").write_bytes(archive.getvalue())


if __name__ == "__main__":
    package(Path(sys.argv[1]))
