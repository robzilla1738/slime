#!/usr/bin/env python3
"""Redacted host/device/toolchain inventory collector for Q04 qualification."""

from __future__ import annotations

import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any

REQUIRED_SECTIONS = (
    "os",
    "cpu",
    "os_sdk",
    "device",
    "driver",
    "browser",
    "audio_host",
    "runtime",
    "profile",
    "loader",
    "privileges",
)

FORBIDDEN_PATH_TOKENS = (
    "/" + "Users" + "/",
    "/" + "home" + "/",
    "/" + "var" + "/" + "folders" + "/",
    "C:\\" + "Users" + "\\",
)


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def canonical_sha256(obj: Any) -> str:
    data = json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=True).encode("utf-8")
    return hashlib.sha256(data).hexdigest()


def redact_text(value: str, repo_root: Path | None = None) -> str:
    out = value
    home = os.environ.get("HOME", "")
    if home:
        out = out.replace(home, "<HOME>")
    if repo_root is not None:
        out = out.replace(str(repo_root.resolve()), "<REPO>")
    for tok in FORBIDDEN_PATH_TOKENS:
        if tok in out:
            out = re.sub(re.escape(tok) + r"[^/\s\\:\"']+", "<REDACTED_PATH>", out)
    return out


def scan_for_leaks(obj: Any, path: str = "$") -> list[str]:
    hits: list[str] = []
    if isinstance(obj, str):
        for tok in FORBIDDEN_PATH_TOKENS:
            if tok in obj:
                hits.append(f"{path}: contains forbidden token {tok!r}")
    elif isinstance(obj, dict):
        for k, v in obj.items():
            hits.extend(scan_for_leaks(str(k), f"{path}.<key:{k}>"))
            hits.extend(scan_for_leaks(v, f"{path}.{k}"))
    elif isinstance(obj, list):
        for i, v in enumerate(obj):
            hits.extend(scan_for_leaks(v, f"{path}[{i}]"))
    return hits


def _cmd(args: list[str], timeout: int = 10) -> str | None:
    try:
        res = subprocess.run(args, capture_output=True, text=True, timeout=timeout, check=False)
        if res.returncode != 0:
            return None
        return res.stdout.strip()
    except (OSError, subprocess.SubprocessError):
        return None


def _tool_info(name: str, version_args: list[str], explicit_path: Path | None = None) -> dict[str, Any]:
    p = explicit_path if explicit_path is not None else (Path(w) if (w := shutil.which(name)) else None)
    if p is None or not p.is_file():
        return {"available": False, "version": None, "sha256": None}
    ver = _cmd([str(p), *version_args])
    first = ver.splitlines()[0].strip() if ver else None
    try:
        digest = sha256_file(p)
    except OSError:
        digest = None
    return {"available": True, "version": first, "sha256": digest}


def _collect_os() -> dict[str, Any]:
    sysname = platform.system()
    info: dict[str, Any] = {
        "system": sysname,
        "release": platform.release(),
        "machine": platform.machine(),
    }
    if sysname == "Darwin":
        info["product_name"] = _cmd(["sw_vers", "-productName"])
        info["product_version"] = _cmd(["sw_vers", "-productVersion"])
        info["build_version"] = _cmd(["sw_vers", "-buildVersion"])
    elif sysname == "Linux" and Path("/etc/os-release").is_file():
        text = Path("/etc/os-release").read_text(encoding="utf-8", errors="replace")
        m = re.search(r'^PRETTY_NAME="?(.*?)"?$', text, re.M)
        if m:
            info["product_version"] = m.group(1)
    return info


