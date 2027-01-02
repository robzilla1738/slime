"""Create a sorted tar archive without extended attributes or build-host identities."""
import argparse
import gzip
import hashlib
import pathlib
import shutil
import subprocess
import tarfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("kind", choices=("sdk", "toolchain", "symbols", "clang"))
parser.add_argument("root", type=pathlib.Path)
parser.add_argument("epoch", type=int)
parser.add_argument("archive_path", type=pathlib.Path)
parser.add_argument("encoder", nargs="?", default="")
args = parser.parse_args()
root, epoch, archive_path = args.root, args.epoch, args.archive_path
xz = archive_path.name.endswith(".tar.xz")
if xz:
    if args.kind != "sdk" or args.encoder:
        parser.error("XZ is for offline SDKs and cannot use an external gzip encoder")
    import lzma
elif not archive_path.name.endswith(".tar.gz"):
    parser.error("expected a .tar.gz archive or a .tar.xz SDK")
prefix = root.name
manifest = root / {"sdk": "files.sha256", "toolchain": "SHA256SUMS", "symbols": "symbols.sha256", "clang": "clang.sha256"}[args.kind]
files = []
for p in sorted(root.rglob("*")):
    if p.is_symlink() or not (p.is_dir() or p.is_file()):
        raise SystemExit(f"unsupported distribution member: {p}")
    if p.name.startswith("._") or p.name == ".DS_Store" or any(c in p.name for c in "\n\r\\"):
        raise SystemExit(f"unexpected distribution member: {p}")
    if p.is_file() and p != manifest:
        files.append(p)
first_copy = {}
order = {}
with manifest.open("w", newline="\n") as fh:
    for p in files:
        digest = hashlib.sha256(p.read_bytes()).hexdigest()
        order[p] = first_copy.setdefault(digest, p)
        rel = "./" + p.relative_to(root).as_posix()
        fh.write(f"{digest}  {rel}\n")

# Keep copies of the same source (e.g. the bundled package's std) within
# DEFLATE's 32 KiB window. Each remains an independently editable file.
all_entries = sorted(root.rglob("*"), key=lambda p: (not p.is_dir(), order.get(p, p), p))
tar_path = archive_path.with_suffix("")
with tarfile.open(tar_path, mode="w", format=tarfile.GNU_FORMAT) as tf:
    def add_path(p, arcname):
        st = p.lstat()
        info = tarfile.TarInfo(arcname)
        info.uid = 0
        info.gid = 0
        info.uname = ""
        info.gname = ""
        info.mtime = epoch
        if p.is_dir():
            info.type = tarfile.DIRTYPE
            info.mode = 0o755
            tf.addfile(info)
        else:
            info.type = tarfile.REGTYPE
            info.mode = 0o755 if (st.st_mode & 0o111) else 0o644
            info.size = st.st_size
            with p.open("rb") as fh:
                tf.addfile(info, fh)
    add_path(root, prefix)
    for p in all_entries:
        add_path(p, f"{prefix}/{p.relative_to(root).as_posix()}")
if xz:
    # The standard XZ x86 filter normalizes relative calls for compression.
    # Select by payload, so a non-x86 host can reproduce and extract the kit.
    filters = [{"id": lzma.FILTER_LZMA2, "preset": 9 | lzma.PRESET_EXTREME}]
    if prefix.endswith("-linux-x86_64"):
        filters.insert(0, {"id": lzma.FILTER_X86})
    with tar_path.open("rb") as src, lzma.open(archive_path, "wb", format=lzma.FORMAT_XZ, filters=filters) as dst:
        shutil.copyfileobj(src, dst)
elif args.encoder:
    subprocess.run([args.encoder, tar_path, archive_path], check=True)
else:
    with tar_path.open("rb") as src, archive_path.open("wb") as raw:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0, compresslevel=9) as gz:
            shutil.copyfileobj(src, gz)

decode = lzma.open if xz else gzip.open
with tar_path.open("rb") as src, decode(archive_path, "rb") as decoded:
    while True:
        block = src.read(1 << 20)
        if decoded.read(1 << 20) != block:
            raise SystemExit(f"archive failed {archive_path.suffix} round trip")
        if not block:
            break

digest = hashlib.sha256(archive_path.read_bytes()).hexdigest()
(archive_path.parent / f"{archive_path.name}.sha256").write_text(f"{digest}  {archive_path.name}\n")
size = archive_path.stat().st_size
print(f"Built {archive_path} ({size} bytes, sha256={digest})")
if args.kind == "sdk" and size >= 10_000_000:
    raise SystemExit(f"ERROR: offline kit exceeds 10 MB decimal budget: {size} bytes")
