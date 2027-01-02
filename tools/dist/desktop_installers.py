#!/usr/bin/env python3
"""X03 desktop installer packager, origin verifier, byte reporter, and local rollback rehearsaler.

Packages Notes (`apps/notes`) and Dispatch (`apps/dispatch/desktop/linux`) with split debug
symbols, preserved licenses, per-app identity isolation (`SLIME_DESKTOP_APP_ID`), platform-standard
origin verification, separate byte reporting (installed, compressed, library, debug), and a
disposable local lifecycle rehearsal (fresh install, menu launch, offline restart, permission
revocation, upgrade, anti-downgrade check, rollback, and uninstall preserving user documents).

Never publishes artifacts or mutates host system directories (`/Applications`, `/usr`).
"""

from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import json
import lzma
import os
import plistlib
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
FIVE_MB_BYTES = 5_000_000
COLD_START_LIMIT_MS = 150.0
HOST_PATH_MARKERS = (b"/Users/", b"/home/", b"C:\\Users\\", b"/private/var/folders/")
DEBUG_SUFFIXES = (".debug", ".dsym", ".pdb", ".dwo")


@dataclass(frozen=True)
class AppSpec:
    key: str
    source_rel: str
    name: str
    app_id: str
    slug: str
    categories: str


APPS: dict[str, AppSpec] = {
    "notes": AppSpec(
        key="notes",
        source_rel="apps/notes",
        name="Notes",
        app_id="dev.slime.notes",
        slug="notes",
        categories="Utility;TextEditor;",
    ),
    "dispatch": AppSpec(
        key="dispatch",
        source_rel="apps/dispatch/desktop/linux",
        name="Dispatch",
        app_id="dev.slime.dispatch",
        slug="dispatch",
        categories="Utility;",
    ),
}


def sanitize_state_id(app_id: str) -> str:
    """Maps a reverse-DNS app ID to the `[A-Za-z0-9_-]` form used by `SLIME_DESKTOP_APP_ID`.

    Matches `crates/slime-cli/src/package.rs::sanitize_state_id`: appends a deterministic
    8-hex-char SHA-256 suffix whenever truncation (> 48 chars) or non-dot collapsing could
    alias two distinct app IDs.
    """
    out: list[str] = []
    prev_dash = False
    collapsed_non_dot = False
    for ch in app_id:
        if ch.isascii() and (ch.isalnum() or ch == "_"):
            out.append(ch)
            prev_dash = False
        elif ch == "-":
            collapsed_non_dot = True
            out.append(ch)
            prev_dash = False
        else:
            if ch != "." or not out or prev_dash:
                collapsed_non_dot = True
            if out and not prev_dash:
                out.append("-")
                prev_dash = True
    if out and out[-1] == "-":
        collapsed_non_dot = True
    cleaned = "".join(out).rstrip("-")
    if not cleaned:
        raise ValueError(f"cannot sanitize app id: {app_id!r}")
    if len(cleaned) > 48 or collapsed_non_dot:
        digest = hashlib.sha256(app_id.encode("utf-8")).hexdigest()[:8]
        prefix = cleaned[:39].rstrip("-") or "app"
        return f"{prefix}-{digest}"
    return cleaned


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def parse_semver(version: str) -> tuple[tuple[int, ...], tuple[str, ...]]:
    """Parses dotted numeric core + optional prerelease identifiers (ignoring `+build`)."""
    no_build = version.split("+", 1)[0]
    if "-" in no_build:
        core_str, pre_str = no_build.split("-", 1)
        pre = tuple(pre_str.split("."))
        if not pre or any(not p for p in pre):
            raise ValueError(f"invalid prerelease in version: {version!r}")
    else:
        core_str, pre = no_build, ()
    parts = core_str.split(".")
    if not parts or not all(p.isdigit() for p in parts):
        raise ValueError(f"unsupported version format for ordering: {version!r}")
    nums = [int(p) for p in parts]
    while len(nums) > 1 and nums[-1] == 0:
        nums.pop()
    return tuple(nums), pre


def compare_versions(a: str, b: str) -> int:
    """SemVer precedence: -1 if a < b, 0 if a == b, +1 if a > b."""
    core_a, pre_a = parse_semver(a)
    core_b, pre_b = parse_semver(b)
    if core_a != core_b:
        return -1 if core_a < core_b else 1
    if not pre_a and not pre_b:
        return 0
    if not pre_a:
        return 1
    if not pre_b:
        return -1
    for id_a, id_b in zip(pre_a, pre_b):
        if id_a == id_b:
            continue
        a_num, b_num = id_a.isdigit(), id_b.isdigit()
        if a_num and b_num:
            return -1 if int(id_a) < int(id_b) else 1
        if a_num != b_num:
            return -1 if a_num else 1
        return -1 if id_a < id_b else 1
    if len(pre_a) != len(pre_b):
        return -1 if len(pre_a) < len(pre_b) else 1
    return 0


def parse_version_tuple(version: str) -> tuple[int, ...]:
    """Parses normalized numeric dotted version core."""
    return parse_semver(version)[0]


def _elf_has_debug_sections(data: bytes) -> bool:
    if len(data) < 64 or data[:4] != b"\x7fELF" or data[4] != 2 or data[5] != 1:
        return False
    e_shoff = int.from_bytes(data[40:48], "little")
    e_shentsize = int.from_bytes(data[58:60], "little")
    e_shnum = int.from_bytes(data[60:62], "little")
    e_shstrndx = int.from_bytes(data[62:64], "little")
    if e_shentsize < 64 or e_shstrndx >= e_shnum:
        return False
    shstr_hdr = e_shoff + e_shstrndx * e_shentsize
    if shstr_hdr + 40 > len(data):
        return False
    shstr_off = int.from_bytes(data[shstr_hdr + 24 : shstr_hdr + 32], "little")
    shstr_sz = int.from_bytes(data[shstr_hdr + 32 : shstr_hdr + 40], "little")
    shstr = data[shstr_off : shstr_off + shstr_sz]
    for i in range(e_shnum):
        hdr = e_shoff + i * e_shentsize
        if hdr + 4 > len(data):
            return False
        sh_name = int.from_bytes(data[hdr : hdr + 4], "little")
        end = shstr.find(b"\x00", sh_name)
        name = shstr[sh_name:] if end == -1 else shstr[sh_name:end]
        if name.startswith(b".debug_"):
            return True
    return False


def _elf_needed(path: Path) -> list[str]:
    """Reads `DT_NEEDED` entries from a real ELF without executing it."""
    data = path.read_bytes()
    if data[:4] != b"\x7fELF":
        return []
    tool = shutil.which("llvm-objdump") or shutil.which("objdump")
    if tool:
        proc = subprocess.run([tool, "-p", str(path)], capture_output=True, text=True, env={**os.environ, "LC_ALL": "C"})
        if proc.returncode == 0:
            return [line.strip().split(None, 1)[1].strip() for line in proc.stdout.splitlines() if line.strip().startswith("NEEDED ")]
    if shutil.which("readelf"):
        proc = subprocess.run(["readelf", "-d", str(path)], capture_output=True, text=True, env={**os.environ, "LC_ALL": "C"})
        if proc.returncode == 0:
            deps: list[str] = []
            for line in proc.stdout.splitlines():
                m = re.search(r"\(NEEDED\).*\[([^\]]+)\]", line)
                if m:
                    deps.append(m.group(1))
            return deps
    return []


def ensure_no_debug_payloads(root: Path) -> list[str]:
    """Returns any leaked debug symbol files/directories found inside an installed tree."""
    leaks: list[str] = []
    for entry in root.rglob("*"):
        name_lower = entry.name.lower()
        if any(name_lower.endswith(sfx) for sfx in DEBUG_SUFFIXES):
            leaks.append(str(entry.relative_to(root)))
    return sorted(leaks)


def ensure_no_host_paths_bytes(data: bytes) -> list[str]:
    """Checks bytes for leaked local build-host directory prefixes (allowing upstream AccessKit CI paths)."""
    scrubbed = data.replace(b"/Users/runner/", b"/UPSTREAM_CI/")
    hits: list[str] = []
    for marker in HOST_PATH_MARKERS:
        if marker in scrubbed:
            hits.append(marker.decode("ascii", errors="replace"))
    return hits


def ensure_no_host_paths(binary: Path) -> list[str]:
    """Checks a shipping binary or small script for leaked build-host directory prefixes."""
    return ensure_no_host_paths_bytes(binary.read_bytes())


def parse_ar_members(deb_path: Path) -> list[tuple[str, bytes]]:
    raw = deb_path.read_bytes()
    if not raw.startswith(b"!<arch>\n"):
        raise ValueError(f"{deb_path} is not a valid ar archive")
    pos = 8
    members: list[tuple[str, bytes]] = []
    while pos < len(raw):
        if pos + 60 > len(raw):
            raise ValueError(f"truncated ar header in {deb_path}")
        hdr = raw[pos : pos + 60]
        if hdr[58:60] != b"`\n":
            raise ValueError(f"corrupt ar trailer in {deb_path}")
        name = hdr[:16].decode("ascii").strip().rstrip("/")
        size = int(hdr[48:58].decode("ascii").strip())
        pos += 60
        if pos + size > len(raw):
            raise ValueError(f"truncated ar member {name} in {deb_path}")
        members.append((name, raw[pos : pos + size]))
        pos += size + (size % 2)
    return members