def _collect_cpu() -> dict[str, Any]:
    info: dict[str, Any] = {
        "arch": platform.machine(),
        "logical_cores": os.cpu_count(),
        "brand": None,
        "features": [],
    }
    if platform.system() == "Darwin":
        info["brand"] = _cmd(["sysctl", "-n", "machdep.cpu.brand_string"])
        feats: list[str] = []
        for key in ("hw.optional.neon", "hw.optional.arm.FEAT_AES", "hw.optional.arm.FEAT_SHA256",
                    "hw.optional.arm.FEAT_FP16", "hw.optional.arm.FEAT_DotProd", "hw.optional.arm.FEAT_SME",
                    "hw.optional.avx2_0"):
            val = _cmd(["sysctl", "-n", key])
            if val == "1":
                feats.append(key.removeprefix("hw.optional."))
        info["features"] = feats
    elif platform.system() == "Linux" and Path("/proc/cpuinfo").is_file():
        text = Path("/proc/cpuinfo").read_text(encoding="utf-8", errors="replace")
        m_brand = re.search(r"^model name\s*:\s*(.+)$", text, re.M)
        if m_brand:
            info["brand"] = m_brand.group(1).strip()
        m_flags = re.search(r"^(?:flags|Features)\s*:\s*(.+)$", text, re.M)
        if m_flags:
            info["features"] = m_flags.group(1).split()[:32]
    return info


