"""Audit standard and compact offline toolchains without installing or running them."""
import argparse
import gzip
import hashlib
import io
import json
import re
import tarfile
import tomllib
import zlib
from pathlib import Path, PurePosixPath

LIMITS = {"standard": 15 * 1024 * 1024, "compact": 10_000_000}
COMPILER = "bin/slime"
MANIFEST = "SHA256SUMS"
REQUIRED = {COMPILER, MANIFEST, "LICENSE", "share/slime/lib/libslime_net_ffi.a",
            "share/slime/skills/slime/SKILL.md", "share/slime/runtime/slime-rt-record/slime_runtime_record.c",
            "share/slime/runtime/slime-rt-c/slime_version.h", "share/slime/runtime/slime-rt-tasks/slime_tasks.c"}
REQUIRED.update(f"share/slime/runtime/slime-rt-desktop/{name}" for name in (
    "slime_desktop_v1.c", "slime_desktop_v1.h", "slime_cap_desktop.c", "slime_window_sdl.c",
    "slime_a11y_v1.c", "slime_a11y_v1.h", "slime_menu_macos.m", "slime_menu_macos.h",
    "fonts/DejaVuSans.ttf", "fonts/LICENSE.DejaVu",
))


def inspect(path, profile):
    limit = LIMITS[profile]
    if path.stat().st_size >= limit:
        raise ValueError(f"{profile} archive must be below {limit} bytes")
    root = path.name.removesuffix(".tar.gz")
    if not path.name.endswith(".tar.gz") or not re.fullmatch(
            r"slime-\d+\.\d+\.\d+(?:[+-][a-zA-Z0-9.+-]+)?-(?:linux|macos)-(?:arm64|x86_64)", root):
        raise ValueError(f"unexpected toolchain filename {path.name}")
    archive = path.read_bytes()
    checksum = hashlib.sha256(archive).hexdigest()
    if path.with_name(path.name + ".sha256").read_bytes() != f"{checksum}  {path.name}\n".encode():
        raise ValueError(f"{profile} adjacent checksum mismatch")

    files = {}
    directories = set()
    modes = {}
    sizes = {}
    with gzip.GzipFile(fileobj=io.BytesIO(archive)) as stream, tarfile.open(fileobj=stream, mode="r:") as tar:
        for member in tar:
            name = PurePosixPath(member.name)
            if (name.parts[:1] != (root,) or str(name) != member.name or ".." in name.parts
                    or any(ch in member.name for ch in "\r\n\\") or name.name.startswith("._")
                    or name.name == ".DS_Store"):
                raise ValueError(f"unexpected path {member.name!r}")
            key = str(name.relative_to(root))
            if key in modes:
                raise ValueError(f"duplicate member {key}")
            modes[key] = member.mode
            if member.isdir() and member.mode == 0o755 and member.size == 0:
                directories.add(key)
                continue
            if member.type != tarfile.REGTYPE or member.mode not in (0o644, 0o755) or member.size < 0:
                raise ValueError(f"unexpected type or mode for {key}")
            sizes[key] = member.size
            with tar.extractfile(member) as src:
                if key == MANIFEST:
                    manifest = src.read()
                else:
                    files[key] = hashlib.file_digest(src, "sha256").hexdigest()
        stream.seek(tar.offset)
        # tarfile writes two end blocks, then fills the last record. If just
        # one block is left in this record the second marker starts a new one.
        markers = 2 * tarfile.BLOCKSIZE
        padding = markers + (-(tar.offset + markers) % tarfile.RECORDSIZE)
        if stream.read(padding + 1) != bytes(padding):
            raise ValueError("invalid tar end padding")

    for key in sorted(modes):
        if str(PurePosixPath(key).parent) not in directories:
            raise ValueError(f"missing parent directory for {key}")
    for key in sorted(REQUIRED):
        if not sizes.get(key):
            raise ValueError(f"missing or empty {key}")
    if modes[COMPILER] != 0o755 or modes[MANIFEST] != 0o644:
        raise ValueError("wrong compiler or manifest mode")
    expected = "".join(f"{files[key]}  ./{key}\n" for key in sorted(files, key=PurePosixPath))
    if manifest != expected.encode():
        diff = set(expected.splitlines()) ^ set(manifest.decode(errors="replace").splitlines())
        raise ValueError(f"{profile} SHA256SUMS mismatch near {min(diff, default='ordering or newline')!r}")

    report = dict(archive_bytes=len(archive), archive_sha256=checksum, installed_bytes=sum(sizes.values()),
                  compiler_bytes=sizes[COMPILER], compiler_sha256=files.pop(COMPILER),
                  manifest_sha256=hashlib.sha256(manifest).hexdigest())
    return report, {key: (mode, files.get(key)) for key, mode in modes.items()}