ALLOWED_CONTROL_MEMBERS = frozenset({"control.tar.gz", "control.tar.xz", "control.tar.zst"})
ALLOWED_DATA_MEMBERS = frozenset({"data.tar.gz", "data.tar.xz", "data.tar.zst"})


def _open_deb_tar(name: str, data: bytes) -> tarfile.TarFile:
    if name.endswith(".gz"):
        return tarfile.open(fileobj=io.BytesIO(gzip.decompress(data)), mode="r:")
    if name.endswith(".xz"):
        return tarfile.open(fileobj=io.BytesIO(lzma.decompress(data)), mode="r:")
    if name.endswith(".zst"):
        try:
            from compression import zstd as _stdlib_zstd  # type: ignore[import-not-found]
        except ImportError:
            _stdlib_zstd = None
        if _stdlib_zstd is not None:
            raw = _stdlib_zstd.decompress(data)
        elif shutil.which("zstd"):
            proc = subprocess.run(["zstd", "-dc"], input=data, capture_output=True)
            if proc.returncode != 0:
                msg = proc.stderr.decode("utf-8", "replace").strip()
                raise tarfile.ReadError(f"zstd decompression failed for {name}: {msg}")
            raw = proc.stdout
        else:
            raise tarfile.ReadError(f"cannot decompress {name}: neither Python compression.zstd nor zstd CLI is available")
        return tarfile.open(fileobj=io.BytesIO(raw), mode="r:")
    raise tarfile.ReadError(f"unsupported .deb tar member compression: {name}")


def _open_deb_member_tar(
    deb_path: Path, name: str, data: bytes, *, is_control: bool
) -> tarfile.TarFile:
    if name.endswith(".zst") and not shutil.which("zstd"):
        try:
            from compression import zstd as _stdlib_zstd  # type: ignore[import-not-found]
        except ImportError:
            _stdlib_zstd = None
        if _stdlib_zstd is None and shutil.which("dpkg-deb"):
            flag = "--ctrl-tarfile" if is_control else "--fsys-tarfile"
            proc = subprocess.run(["dpkg-deb", flag, str(deb_path)], capture_output=True)
            if proc.returncode != 0:
                msg = proc.stderr.decode("utf-8", "replace").strip()
                raise tarfile.ReadError(f"dpkg-deb {flag} failed for {deb_path}: {msg}")
            return tarfile.open(fileobj=io.BytesIO(proc.stdout), mode="r:")
    return _open_deb_tar(name, data)


def classify_installed_tree(root: Path, slug: str, app_rel_exe: str | None = None) -> dict[str, int]:
    """Partitions regular files in an installed app tree into exhaustive non-overlapping buckets."""
    app_binary = 0
    library = 0
    resource = 0
    metadata = 0
    for p in sorted(root.rglob("*")):
        if p.is_symlink() or not p.is_file():
            continue
        rel = p.relative_to(root).as_posix()
        size = p.stat().st_size
        name_lower = p.name.lower()
        is_lib = (
            ".dylib" in name_lower
            or ".so." in name_lower
            or name_lower.endswith(".so")
            or name_lower.endswith(".dll")
            or "/Frameworks/" in f"/{rel}"
        )
        is_meta = (
            name_lower in {
                "info.plist",
                "pkginfo",
                "thirdpartynotices.txt",
                "copyright",
                "coderesources",
                "control",
                "apprun",
            }
            or "/_CodeSignature/" in f"/{rel}"
            or name_lower.endswith(".desktop")
            or (rel.startswith("usr/share/doc/"))
        )
        is_exe = (app_rel_exe is not None and rel == app_rel_exe) or (
            app_rel_exe is None
            and (
                rel == f"Contents/MacOS/{slug}"
                or rel == f"usr/lib/{slug}/{slug}"
                or (rel == f"usr/bin/{slug}" and not (root / f"usr/lib/{slug}/{slug}").exists())
                or name_lower == f"{slug}.exe"
            )
        )
        if is_exe:
            app_binary += size
        elif is_lib:
            library += size
        elif is_meta:
            metadata += size
        else:
            resource += size
    installed = app_binary + library + resource + metadata
    return {
        "installed_bytes": installed,
        "app_binary_bytes": app_binary,
        "library_bytes": library,
        "resource_bytes": resource,
        "metadata_bytes": metadata,
    }


def make_byte_report(
    installed_parts: dict[str, int],
    compressed_bytes: int,
    debug_bytes: int,
) -> dict[str, Any]:
    total = (
        installed_parts["app_binary_bytes"]
        + installed_parts["library_bytes"]
        + installed_parts["resource_bytes"]
        + installed_parts["metadata_bytes"]
    )
    if total != installed_parts["installed_bytes"]:
        raise ValueError("byte breakdown conservation invariant violated")
    return {
        "installed_bytes": total,
        "compressed_bytes": compressed_bytes,
        "app_binary_bytes": installed_parts["app_binary_bytes"],
        "library_bytes": installed_parts["library_bytes"],
        "resource_bytes": installed_parts["resource_bytes"],
        "metadata_bytes": installed_parts["metadata_bytes"],
        "debug_bytes": debug_bytes,
        "under_5mb_installed": total < FIVE_MB_BYTES,
    }


LINUX_SYSTEM_LIB_PREFIXES = (
    "ld-linux", "ld-musl-", "libc.so.", "libm.so.", "libpthread.so.", "libdl.so.",
    "librt.so.", "libresolv.so.", "libutil.so.", "libnsl.so.", "libanl.so.",
    "libcrypt.so.", "libmvec.so.", "libgcc_s.so.", "libstdc++.so.", "libGL.so.",
    "libGLX.so.", "libGLdispatch.so.", "libEGL.so.", "libGLESv2.so.", "libOpenGL.so.",
    "libvulkan.so.", "libdrm.so.", "libgbm.so.", "libwayland-", "libX11", "libxcb",
    "libXext.so.", "libXau.so.", "libXdmcp.so.", "libXcursor.so.", "libXfixes.so.",
    "libXi.so.", "libXrandr.so.", "libXrender.so.", "libXss.so.", "libXtst.so.",
    "libXinerama.so.", "libXdamage.so.", "libXcomposite.so.", "libxkbcommon",
    "libdbus-1.so.", "libsystemd.so.", "libudev.so.", "libasound.so.", "libpulse",
    "libpipewire", "libjack.so.", "libsndio.so.", "libnss_",
)


def check_linux_dep_closure(lib_names: set[str], needed_by_lib: dict[str, list[str]]) -> list[str]:
    """Verifies bundled Linux desktop libraries satisfy transitive deps (explicitly HarfBuzz)."""
    issues: list[str] = []
    if any(n.startswith("libSDL3_ttf.so") for n in lib_names):
        if not any(n.startswith("libharfbuzz.so") for n in lib_names):
            issues.append("missing transitive Linux dependency libharfbuzz.so* required by libSDL3_ttf")
    for owner, deps in sorted(needed_by_lib.items()):
        for dep in deps:
            if dep.startswith(LINUX_SYSTEM_LIB_PREFIXES):
                continue
            if dep not in lib_names:
                issues.append(f"unresolved transitive dependency `{dep}` required by `{owner}`")
    return issues


def _has_exact_env_assignment(text: str, key: str, value: str) -> bool:
    pat = re.compile(
        rf"""(?:^|[\s;&])(?:export\s+)?{re.escape(key)}=(?:{re.escape(value)}|"{re.escape(value)}"|'{re.escape(value)}')(?=$|[\s;&])"""
    )
    for raw_line in text.splitlines():
        line = raw_line.lstrip()
        if not line or line.startswith("#"):
            continue
        if pat.search(line):
            return True
    return False