def _collect_sdk() -> dict[str, Any]:
    if platform.system() == "Darwin":
        return {
            "kind": "macos-sdk",
            "sdk_version": _cmd(["xcrun", "--show-sdk-version"]),
            "xcode_version": ((_cmd(["xcodebuild", "-version"]) or "").splitlines() or [None])[0] if shutil.which("xcodebuild") else None,
            "ios_sim_sdk": _cmd(["xcrun", "--sdk", "iphonesimulator", "--show-sdk-version"]),
            "android_sdk": bool(os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT")),
        }
    return {
        "kind": platform.system().lower(),
        "sdk_version": None,
        "android_sdk": bool(os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT")),
    }


def _collect_device_and_driver() -> tuple[dict[str, Any], dict[str, Any]]:
    device: dict[str, Any] = {"gpu_vendor": None, "gpu_model": None, "metal_family": None}
    driver: dict[str, Any] = {"display_api": None, "gpu_driver": None}
    if platform.system() == "Darwin":
        raw = _cmd(["system_profiler", "SPDisplaysDataType", "-json"], timeout=15)
        if raw:
            try:
                data = json.loads(raw)
                items = data.get("SPDisplaysDataType") or []
                if items:
                    first = items[0]
                    device["gpu_model"] = first.get("sppci_model")
                    device["gpu_vendor"] = first.get("spdisplays_vendor")
                    device["gpu_cores"] = first.get("sppci_cores")
                    device["metal_family"] = first.get("spdisplays_mtlgpufamilysupport")
                    driver["display_api"] = "Metal"
                    driver["gpu_driver"] = first.get("spdisplays_mtlgpufamilysupport")
            except json.JSONDecodeError:
                pass
    return device, driver


def _collect_browsers() -> dict[str, Any]:
    chrome_candidates = (
        Path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
        Path("/usr/bin/google-chrome"),
        Path("/usr/bin/chromium"),
    )
    chrome = next((p for p in chrome_candidates if p.is_file()), None)
    safari_driver = Path("/usr/bin/safaridriver")
    pw_cache = Path.home() / "Library/Caches/ms-playwright"
    ff_pw = sorted(pw_cache.glob("firefox-*/firefox/Nightly.app/Contents/MacOS/firefox")) if pw_cache.is_dir() else []
    wk_pw = sorted(pw_cache.glob("webkit-*/pw_run.sh")) if pw_cache.is_dir() else []
    return {
        "chrome": _tool_info("chrome", ["--version"], chrome) if chrome else {"available": False},
        "firefox_nightly": _tool_info("firefox", ["--version"], ff_pw[-1]) if ff_pw else {"available": False},
        "safaridriver": {"available": safari_driver.is_file(), "version": _cmd([str(safari_driver), "--version"]) if safari_driver.is_file() else None},
        "playwright_webkit_cache": bool(wk_pw),
    }


def _collect_audio() -> dict[str, Any]:
    if platform.system() == "Darwin":
        raw = _cmd(["system_profiler", "SPAudioDataType", "-json"], timeout=15)
        output_count = 0
        sample_rates: set[int] = set()
        if raw:
            try:
                data = json.loads(raw)
                for bus in data.get("SPAudioDataType") or []:
                    for item in bus.get("_items") or []:
                        if item.get("coreaudio_device_output"):
                            output_count += 1
                        if sr := item.get("coreaudio_device_srate"):
                            try:
                                sample_rates.add(int(sr))
                            except (TypeError, ValueError):
                                pass
            except json.JSONDecodeError:
                pass
        return {"api": "CoreAudio", "output_device_count": output_count, "sample_rates": sorted(sample_rates)}
    return {"api": "unknown", "output_device_count": 0, "sample_rates": []}


def _collect_runtimes(slime_bin: Path | None) -> dict[str, Any]:
    return {
        "slime": _tool_info("slime", ["--version"], slime_bin),
        "rustc": _tool_info("rustc", ["--version"]),
        "clang": _tool_info("clang", ["--version"]),
        "wasm_ld": _tool_info("wasm-ld", ["--version"]),
        "node": _tool_info("node", ["--version"]),
        "python3": {"available": True, "version": platform.python_version(), "sha256": sha256_file(Path(sys.executable))},
        "go": _tool_info("go", ["version"]),
        "dotnet": _tool_info("dotnet", ["--version"]),
        "docker": _tool_info("docker", ["--version"]),
        "qemu_system_arm": _tool_info("qemu-system-arm", ["--version"]),
        "qemu_system_aarch64": _tool_info("qemu-system-aarch64", ["--version"]),
        "qemu_system_riscv32": _tool_info("qemu-system-riscv32", ["--version"]),
        "qemu_system_x86_64": _tool_info("qemu-system-x86_64", ["--version"]),
        "adb": _tool_info("adb", ["version"]),
        "gradle": _tool_info("gradle", ["--version"]),
    }


def _is_privileged() -> bool:
    if platform.system() == "Windows":
        try:
            import ctypes
            return bool(ctypes.windll.shell32.IsUserAnAdmin())
        except (AttributeError, OSError):
            return False
    return hasattr(os, "geteuid") and os.geteuid() == 0


def collect_inventory(slime_bin: Path | None = None, profile: str = "release", repo_root: Path | None = None) -> dict[str, Any]:
    device, driver = _collect_device_and_driver()
    sys_name = platform.system()
    is_root = _is_privileged()
    inv: dict[str, Any] = {
        "schema": "slime.q04.inventory.v1",
        "os": _collect_os(),
        "cpu": _collect_cpu(),
        "os_sdk": _collect_sdk(),
        "device": device,
        "driver": driver,
        "browser": _collect_browsers(),
        "audio_host": _collect_audio(),
        "runtime": _collect_runtimes(slime_bin),
        "profile": {"build_profile": profile, "offline_mode": True},
        "loader": {
            "dynamic_loader": "dyld" if sys_name == "Darwin" else ("ntdll.dll" if sys_name == "Windows" else "ld.so"),
            "dyld_library_path_set": bool(os.environ.get("DYLD_LIBRARY_PATH")),
            "ld_library_path_set": bool(os.environ.get("LD_LIBRARY_PATH")),
        },
        "privileges": {
            "is_root": is_root,
            "uid_category": "root" if is_root else "unprivileged",
            "macos_sip": _cmd(["csrutil", "status"]) if sys_name == "Darwin" else None,
        },
    }
    leaks = scan_for_leaks(inv)
    if leaks:
        raise ValueError(f"inventory contains unredacted personal paths: {leaks}")
    return inv


def main() -> int:
    slime = Path(os.environ["SLIME_BIN"]) if os.environ.get("SLIME_BIN") else None
    inv = collect_inventory(slime_bin=slime, repo_root=Path(__file__).resolve().parents[3])
    print(json.dumps(inv, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