def dispatch_sources(checkout, payload):
    """Check the installed example against the same source list used by staging."""
    listed = (checkout / "apps/dispatch/example.files").read_text().splitlines()
    if not listed or len(set(listed)) != len(listed):
        raise ValueError("empty or duplicate Dispatch source list")
    expected = {}
    for name in listed:
        rel = PurePosixPath(name)
        if (not name.startswith(("apps/dispatch/", "packages/dispatch_score/"))
                or str(rel) != name or ".." in rel.parts):
            raise ValueError(f"unexpected Dispatch source {name!r}")
        path = checkout / name
        if path.is_symlink() or not path.is_file():
            raise ValueError(f"missing Dispatch source {name}")
        mode = 0o755 if path.stat().st_mode & 0o111 else 0o644
        expected["share/slime/" + name] = (mode, hashlib.sha256(path.read_bytes()).hexdigest())
    actual = {key: value for key, value in payload.items() if value[1] is not None
              and key.startswith(("share/slime/apps/dispatch/", "share/slime/packages/dispatch_score/"))}
    for key in sorted(expected.keys() | actual.keys()):
        if actual.get(key) != expected.get(key):
            raise ValueError(f"Dispatch checkout mismatch at {key}")
    return len(expected)


def compare(standard, compact, *, checkout=None):
    if standard.name != compact.name:
        raise ValueError("toolchain filenames must match")
    normal, before = inspect(standard, "standard")
    small, after = inspect(compact, "compact")
    changes = []
    for key in sorted(before.keys() | after.keys()):
        if key not in before:
            changes.append(f"added {key}")
        elif key not in after:
            changes.append(f"missing {key}")
        elif before[key] != after[key]:
            changes.append(f"changed {key} ({'mode' if before[key][0] != after[key][0] else 'content'})")
    if changes:
        raise ValueError("compact payload differs\n" + "\n".join(changes))
    if small["compiler_bytes"] >= normal["compiler_bytes"]:
        raise ValueError("compact installed compiler is not smaller")
    report = dict(name=standard.name, standard=normal, compact=small, members=len(before),
                  identical_payload_files=sum(digest is not None for _, digest in before.values()))
    if checkout is not None:
        version = tomllib.loads((checkout / "Cargo.toml").read_text())["workspace"]["package"]["version"]
        if not re.fullmatch(r"slime-" + re.escape(version) + r"-(linux|macos)-(arm64|x86_64)\.tar\.gz", standard.name):
            raise ValueError("archive version differs from checkout")
        report["dispatch_checkout_files"] = dispatch_sources(checkout, before)
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("standard", type=Path)
    parser.add_argument("compact", type=Path)
    parser.add_argument("--checkout", type=Path, help="also match version and all installed Dispatch sources")
    args = parser.parse_args()
    try:
        print(json.dumps(compare(args.standard, args.compact, checkout=args.checkout), indent=2))
    except (ValueError, OSError, EOFError, tarfile.TarError, zlib.error) as error:
        parser.exit(1, f"toolchain comparison failed: {error}\n")