def verify_deb(deb_path: Path, expected_id: str, expected_slug: str, expected_version: str) -> dict[str, Any]:
    """Validates a Debian `.deb` package structurally, checking ELF closure, permissions, and identity."""
    errors: list[str] = []
    members = parse_ar_members(deb_path)
    names = [m[0] for m in members]
    if (
        len(names) < 3
        or names[0] != "debian-binary"
        or names[1] not in ALLOWED_CONTROL_MEMBERS
        or names[2] not in ALLOWED_DATA_MEMBERS
    ):
        errors.append(f"unexpected ar members: {names}")
    if not members or members[0][1] != b"2.0\n":
        errors.append("invalid debian-binary version")

    control_text = ""
    data_names: set[str] = set()
    copyright_bytes = b""
    desktop_text = ""
    exe_mode: int | None = None
    launcher_text = ""
    needed_by_lib: dict[str, list[str]] = {}
    if len(names) >= 2 and names[1] in ALLOWED_CONTROL_MEMBERS:
        with _open_deb_member_tar(deb_path, members[1][0], members[1][1], is_control=True) as ct:
            member = ct.extractfile("./control") or ct.extractfile("control")
            if member is None:
                errors.append(f"missing control file in {members[1][0]}")
            else:
                control_text = member.read().decode("utf-8", errors="replace")
    with tempfile.TemporaryDirectory(prefix="slime_vdeb_") as td:
        tmp = Path(td)
        if len(names) >= 3 and names[2] in ALLOWED_DATA_MEMBERS:
            with _open_deb_member_tar(deb_path, members[2][0], members[2][1], is_control=False) as dt:
                for info in dt.getmembers():
                    norm = info.name.lstrip("./")
                    data_names.add(norm)
                    lower = Path(norm).name.lower()
                    if any(lower.endswith(sfx) for sfx in DEBUG_SUFFIXES):
                        errors.append(f"debug payload leaked into .deb: {norm}")
                    if norm == f"usr/bin/{expected_slug}":
                        exe_mode = info.mode
                        if info.isfile():
                            extracted_bin = dt.extractfile(info)
                            if extracted_bin is not None:
                                raw_exe = extracted_bin.read()
                                if raw_exe.startswith(b"#!"):
                                    launcher_text = raw_exe.decode("utf-8", errors="replace")
                    if info.isfile() and (
                        norm in {f"usr/bin/{expected_slug}", f"usr/lib/{expected_slug}/{expected_slug}"}
                        or norm.startswith(f"usr/lib/{expected_slug}/lib")
                    ):
                        extracted = dt.extractfile(info)
                        if extracted is not None:
                            blob = extracted.read()
                            if _elf_has_debug_sections(blob):
                                errors.append(f"unstripped DWARF .debug_* section leaked in {norm}")
                            host_hits = ensure_no_host_paths_bytes(blob)
                            if host_hits:
                                errors.append(f"host path leak {host_hits} in {norm}")
                            dest = tmp / Path(norm).name
                            dest.write_bytes(blob)
                            deps = _elf_needed(dest)
                            if deps:
                                needed_by_lib[Path(norm).name] = deps
                for cand in (f"usr/share/doc/{expected_slug}/copyright", f"./usr/share/doc/{expected_slug}/copyright"):
                    if cand in dt.getnames():
                        f = dt.extractfile(cand)
                        if f is not None:
                            copyright_bytes = f.read()
                        break
                for cand in (f"usr/share/applications/{expected_id}.desktop", f"./usr/share/applications/{expected_id}.desktop"):
                    if cand in dt.getnames():
                        f = dt.extractfile(cand)
                        if f is not None:
                            desktop_text = f.read().decode("utf-8", errors="replace")
                        break

    if f"Package: {expected_slug}\n" not in control_text:
        errors.append(f"control missing Package: {expected_slug}")
    if f"Version: {expected_version}\n" not in control_text:
        errors.append(f"control missing Version: {expected_version}")
    has_app_id = f"X-Slime-App-Id: {expected_id}\n" in control_text
    if not has_app_id:
        errors.append(f"control missing or mismatched X-Slime-App-Id: {expected_id}")
    expected_state_id = sanitize_state_id(expected_id)
    if not desktop_text:
        errors.append(f"missing desktop entry usr/share/applications/{expected_id}.desktop")
    else:
        if not _has_exact_env_assignment(desktop_text, "SLIME_DESKTOP_PROMPT", "1"):
            errors.append("desktop entry missing SLIME_DESKTOP_PROMPT=1")
        id_source = f"{desktop_text}\n{launcher_text}"
        if not _has_exact_env_assignment(id_source, "SLIME_DESKTOP_APP_ID", expected_state_id):
            errors.append(f"desktop entry/launcher missing SLIME_DESKTOP_APP_ID={expected_state_id}")
    if not copyright_bytes.strip():
        errors.append(f"missing or empty copyright notice usr/share/doc/{expected_slug}/copyright")
    if f"usr/share/icons/hicolor/256x256/apps/{expected_slug}.png" not in data_names:
        errors.append("missing hicolor application icon")
    if f"usr/bin/{expected_slug}" not in data_names:
        errors.append(f"missing executable usr/bin/{expected_slug}")
    elif exe_mode is not None and (exe_mode & 0o111) == 0:
        errors.append(f"usr/bin/{expected_slug} is not executable (mode {oct(exe_mode)})")

    lib_names = {Path(n).name for n in data_names if n.startswith(f"usr/lib/{expected_slug}/lib")}
    errors.extend(check_linux_dep_closure(lib_names, needed_by_lib))

    dpkg_ok: bool | None = None
    if shutil.which("dpkg-deb"):
        info_proc = subprocess.run(["dpkg-deb", "--info", str(deb_path)], capture_output=True, text=True)
        cont_proc = subprocess.run(["dpkg-deb", "--contents", str(deb_path)], capture_output=True, text=True)
        dpkg_ok = info_proc.returncode == 0 and cont_proc.returncode == 0
        if not dpkg_ok:
            errors.append(f"dpkg-deb validation failed: {info_proc.stderr} {cont_proc.stderr}")

    return {
        "format": "deb",
        "path": str(deb_path),
        "ok": not errors,
        "errors": errors,
        "dpkg_deb_verified": dpkg_ok,
        "gpg_status": "unsigned (local rehearsal; configure debsig/gpg hook via --sign-cmd)",
        "libraries": sorted(lib_names),
        "has_app_id_header": has_app_id,
    }


def verify_appdir(appdir: Path, expected_id: str, expected_slug: str) -> dict[str, Any]:
    errors: list[str] = []
    apprun = appdir / "AppRun"
    desktop = appdir / f"{expected_id}.desktop"
    icon = appdir / f"{expected_slug}.png"
    bin_path = appdir / "usr/bin" / expected_slug
    expected_state_id = sanitize_state_id(expected_id)
    for p, label in ((apprun, "AppRun"), (desktop, ".desktop"), (icon, "icon"), (bin_path, "binary")):
        if not p.is_file():
            errors.append(f"missing {label}: {p.relative_to(appdir)}")
    if apprun.is_file():
        if not (apprun.stat().st_mode & 0o111):
            errors.append("AppRun is not executable")
        txt = apprun.read_text(encoding="utf-8", errors="replace")
        if "SLIME_DESKTOP_PROMPT=1" not in txt:
            errors.append("AppRun missing SLIME_DESKTOP_PROMPT=1")
        if f'SLIME_DESKTOP_APP_ID="{expected_state_id}"' not in txt and f"SLIME_DESKTOP_APP_ID={expected_state_id}" not in txt:
            errors.append(f"AppRun missing SLIME_DESKTOP_APP_ID={expected_state_id}")
    if desktop.is_file():
        dtxt = desktop.read_text(encoding="utf-8", errors="replace")
        if f"X-Slime-App-Id={expected_id}" not in dtxt:
            errors.append(f".desktop missing X-Slime-App-Id={expected_id}")
        if f"StartupWMClass={expected_slug}" not in dtxt:
            errors.append(f".desktop missing StartupWMClass={expected_slug}")
    if bin_path.is_file():
        if not (bin_path.stat().st_mode & 0o111):
            errors.append(f"usr/bin/{expected_slug} is not executable")
        bin_bytes = bin_path.read_bytes()
        if _elf_has_debug_sections(bin_bytes):
            errors.append(f"unstripped DWARF .debug_* section leaked in usr/bin/{expected_slug}")
        host_hits = ensure_no_host_paths_bytes(bin_bytes)
        if host_hits:
            errors.append(f"host path leak {host_hits} in usr/bin/{expected_slug}")
    leaks = ensure_no_debug_payloads(appdir)
    if leaks:
        errors.append(f"debug payloads leaked into AppDir: {leaks}")
    lib_dir = appdir / "usr/lib"
    lib_names = {p.name for p in lib_dir.iterdir() if p.is_file()} if lib_dir.is_dir() else set()
    needed_by_lib: dict[str, list[str]] = {}
    if bin_path.is_file():
        deps = _elf_needed(bin_path)
        if deps:
            needed_by_lib[expected_slug] = deps
    if lib_dir.is_dir():
        for p in sorted(lib_dir.iterdir()):
            if p.is_file():
                blob = p.read_bytes()
                if _elf_has_debug_sections(blob):
                    errors.append(f"unstripped DWARF .debug_* section leaked in usr/lib/{p.name}")
                host_hits = ensure_no_host_paths_bytes(blob)
                if host_hits:
                    errors.append(f"host path leak {host_hits} in usr/lib/{p.name}")
                deps = _elf_needed(p)
                if deps:
                    needed_by_lib[p.name] = deps
    errors.extend(check_linux_dep_closure(lib_names, needed_by_lib))
    notice = appdir / f"usr/share/doc/{expected_slug}/copyright"
    if lib_names and (not notice.is_file() or not notice.read_text(encoding="utf-8", errors="replace").strip()):
        errors.append("missing copyright notice for bundled AppDir libraries")
    return {
        "format": "appdir",
        "path": str(appdir),
        "ok": not errors,
        "errors": errors,
        "libraries": sorted(lib_names),
    }


def _otool_has_dwarf(path: Path) -> bool:
    if not shutil.which("otool"):
        return False
    proc = subprocess.run(["otool", "-l", str(path)], capture_output=True, text=True)
    if proc.returncode != 0:
        return False
    return "segname __DWARF" in proc.stdout


def _otool_uuid(path: Path) -> str | None:
    if not shutil.which("otool"):
        return None
    proc = subprocess.run(["otool", "-l", str(path)], capture_output=True, text=True)
    if proc.returncode != 0:
        return None
    in_uuid = False
    for line in proc.stdout.splitlines():
        s = line.strip()
        if s.startswith("cmd "):
            in_uuid = s == "cmd LC_UUID"
        elif in_uuid and s.startswith("uuid "):
            return s.split(None, 1)[1].strip().upper()
    return None


def verify_macos_app(app_dir: Path, expected_id: str, expected_slug: str, dsym: Path | None = None) -> dict[str, Any]:
    errors: list[str] = []
    plist_path = app_dir / "Contents/Info.plist"
    exe_path = app_dir / "Contents/MacOS" / expected_slug
    notices = app_dir / "Contents/Resources/ThirdPartyNotices.txt"
    expected_state_id = sanitize_state_id(expected_id)
    if not plist_path.is_file():
        errors.append("missing Contents/Info.plist")
    else:
        with plist_path.open("rb") as fh:
            plist = plistlib.load(fh)
        if plist.get("CFBundleIdentifier") != expected_id:
            errors.append(f"CFBundleIdentifier mismatch: {plist.get('CFBundleIdentifier')} != {expected_id}")
        if plist.get("CFBundleExecutable") != expected_slug:
            errors.append(f"CFBundleExecutable mismatch: {plist.get('CFBundleExecutable')} != {expected_slug}")
        ls_env = plist.get("LSEnvironment", {})
        if ls_env.get("SLIME_DESKTOP_PROMPT") != "1":
            errors.append("Info.plist LSEnvironment missing SLIME_DESKTOP_PROMPT=1")
        if ls_env.get("SLIME_DESKTOP_APP_ID") != expected_state_id:
            errors.append(f"Info.plist LSEnvironment SLIME_DESKTOP_APP_ID mismatch: {ls_env.get('SLIME_DESKTOP_APP_ID')} != {expected_state_id}")
    if not exe_path.is_file():
        errors.append(f"missing executable Contents/MacOS/{expected_slug}")
    else:
        if _otool_has_dwarf(exe_path):
            errors.append(f"unstripped __DWARF segment leaked in Contents/MacOS/{expected_slug}")
        host_hits = ensure_no_host_paths(exe_path)
        if host_hits:
            errors.append(f"host path leak {host_hits} in Contents/MacOS/{expected_slug}")
    leaks = ensure_no_debug_payloads(app_dir)
    if leaks:
        errors.append(f"debug payloads leaked into .app: {leaks}")
    fw_dir = app_dir / "Contents/Frameworks"
    libs = sorted(p.name for p in fw_dir.iterdir() if p.is_file()) if fw_dir.is_dir() else []
    if libs and (not notices.is_file() or not notices.read_text(encoding="utf-8", errors="replace").strip()):
        errors.append("missing ThirdPartyNotices.txt for bundled Frameworks")

    codesign_ok: bool | None = None
    spctl_status = "unavailable"
    if sys.platform == "darwin" and shutil.which("codesign"):
        cs = subprocess.run(["codesign", "--verify", "--deep", "--strict", str(app_dir)], capture_output=True, text=True)
        codesign_ok = cs.returncode == 0
        if not codesign_ok:
            errors.append(f"codesign --verify --deep --strict failed: {cs.stderr.strip()}")
        if shutil.which("spctl"):
            sp = subprocess.run(["spctl", "--assess", "--type", "execute", str(app_dir)], capture_output=True, text=True)
            if sp.returncode == 0:
                spctl_status = "accepted (notarized/Developer ID)"
            else:
                spctl_status = f"rejected-adhoc-or-unsigned: {sp.stderr.strip() or 'no Developer ID'}"
    uuid_match: bool | None = None
    if dsym is not None and dsym.is_dir() and exe_path.is_file():
        dwarf_dir = dsym / "Contents/Resources/DWARF"
        dwarf_files = list(dwarf_dir.iterdir()) if dwarf_dir.is_dir() else []
        if not dwarf_files:
            errors.append(f"dSYM bundle {dsym} missing Contents/Resources/DWARF binary")
        else:
            bu = _otool_uuid(exe_path)
            du = _otool_uuid(dwarf_files[0])
            if not bu or not du:
                errors.append(f"missing LC_UUID for dSYM verification: app={bu} dsym={du}")
            else:
                uuid_match = bu == du
                if not uuid_match:
                    errors.append(f"dSYM UUID mismatch: app={bu} dsym={du}")
    return {
        "format": "app",
        "path": str(app_dir),
        "ok": not errors,
        "errors": errors,
        "codesign_verified": codesign_ok,
        "spctl_status": spctl_status,
        "uuid_match": uuid_match,
        "libraries": libs,
    }


def write_sha256sums(out_dir: Path, files: list[Path]) -> Path:
    root = out_dir.resolve()
    entries: list[str] = []
    for p in files:
        resolved = p.resolve()
        try:
            rel = resolved.relative_to(root).as_posix()
        except ValueError as exc:
            raise ValueError(f"artifact path {resolved} is outside output directory {root}") from exc
        entries.append(f"{sha256_file(resolved)}  {rel}\n")
    entries.sort(key=lambda line: line.split("  ", 1)[1])
    sums_path = out_dir / "SHA256SUMS"
    sums_path.write_text("".join(entries), encoding="utf-8")
    return sums_path


def verify_sha256sums(sums_path: Path) -> list[str]:
    errors: list[str] = []
    base = sums_path.parent.resolve()
    for line in sums_path.read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        parts = line.split("  ", 1)
        if len(parts) != 2:
            errors.append(f"malformed SHA256SUMS line: {line!r}")
            continue
        expected, name = parts
        rel = Path(name)
        if not name or name.startswith("/") or "\\" in name or rel.is_absolute() or ".." in rel.parts:
            errors.append(f"unsafe filename in SHA256SUMS: {name!r}")
            continue
        target = (base / rel).resolve()
        try:
            target.relative_to(base)
        except ValueError:
            errors.append(f"unsafe path escape in SHA256SUMS: {name!r}")
            continue
        if not target.is_file():
            errors.append(f"missing artifact listed in SHA256SUMS: {name}")
            continue
        actual = sha256_file(target)
        if actual != expected:
            errors.append(f"SHA-256 mismatch for {name}: expected {expected}, got {actual}")
    return errors


def check_update_transition(
    installed_id: str,
    installed_version: str,
    candidate_id: str,
    candidate_version: str,
    allow_rollback: bool = False,
) -> tuple[bool, str]:
    """Enforces app-ID preservation and anti-downgrade unless `allow_rollback` is explicit."""
    if installed_id != candidate_id:
        return False, f"application identity mismatch: installed={installed_id} candidate={candidate_id}"
    cmp = compare_versions(candidate_version, installed_version)
    if cmp < 0 and not allow_rollback:
        return False, f"refusing silent downgrade {installed_version} -> {candidate_version} (pass --allow-rollback)"
    if cmp == 0:
        return True, f"reinstall {installed_version}"
    if cmp < 0:
        return True, f"rollback {installed_version} -> {candidate_version}"
    return True, f"upgrade {installed_version} -> {candidate_version}"


def _write_deterministic_tar_gz_entries(entries: list[tuple[str, Path]], out_tar_gz: Path) -> tuple[int, Path]:
    out_tar_gz.parent.mkdir(parents=True, exist_ok=True)
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:") as tf:
        for rel, item in sorted(entries, key=lambda pair: pair[0]):
            info = tarfile.TarInfo(name=rel)
            info.uid = 0
            info.gid = 0
            info.uname = "root"
            info.gname = "root"
            info.mtime = 0
            if item.is_dir():
                info.type = tarfile.DIRTYPE
                info.mode = 0o755
                tf.addfile(info)
            elif item.is_file():
                data = item.read_bytes()
                info.size = len(data)
                info.mode = 0o755 if os.access(item, os.X_OK) else 0o644
                tf.addfile(info, io.BytesIO(data))
    gz_bytes = gzip.compress(buf.getvalue(), mtime=0)
    out_tar_gz.write_bytes(gz_bytes)
    sha_path = Path(f"{out_tar_gz}.sha256")
    sha_path.write_text(f"{hashlib.sha256(gz_bytes).hexdigest()}  {out_tar_gz.name}\n", encoding="utf-8")
    return len(gz_bytes), sha_path


def _write_deterministic_tar_gz(src: Path, out_tar_gz: Path) -> tuple[int, Path]:
    items = sorted([src] + list(src.rglob("*"))) if src.is_dir() else [src]
    entries = [
        (src.name if item == src else f"{src.name}/{item.relative_to(src).as_posix()}", item)
        for item in items
    ]
    return _write_deterministic_tar_gz_entries(entries, out_tar_gz)


def _openssl_sign_and_verify_ed25519(manifest_path: Path, key_path: Path) -> tuple[Path, bool]:
    sig_path = Path(f"{manifest_path}.sig")
    pub_path = Path(f"{manifest_path}.pub.pem")
    subprocess.run(
        ["openssl", "pkey", "-in", str(key_path), "-pubout", "-out", str(pub_path)],
        check=True,
        capture_output=True,
    )
    subprocess.run(
        ["openssl", "pkeyutl", "-sign", "-inkey", str(key_path), "-rawin", "-in", str(manifest_path), "-out", str(sig_path)],
        check=True,
        capture_output=True,
    )
    verify = subprocess.run(
        ["openssl", "pkeyutl", "-verify", "-pubin", "-inkey", str(pub_path), "-rawin", "-in", str(manifest_path), "-sigfile", str(sig_path)],
        capture_output=True,
    )
    return sig_path, verify.returncode == 0


def verify_ed25519_detached(manifest_path: Path, sig_path: Path, pub_path: Path) -> bool:
    if not shutil.which("openssl"):
        return False
    proc = subprocess.run(
        ["openssl", "pkeyutl", "-verify", "-pubin", "-inkey", str(pub_path), "-rawin", "-in", str(manifest_path), "-sigfile", str(sig_path)],
        capture_output=True,
    )
    return proc.returncode == 0


def _build_macos_dmg_and_pkg(app_dir: Path, spec: AppSpec, version: str, out_dir: Path) -> dict[str, Path]:
    outputs: dict[str, Path] = {}
    if sys.platform != "darwin":
        return outputs
    if shutil.which("hdiutil"):
        with tempfile.TemporaryDirectory(prefix=f"slime_dmg_{spec.slug}_") as td:
            stage = Path(td)
            shutil.copytree(app_dir, stage / app_dir.name, symlinks=True)
            os.symlink("/Applications", stage / "Applications")
            dmg = out_dir / f"{spec.slug}-{version}-arm64.dmg"
            subprocess.run(
                ["hdiutil", "create", "-volname", spec.name, "-srcfolder", str(stage), "-ov", "-format", "UDZO", str(dmg)],
                check=True,
                capture_output=True,
            )
            outputs["dmg"] = dmg
    if shutil.which("pkgbuild"):
        with tempfile.TemporaryDirectory(prefix=f"slime_pkg_{spec.slug}_") as td:
            stage = Path(td)
            shutil.copytree(app_dir, stage / app_dir.name, symlinks=True)
            pkg = out_dir / f"{spec.slug}-{version}-arm64.pkg"
            subprocess.run(
                [
                    "pkgbuild",
                    "--root",
                    str(stage),
                    "--identifier",
                    spec.app_id,
                    "--version",
                    version,
                    "--install-location",
                    "/Applications",
                    str(pkg),
                ],
                check=True,
                capture_output=True,
            )
            outputs["pkg"] = pkg
    return outputs


def _measure_cold_start(exe: Path, args: list[str], env: dict[str, str], runs: int = 5) -> dict[str, Any]:
    samples_ms: list[float] = []
    for _ in range(runs):
        t0 = time.perf_counter()
        proc = subprocess.run([str(exe), *args], env=env, capture_output=True, text=True)
        elapsed_ms = (time.perf_counter() - t0) * 1000.0
        if proc.returncode != 0:
            raise RuntimeError(f"launch failed ({proc.returncode}): {proc.stdout}\n{proc.stderr}")
        samples_ms.append(round(elapsed_ms, 3))
    ordered = sorted(samples_ms)
    median = ordered[len(ordered) // 2]
    return {
        "samples_ms": samples_ms,
        "min_ms": ordered[0],
        "median_ms": median,
        "max_ms": ordered[-1],
        "under_150ms": median < COLD_START_LIMIT_MS,
    }


def _rehearse_macos_app(spec: AppSpec, app_dir_v1: Path, dmg_v1: Path | None, out_root: Path) -> dict[str, Any]:
    """Runs the complete disposable macOS lifecycle walk without touching `/Applications`."""
    install_root = out_root / "Applications"
    state_dir = out_root / "state" / sanitize_state_id(spec.app_id)
    docs_dir = out_root / "Documents"
    install_root.mkdir(parents=True, exist_ok=True)
    state_dir.mkdir(parents=True, exist_ok=True)
    docs_dir.mkdir(parents=True, exist_ok=True)

    installed_app = install_root / app_dir_v1.name
    # 1. Fresh install (from DMG when produced, otherwise direct copy from verified bundle).
    if dmg_v1 is not None and dmg_v1.is_file() and shutil.which("hdiutil"):
        mnt = out_root / f"mnt_{spec.slug}"
        mnt.mkdir(parents=True, exist_ok=True)
        subprocess.run(["hdiutil", "attach", "-nobrowse", "-readonly", "-mountpoint", str(mnt), str(dmg_v1)], check=True, capture_output=True)
        try:
            shutil.copytree(mnt / app_dir_v1.name, installed_app, symlinks=True)
        finally:
            det = subprocess.run(["hdiutil", "detach", str(mnt)], capture_output=True)
            if det.returncode != 0:
                subprocess.run(["hdiutil", "detach", str(mnt), "-force"], capture_output=True)
    else:
        shutil.copytree(app_dir_v1, installed_app, symlinks=True)

    # 2. Menu launch metadata & origin verification (incl. Info.plist LSEnvironment SLIME_DESKTOP_APP_ID).
    origin = verify_macos_app(installed_app, spec.app_id, spec.slug)
    if not origin["ok"]:
        raise RuntimeError(f"installed app origin failed: {origin['errors']}")
    with (installed_app / "Contents/Info.plist").open("rb") as fh:
        plist_env = plistlib.load(fh).get("LSEnvironment", {})
    plist_state_id = plist_env.get("SLIME_DESKTOP_APP_ID")
    expected_state_id = sanitize_state_id(spec.app_id)
    if plist_state_id != expected_state_id:
        raise RuntimeError(f"Info.plist SLIME_DESKTOP_APP_ID={plist_state_id!r} != {expected_state_id!r}")

    exe = installed_app / "Contents/MacOS" / spec.slug
    # Do not override SLIME_DESKTOP_APP_ID in env when verifying the bundle launch contract.
    base_env = {
        **os.environ,
        "SLIME_DESKTOP_STATE_DIR": str(state_dir),
        "SLIME_DESKTOP_HEADLESS": "1",
    }
    base_env.pop("SLIME_GRANT_DESKTOP", None)
    base_env.pop("SLIME_DESKTOP_APP_ID", None)

    # 3. Cold-start latency + headless window launch.
    startup = _measure_cold_start(exe, ["--window-test"], base_env, runs=5)

    # 4. Write user document & state, then verify offline restart keeps them intact.
    user_doc = docs_dir / f"{spec.slug}-user.txt"
    user_doc_bytes = f"User data for {spec.app_id} — must survive upgrade, rollback, and uninstall.\n".encode("utf-8")
    user_doc.write_bytes(user_doc_bytes)
    state_marker = state_dir / "session.marker"
    state_marker.write_text(spec.app_id, encoding="utf-8")
    offline_env = {**base_env, "http_proxy": "http://127.0.0.1:9", "https_proxy": "http://127.0.0.1:9"}
    offline = subprocess.run([str(exe), "--window-test"], env=offline_env, capture_output=True, text=True)
    if offline.returncode != 0 or user_doc.read_bytes() != user_doc_bytes:
        raise RuntimeError(f"offline restart failed for {spec.slug}: {offline.stderr}")

    # 5. Permission revocation: explicit deny must fail closed with denial message (not a crash).
    deny_env = {**base_env, "SLIME_GRANT_DESKTOP": "0"}
    deny_env.pop("SLIME_DESKTOP_HEADLESS", None)
    denied = subprocess.run([str(exe), "--window-test"], env=deny_env, capture_output=True, text=True)
    deny_out = (denied.stdout + "\n" + denied.stderr).lower()
    revocation_ok = denied.returncode != 0 and "permission denied" in deny_out

    # 6. Upgrade v0.1.0 -> v0.1.1 (same CFBundleIdentifier), actually launch 0.1.1 + anti-downgrade check.
    def _set_plist_ver(bundle: Path, ver: str) -> None:
        pp = bundle / "Contents/Info.plist"
        with pp.open("rb") as fh:
            pl = plistlib.load(fh)
        pl["CFBundleShortVersionString"] = ver
        pl["CFBundleVersion"] = ver
        with pp.open("wb") as fh:
            plistlib.dump(pl, fh)

    upgrade_stage = out_root / f"stage_v011_{spec.slug}" / app_dir_v1.name
    shutil.copytree(app_dir_v1, upgrade_stage, symlinks=True)
    _set_plist_ver(upgrade_stage, "0.1.1")
    subprocess.run(["codesign", "--force", "--deep", "--sign", "-", str(upgrade_stage)], check=True, capture_output=True)
    ok_up, msg_up = check_update_transition(spec.app_id, "0.1.0", spec.app_id, "0.1.1", allow_rollback=False)
    if not ok_up:
        raise RuntimeError(msg_up)
    shutil.rmtree(installed_app)
    shutil.copytree(upgrade_stage, installed_app, symlinks=True)
    with (installed_app / "Contents/Info.plist").open("rb") as fh:
        up_pl = plistlib.load(fh)
    up_run = subprocess.run([str(exe), "--window-test"], env=offline_env, capture_output=True, text=True)
    upgrade_ok = (
        up_pl["CFBundleShortVersionString"] == "0.1.1"
        and up_pl["CFBundleIdentifier"] == spec.app_id
        and up_run.returncode == 0
        and user_doc.read_bytes() == user_doc_bytes
    )

    # Negative control: silent downgrade without --allow-rollback must be rejected.
    deny_down, deny_down_msg = check_update_transition(spec.app_id, "0.1.1", spec.app_id, "0.1.0", allow_rollback=False)
    if deny_down:
        raise RuntimeError("anti-downgrade guard failed to reject silent 0.1.1 -> 0.1.0")

    # 7. Explicit rollback v0.1.1 -> v0.1.0, actually launch 0.1.0 binary.
    ok_rb, msg_rb = check_update_transition(spec.app_id, "0.1.1", spec.app_id, "0.1.0", allow_rollback=True)
    if not ok_rb:
        raise RuntimeError(msg_rb)
    shutil.rmtree(installed_app)
    shutil.copytree(app_dir_v1, installed_app, symlinks=True)
    with (installed_app / "Contents/Info.plist").open("rb") as fh:
        rb_pl = plistlib.load(fh)
    rb_run = subprocess.run([str(exe), "--window-test"], env=offline_env, capture_output=True, text=True)
    rollback_ok = (
        rb_pl["CFBundleShortVersionString"] == "0.1.0"
        and rb_pl["CFBundleIdentifier"] == spec.app_id
        and rb_run.returncode == 0
        and user_doc.read_bytes() == user_doc_bytes
    )

    # 8. Uninstall (removes bundle, keeps user docs and state intact).
    shutil.rmtree(installed_app)
    uninstall_ok = not installed_app.exists() and user_doc.read_bytes() == user_doc_bytes and state_marker.read_text(encoding="utf-8") == spec.app_id

    return {
        "app": spec.key,
        "id": spec.app_id,
        "state_id": sanitize_state_id(spec.app_id),
        "origin": origin,
        "startup": startup,
        "offline_restart_ok": True,
        "permission_revocation_ok": revocation_ok,
        "upgrade_ok": upgrade_ok,
        "upgrade_note": msg_up,
        "anti_downgrade_rejected": not deny_down,
        "anti_downgrade_msg": deny_down_msg,
        "rollback_ok": rollback_ok,
        "rollback_note": msg_rb,
        "uninstall_ok": uninstall_ok,
        "user_docs_intact": user_doc.read_bytes() == user_doc_bytes,
    }


def _rehearse_linux_deb(
    spec: AppSpec,
    deb_path: Path,
    out_root: Path,
    upgrade_deb_path: Path | None = None,
) -> dict[str, Any]:
    """Unpacks a `.deb` into a disposable root and exercises launch, revocation, upgrade/rollback, and uninstall."""
    install_root = out_root / "root"
    state_dir = out_root / "state" / sanitize_state_id(spec.app_id)
    docs_dir = out_root / "Documents"
    for d in (install_root, state_dir, docs_dir):
        d.mkdir(parents=True, exist_ok=True)
    members = parse_ar_members(deb_path)
    with _open_deb_member_tar(deb_path, members[2][0], members[2][1], is_control=False) as dt:
        dt.extractall(install_root, filter="data")
    real_exe = install_root / f"usr/lib/{spec.slug}/{spec.slug}"
    if not real_exe.is_file():
        real_exe = install_root / f"usr/bin/{spec.slug}"
    lib_dir = install_root / f"usr/lib/{spec.slug}"
    base_env = {
        **os.environ,
        "SLIME_DESKTOP_STATE_DIR": str(state_dir),
        "SLIME_DESKTOP_APP_ID": sanitize_state_id(spec.app_id),
        "SLIME_DESKTOP_HEADLESS": "1",
    }
    if lib_dir.is_dir():
        base_env["LD_LIBRARY_PATH"] = f"{lib_dir}:{base_env.get('LD_LIBRARY_PATH', '')}".rstrip(":")
    base_env.pop("SLIME_GRANT_DESKTOP", None)

    startup = _measure_cold_start(real_exe, ["--window-test"], base_env, runs=5)
    user_doc = docs_dir / f"{spec.slug}-user.txt"
    user_doc_bytes = f"User data for {spec.app_id}\n".encode("utf-8")
    user_doc.write_bytes(user_doc_bytes)
    offline_env = {**base_env, "http_proxy": "http://127.0.0.1:9", "https_proxy": "http://127.0.0.1:9"}
    offline = subprocess.run([str(real_exe), "--window-test"], env=offline_env, capture_output=True, text=True)
    deny_env = {**base_env, "SLIME_GRANT_DESKTOP": "0"}
    deny_env.pop("SLIME_DESKTOP_HEADLESS", None)
    denied = subprocess.run([str(real_exe), "--window-test"], env=deny_env, capture_output=True, text=True)
    revocation_ok = denied.returncode != 0 and "permission denied" in (denied.stdout + "\n" + denied.stderr).lower()
    ok_up, msg_up = check_update_transition(spec.app_id, "0.1.0", spec.app_id, "0.1.1", allow_rollback=False)
    upgrade_root = out_root / "upgrade_011"
    if upgrade_root.exists():
        shutil.rmtree(upgrade_root)
    upgrade_root.mkdir(parents=True, exist_ok=True)
    upgrade_ok: bool | None
    if upgrade_deb_path is not None:
        if not upgrade_deb_path.is_file():
            upgrade_ok = False
            msg_up = f"{msg_up}; supplied upgrade .deb not found: {upgrade_deb_path}"
        else:
            try:
                up_members = parse_ar_members(upgrade_deb_path)
                with _open_deb_member_tar(upgrade_deb_path, up_members[2][0], up_members[2][1], is_control=False) as udt:
                    udt.extractall(upgrade_root, filter="data")
                up_exe = upgrade_root / f"usr/lib/{spec.slug}/{spec.slug}"
                if not up_exe.is_file():
                    up_exe = upgrade_root / f"usr/bin/{spec.slug}"
                up_lib_dir = upgrade_root / f"usr/lib/{spec.slug}"
                up_env = {**offline_env}
                prev_ld = [p for p in up_env.get("LD_LIBRARY_PATH", "").split(":") if p and p != str(lib_dir)]
                if up_lib_dir.is_dir():
                    up_env["LD_LIBRARY_PATH"] = ":".join([str(up_lib_dir), *prev_ld])
                elif prev_ld:
                    up_env["LD_LIBRARY_PATH"] = ":".join(prev_ld)
                else:
                    up_env.pop("LD_LIBRARY_PATH", None)
                up_run = subprocess.run([str(up_exe), "--window-test"], env=up_env, capture_output=True, text=True)
                upgrade_ok = ok_up and up_run.returncode == 0 and user_doc.read_bytes() == user_doc_bytes
            except Exception as exc:
                upgrade_ok = False
                msg_up = f"{msg_up}; corrupt or invalid upgrade .deb: {exc}"
    else:
        upgrade_ok = None
        msg_up = f"{msg_up}; real 0.1.1 upgrade .deb not supplied (skipped; pass --upgrade-deb)"
    shutil.rmtree(upgrade_root)
    deny_down, deny_down_msg = check_update_transition(spec.app_id, "0.1.1", spec.app_id, "0.1.0", allow_rollback=False)
    ok_rb, msg_rb = check_update_transition(spec.app_id, "0.1.1", spec.app_id, "0.1.0", allow_rollback=True)
    rb_run = subprocess.run([str(real_exe), "--window-test"], env=offline_env, capture_output=True, text=True)
    rollback_ok = ok_rb and rb_run.returncode == 0 and user_doc.read_bytes() == user_doc_bytes
    shutil.rmtree(install_root)
    uninstall_ok = not install_root.exists() and user_doc.read_bytes() == user_doc_bytes
    return {
        "app": spec.key,
        "id": spec.app_id,
        "state_id": sanitize_state_id(spec.app_id),
        "startup": startup,
        "offline_restart_ok": offline.returncode == 0 and user_doc.read_bytes() == user_doc_bytes,
        "permission_revocation_ok": revocation_ok,
        "upgrade_ok": upgrade_ok,
        "upgrade_note": msg_up,
        "anti_downgrade_rejected": not deny_down,
        "anti_downgrade_msg": deny_down_msg,
        "rollback_ok": rollback_ok,
        "rollback_note": msg_rb,
        "uninstall_ok": uninstall_ok,
        "user_docs_intact": user_doc.read_bytes() == user_doc_bytes,
    }


def verify_nsis_script(
    nsi_path: Path,
    expected_id: str,
    expected_slug: str,
    expected_version: str,
) -> dict[str, Any]:
    """Validate a generated Windows NSIS script for identity, upgrade, and data-safety invariants."""
    errors: list[str] = []
    warnings: list[str] = []
    if not nsi_path.is_file():
        return {
            "ok": False,
            "format": "nsis",
            "script": str(nsi_path),
            "errors": [f"missing NSIS script: {nsi_path}"],
            "warnings": warnings,
        }
    raw = nsi_path.read_bytes()
    text = raw.decode("utf-8", errors="replace")
    ver_core = re.split(r"[-+]", expected_version, maxsplit=1)[0]
    ver_parts = [p for p in ver_core.split(".") if p.isdigit()]
    while len(ver_parts) < 4:
        ver_parts.append("0")
    vi_ver = ".".join(ver_parts[:4])
    required = [
        ("Unicode True", "missing Unicode True directive"),
        ('!include "MUI2.nsh"', "missing MUI2.nsh include"),
        (f'InstallDirRegKey HKCU "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{expected_id}"', "missing HKCU InstallDirRegKey"),
        (f'DisplayVersion" "{expected_version}"', "missing or mismatched DisplayVersion"),
        (f'VIProductVersion "{vi_ver}"', "missing or mismatched VIProductVersion"),
        ("PreviousVersion", "missing PreviousVersion upgrade tracking"),
        ("WriteUninstaller", "missing WriteUninstaller"),
        ("CreateShortcut", "missing Start Menu CreateShortcut"),
        (f'"{expected_slug}.exe"', "missing staged executable entry"),
        ("RequestExecutionLevel user", "missing per-user RequestExecutionLevel"),
    ]
    for needle, msg in required:
        if needle not in text:
            errors.append(msg)
    if re.search(r"(?i)\brmdir\s+/r\b", text):
        errors.append("unsafe recursive RMDir /r in uninstall script (must preserve user documents)")
    host_leaks = ensure_no_host_paths_bytes(raw)
    if host_leaks:
        errors.append(f"host path leak in NSIS script: {host_leaks}")
    installer_guess = nsi_path.parent.parent
    setup_exes = sorted(installer_guess.glob(f"{expected_slug}-{expected_version}-*-setup.exe"))
    installer_ok: bool | None = None
    installer_sha256: str | None = None
    installer_path: str | None = None
    if setup_exes:
        exe = setup_exes[0]
        installer_path = str(exe)
        data = exe.read_bytes()
        installer_sha256 = sha256_file(exe)
        installer_ok = len(data) >= 64 and data[:2] == b"MZ"
        if not installer_ok:
            errors.append(f"NSIS installer is not a valid PE executable: {exe.name}")
    else:
        warnings.append("NSIS setup.exe not built (makensis unavailable or not invoked)")
    return {
        "ok": not errors,
        "format": "nsis",
        "script": str(nsi_path),
        "script_sha256": hashlib.sha256(raw).hexdigest(),
        "installer": installer_path,
        "installer_ok": installer_ok,
        "installer_sha256": installer_sha256,
        "errors": errors,
        "warnings": warnings,
    }


def cmd_package(args: argparse.Namespace) -> int:
    slime = Path(args.slime).resolve()
    out_dir = Path(args.out).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    selected = [APPS[k] for k in args.apps]
    produced_files: list[Path] = []
    report_apps: list[dict[str, Any]] = []

    for spec in selected:
        app_out = out_dir / spec.slug
        app_out.mkdir(parents=True, exist_ok=True)
        src_dir = REPO_ROOT / spec.source_rel
        build_dir = app_out / ".build"
        if build_dir.exists():
            shutil.rmtree(build_dir)
        build_cmd = [str(slime), "build", str(src_dir), "--release", "--locked", "--out", str(build_dir)]
        if args.debug_symbols:
            build_cmd.append("--debug")
        elif args.no_strip:
            build_cmd.append("--no-strip")
        subprocess.run(build_cmd, check=True)
        bin_name = src_dir.name if spec.key != "dispatch" else "dispatch_viewer"
        built_bin = build_dir / bin_name
        if not built_bin.is_file():
            exe_cands = [p for p in build_dir.iterdir() if p.is_file() and os.access(p, os.X_OK)]
            if len(exe_cands) != 1:
                raise RuntimeError(f"cannot locate unique built executable in {build_dir}: {exe_cands}")
            built_bin = exe_cands[0]

        fmt = args.format
        fmt_parts = {part.strip().lower() for part in fmt.split(",") if part.strip()}
        is_nsis = "nsis" in fmt_parts or "windows" in fmt_parts or (sys.platform == "win32" and fmt == "all")
        pkg_cmd = [
            str(slime),
            "package",
            str(src_dir),
            "--binary",
            str(built_bin),
            "--name",
            spec.name,
            "--id",
            spec.app_id,
            "--version",
            args.version,
            "--categories",
            spec.categories,
            "--format",
            fmt,
            "--out",
            str(app_out),
            "--json",
        ]
        if is_nsis:
            pkg_proc = subprocess.run(pkg_cmd, check=False, capture_output=True, text=True)
            nsi_path = app_out / f".nsis-{spec.slug}" / f"{spec.slug}.nsi"
            nsis_manifest = app_out / f".nsis-{spec.slug}" / "manifest.json"
            script_check = verify_nsis_script(nsi_path, spec.app_id, spec.slug, args.version)
            makensis_missing = pkg_proc.returncode != 0 and "makensis" in (pkg_proc.stderr + pkg_proc.stdout)
            if pkg_proc.returncode != 0 and not makensis_missing:
                raise RuntimeError(f"slime package --format nsis failed:\n{pkg_proc.stdout}\n{pkg_proc.stderr}")
            installer_path = Path(script_check["installer"]) if script_check.get("installer") else None
            if installer_path is not None and installer_path.is_file():
                produced_files.append(installer_path)
            origin_ok = bool(script_check["ok"]) and pkg_proc.returncode == 0
            if makensis_missing:
                script_check["warnings"].append("makensis missing on host; installer executable not compiled")
                script_check["makensis_missing"] = True
            report_apps.append({
                "app": spec.key,
                "id": spec.app_id,
                "version": args.version,
                "format": "nsis",
                "script": str(nsi_path),
                "manifest": str(nsis_manifest) if nsis_manifest.is_file() else None,
                "installer": str(installer_path) if installer_path else None,
                "makensis_missing": makensis_missing,
                "origin": {"ok": origin_ok, "checks": [script_check]},
                "bytes": None,
                "symbols_archive": None,
                "rehearsal": None,
            })
            continue
        pkg_proc = subprocess.run(pkg_cmd, check=True, capture_output=True, text=True)
        pkg_json = json.loads(pkg_proc.stdout.strip().splitlines()[-1])

        symbols_dir = app_out / "symbols"
        debug_bytes = 0
        sym_archive: Path | None = None
        if sys.platform == "darwin":
            app_dir = app_out / f"{spec.name}.app"
            dsym_out = symbols_dir / f"{spec.slug}-{args.version}-arm64.app.dSYM"
            if args.debug_symbols and shutil.which("dsymutil"):
                symbols_dir.mkdir(parents=True, exist_ok=True)
                if dsym_out.exists():
                    shutil.rmtree(dsym_out)
                subprocess.run(["dsymutil", str(built_bin), "-o", str(dsym_out)], check=True, capture_output=True)
                exe_in_app = app_dir / "Contents/MacOS" / spec.slug
                if exe_in_app.is_file() and Path("/usr/bin/strip").is_file():
                    subprocess.run(["/usr/bin/strip", "-S", str(exe_in_app)], check=True, capture_output=True)
                sym_archive = symbols_dir / f"{spec.slug}-{args.version}-arm64-symbols.tar.gz"
                debug_bytes, _ = _write_deterministic_tar_gz(dsym_out, sym_archive)
                produced_files.append(sym_archive)
            elif args.no_strip:
                symbols_dir.mkdir(parents=True, exist_ok=True)
                sym_copy = symbols_dir / f"{spec.slug}-{args.version}-arm64.sym"
                shutil.copy2(built_bin, sym_copy)
                exe_in_app = app_dir / "Contents/MacOS" / spec.slug
                if exe_in_app.is_file() and Path("/usr/bin/strip").is_file():
                    subprocess.run(["/usr/bin/strip", "-x", str(exe_in_app)], check=True, capture_output=True)
                sym_archive = symbols_dir / f"{spec.slug}-{args.version}-arm64-symbols.tar.gz"
                debug_bytes, _ = _write_deterministic_tar_gz(sym_copy, sym_archive)
                produced_files.append(sym_archive)
            # Ensure app license is always preserved alongside third-party notices.
            notices_path = app_dir / "Contents/Resources/ThirdPartyNotices.txt"
            repo_lic = REPO_ROOT / "LICENSE"
            if repo_lic.is_file():
                existing = notices_path.read_text(encoding="utf-8") if notices_path.is_file() else ""
                if "Slime License" not in existing:
                    notices_path.parent.mkdir(parents=True, exist_ok=True)
                    notices_path.write_text(
                        f"Slime License (MIT)\n\n{repo_lic.read_text(encoding='utf-8')}\n{existing}",
                        encoding="utf-8",
                    )
            # Ensure per-app SLIME_DESKTOP_APP_ID is recorded in Info.plist LSEnvironment before signing.
            plist_path = app_dir / "Contents/Info.plist"
            with plist_path.open("rb") as fh:
                plist = plistlib.load(fh)
            plist.setdefault("LSEnvironment", {})["SLIME_DESKTOP_APP_ID"] = sanitize_state_id(spec.app_id)
            with plist_path.open("wb") as fh:
                plistlib.dump(plist, fh)
            subprocess.run(["codesign", "--force", "--deep", "--sign", "-", str(app_dir)], check=True, capture_output=True)
            extras = _build_macos_dmg_and_pkg(app_dir, spec, args.version, app_out)
            for p in extras.values():
                produced_files.append(p)
            parts = classify_installed_tree(app_dir, spec.slug)
            compressed_bytes = extras["dmg"].stat().st_size if "dmg" in extras else parts["installed_bytes"]
            origin = verify_macos_app(app_dir, spec.app_id, spec.slug, dsym_out if dsym_out.is_dir() else None)
            byte_report = make_byte_report(parts, compressed_bytes, debug_bytes)
            rehearsal = _rehearse_macos_app(spec, app_dir, extras.get("dmg"), out_dir / "rehearsal" / spec.slug) if args.rehearse else None
            report_apps.append({
                "app": spec.key,
                "id": spec.app_id,
                "version": args.version,
                "package_json": pkg_json,
                "origin": origin,
                "bytes": byte_report,
                "extras": {k: str(v) for k, v in extras.items()},
                "symbols_archive": str(sym_archive) if sym_archive else None,
                "rehearsal": rehearsal,
            })
        else:
            linux_origins: list[dict[str, Any]] = []
            host_arch = {"x86_64": "amd64", "amd64": "amd64", "aarch64": "arm64", "arm64": "arm64"}.get(
                platform.machine().lower(), platform.machine().lower()
            )
            deb_arch = str(pkg_json.get("arch") or host_arch)
            deb_path = app_out / f"{spec.slug}_{args.version}_{deb_arch}.deb"
            appdir_path = app_out / f"{spec.slug}.AppDir"
            for art in pkg_json.get("artifacts", []):
                p = Path(art["path"])
                if art.get("format") == "deb" and p.is_file():
                    deb_path = p
                elif art.get("format") == "appdir" and p.is_dir():
                    appdir_path = p
                if p.is_file() and p not in produced_files:
                    produced_files.append(p)
            if deb_path.is_file():
                linux_origins.append(verify_deb(deb_path, spec.app_id, spec.slug, args.version))
                if deb_path not in produced_files:
                    produced_files.append(deb_path)
            if appdir_path.is_dir():
                linux_origins.append(verify_appdir(appdir_path, spec.app_id, spec.slug))
            sym_archives: list[Path] = []
            if symbols_dir.is_dir():
                for cand in sorted(symbols_dir.glob(f"*-{args.version}-{deb_arch}-symbols.tar.gz")):
                    if cand.is_file():
                        sym_archives.append(cand)
                        debug_bytes += cand.stat().st_size
                        if cand not in produced_files:
                            produced_files.append(cand)
                if not sym_archives:
                    so_syms = sorted(
                        p for p in symbols_dir.rglob("*")
                        if p.is_file() and (p.name.endswith(".so") or ".so." in p.name or p.suffix in DEBUG_SUFFIXES)
                    )
                    if so_syms:
                        tar_out = symbols_dir / f"{spec.slug}-{args.version}-{deb_arch}-symbols.tar.gz"
                        sz, _ = _write_deterministic_tar_gz_entries(
                            [(sp.name, sp) for sp in so_syms], tar_out
                        )
                        sym_archives.append(tar_out)
                        debug_bytes += sz
                        produced_files.append(tar_out)
            sym_archive = next(
                (p for p in sym_archives if p.name == f"{spec.slug}-{args.version}-{deb_arch}-symbols.tar.gz"),
                sym_archives[0] if sym_archives else None,
            )
            byte_report = None
            if appdir_path.is_dir():
                parts = classify_installed_tree(appdir_path, spec.slug)
                comp = deb_path.stat().st_size if deb_path.is_file() else parts["installed_bytes"]
                byte_report = make_byte_report(parts, comp, debug_bytes)
            rehearsal = None
            if args.rehearse and deb_path.is_file():
                upgrade_deb: Path | None = None
                if getattr(args, "upgrade_deb", None):
                    upgrade_deb = Path(args.upgrade_deb).resolve()
                else:
                    sibling = app_out / f"{spec.slug}_0.1.1_{deb_arch}.deb"
                    if sibling.is_file() and sibling != deb_path:
                        upgrade_deb = sibling
                rehearsal = _rehearse_linux_deb(
                    spec, deb_path, out_dir / "rehearsal" / spec.slug, upgrade_deb_path=upgrade_deb
                )
            origin_ok = bool(linux_origins) and all(o["ok"] for o in linux_origins)
            report_apps.append({
                "app": spec.key,
                "id": spec.app_id,
                "version": args.version,
                "arch": deb_arch,
                "package_json": pkg_json,
                "origin": {"ok": origin_ok, "checks": linux_origins},
                "bytes": byte_report,
                "symbols_archive": str(sym_archive) if sym_archive else None,
                "symbols_archives": [str(p) for p in sym_archives],
                "rehearsal": rehearsal,
            })

    if produced_files:
        sums = write_sha256sums(out_dir, produced_files)
    else:
        sums = None

    all_ok = True
    for entry in report_apps:
        orig = entry.get("origin")
        if isinstance(orig, dict) and not orig.get("ok", False):
            all_ok = False
        reh = entry.get("rehearsal")
        if isinstance(reh, dict):
            for key in (
                "offline_restart_ok",
                "permission_revocation_ok",
                "upgrade_ok",
                "anti_downgrade_rejected",
                "rollback_ok",
                "uninstall_ok",
                "user_docs_intact",
            ):
                if key == "upgrade_ok" and reh.get("upgrade_ok") is None:
                    continue
                if not reh.get(key, False):
                    all_ok = False

    manifest = {
        "schema_version": 1,
        "order": "X03",
        "version": args.version,
        "published": False,
        "ok": all_ok,
        "sha256sums": str(sums) if sums else None,
        "apps": report_apps,
    }
    manifest_path = out_dir / "manifest.json"
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    if args.ed25519_key:
        sig_path, ok = _openssl_sign_and_verify_ed25519(manifest_path, Path(args.ed25519_key))
        if not ok:
            raise RuntimeError("Ed25519 manifest signature self-verification failed")
        manifest["ed25519_signature"] = str(sig_path)
    # Note: ed25519_signature covers the on-disk manifest.json bytes written before signing.
    print(json.dumps(manifest, indent=2))
    return 0 if all_ok else 1


def cmd_verify_origin(args: argparse.Namespace) -> int:
    path = Path(args.artifact).resolve()
    spec = APPS[args.app]
    if args.kind == "deb":
        res = verify_deb(path, spec.app_id, spec.slug, args.version)
    elif args.kind == "appdir":
        res = verify_appdir(path, spec.app_id, spec.slug)
    elif args.kind == "app":
        dsym = Path(args.dsym).resolve() if args.dsym else None
        res = verify_macos_app(path, spec.app_id, spec.slug, dsym)
    elif args.kind == "nsis":
        res = verify_nsis_script(path, spec.app_id, spec.slug, args.version)
    else:
        raise ValueError(f"unsupported kind: {args.kind}")
    print(json.dumps(res, indent=2))
    return 0 if res["ok"] else 1


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_pkg = sub.add_parser("package", help="Build, split symbols, verify, and optionally rehearse Notes/Dispatch.")
    p_pkg.add_argument("--slime", required=True, help="Path to slime CLI binary")
    p_pkg.add_argument("--out", required=True, help="Output directory")
    p_pkg.add_argument("--apps", nargs="+", choices=sorted(APPS), default=["notes", "dispatch"])
    p_pkg.add_argument("--version", default="0.1.0")
    p_pkg.add_argument("--format", default="app" if sys.platform == "darwin" else "deb,appimage")
    sym_group = p_pkg.add_mutually_exclusive_group()
    sym_group.add_argument("--debug-symbols", action="store_true", help="Build with --debug and emit companion .dSYM symbols archive")
    sym_group.add_argument("--no-strip", action="store_true", help="Build with --no-strip, preserve unstripped symbol table companion, and strip shipped binary")
    p_pkg.add_argument("--rehearse", action="store_true", help="Run disposable install/offline/revoke/upgrade/rollback/uninstall walk")
    p_pkg.add_argument("--upgrade-deb", default=None, help="Optional real 0.1.1 upgrade .deb for Linux rehearsal")
    p_pkg.add_argument("--ed25519-key", default=None, help="Optional PEM Ed25519 private key for local manifest signing")
    p_pkg.set_defaults(func=cmd_package)

    p_ver = sub.add_parser("verify-origin", help="Verify a single packaged artifact.")
    p_ver.add_argument("kind", choices=["deb", "appdir", "app", "nsis"])
    p_ver.add_argument("artifact")
    p_ver.add_argument("--app", choices=sorted(APPS), required=True)
    p_ver.add_argument("--version", default="0.1.0")
    p_ver.add_argument("--dsym", default=None)
    p_ver.set_defaults(func=cmd_verify_origin)

    args = parser.parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
