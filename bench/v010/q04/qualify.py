#!/usr/bin/env python3
"""Q04 installation and device qualification runner.

Executes every qualification check supported by the current host (clean install,
tampered-install fail-closed + repair, disconnected launch with build libraries
hidden, missing-device fail-closed, desktop installer unit suite, cross-target
descriptors & Clang freestanding probes, offline Linux container Wasm smoke,
offline Chrome WebGPU apps, and X10 plugin multi-host demo), and writes 29
separate SHA-256-sealed per-platform receipts without faking absent hardware.
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import posixpath
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(REPO / "tools/dist"))

import inventory as inv_mod  # noqa: E402
import receipts as rec_mod  # noqa: E402
import target_descriptors as td  # noqa: E402


def _host_target_id(system: str | None = None, machine: str | None = None) -> str:
    sys_name = platform.system() if system is None else system
    mach = platform.machine() if machine is None else machine
    key = (sys_name, mach)
    return {
        ("Darwin", "arm64"): "macos-arm64",
        ("Darwin", "x86_64"): "macos-x86_64",
        ("Linux", "x86_64"): "linux-x86_64-gnu",
        ("Linux", "aarch64"): "linux-arm64-gnu",
        ("Linux", "arm64"): "linux-arm64-gnu",
        ("Windows", "AMD64"): "windows-x86_64-msvc",
        ("Windows", "x86_64"): "windows-x86_64-msvc",
        ("Windows", "ARM64"): "windows-arm64-msvc",
    }.get(key, "unknown")


def parse_ldd_non_system(ldd_stdout: str) -> tuple[list[str], list[str]]:
    """Parse Linux `ldd` output into `(all_libs, non_system_libs)`."""
    libs: list[str] = []
    non_system: list[str] = []
    sys_prefixes = ("/lib/", "/usr/lib/", "/lib64/", "/usr/lib64/")
    for raw in ldd_stdout.splitlines():
        line = raw.strip()
        if not line or line.startswith("linux-vdso.so"):
            continue
        if "=>" in line:
            name, rhs = [p.strip() for p in line.split("=>", 1)]
            if rhs.startswith("not found"):
                libs.append(name)
                non_system.append(f"{name} (not found)")
                continue
            path = rhs.split(" (", 1)[0].strip()
        else:
            path = line.split(" (", 1)[0].strip()
        if not path:
            continue
        libs.append(path)
        norm = posixpath.normpath(path)
        if ".." in path.split("/"):
            non_system.append(f"{path} (traversal)")
            continue
        if norm.startswith("/lib/ld-linux") or norm.startswith("/lib64/ld-linux") or norm.startswith(sys_prefixes):
            continue
        non_system.append(path)
    return libs, non_system


def parse_windows_non_system_dlls(dump_stdout: str) -> tuple[list[str], list[str]]:
    """Parse `dumpbin /dependents` or `objdump -p` DLL names into `(all_dlls, non_system_dlls)`."""
    system_dlls = {
        "kernel32.dll",
        "ntdll.dll",
        "user32.dll",
        "gdi32.dll",
        "advapi32.dll",
        "shell32.dll",
        "ole32.dll",
        "ws2_32.dll",
        "bcrypt.dll",
        "crypt32.dll",
        "ucrtbase.dll",
        "msvcrt.dll",
        # Standard MSVC C runtime redistributable DLLs permitted for `/MD` Windows builds.
        "vcruntime140.dll",
        "vcruntime140_1.dll",
    }
    dlls: list[str] = []
    non_system: list[str] = []
    for raw in dump_stdout.splitlines():
        line = raw.strip()
        if line.lower().startswith("dll name:"):
            name = line.split(":", 1)[1].strip()
        elif line.lower().endswith(".dll") and " " not in line:
            name = line
        else:
            continue
        dlls.append(name)
        low = name.lower()
        if low in system_dlls or low.startswith("api-ms-win-") or low.startswith("ext-ms-win-"):
            continue
        non_system.append(name)
    return dlls, non_system


def _host_receipt_metadata(host_id: str, checks: dict[str, Any], host_all_ok: bool) -> dict[str, Any]:
    if host_id.startswith("macos-"):
        selected_path = f"native-{host_id} + CoreAudio/Metal/Chrome-WebGPU"
        fallback_sem = "WebGPU unavailable -> CPU Wasm + WebGL2/Canvas2D; missing device -> explicit BLOCKED"
        cmds = [
            "python3 -B bench/v010/q04/qualify.py --out <OUT>",
            "tools/dist/install.sh (tamper + checksum-name + repair + overwrite controls)",
            "env -i <isolated>/hello_q04",
        ]
    elif host_id.startswith("linux-"):
        selected_path = f"native-{host_id} + ALSA/PulseAudio/Vulkan/Chrome-WebGPU"
        fallback_sem = "Vulkan/WebGPU unavailable -> CPU Wasm + software/Canvas2D; missing device -> explicit BLOCKED"
        cmds = [
            "python3 -B bench/v010/q04/qualify.py --out <OUT>",
            "sh tools/dist/install.sh (tamper + checksum-name + repair + overwrite controls)",
            "env -i <isolated>/hello_q04",
            "python3 -B bench/v010/q04/gui_walk.py --mode web --out <OUT>/gui_walk.json",
        ]
    elif host_id.startswith("windows-"):
        selected_path = f"native-{host_id} + WASAPI/D3D12/Chrome-WebGPU"
        fallback_sem = "D3D12/WebGPU unavailable -> CPU Wasm + Canvas2D; missing device -> explicit BLOCKED"
        cmds = [
            "python -B bench/v010/q04/qualify.py --out <OUT>",
            "powershell -File tools/dist/install.ps1 (tamper + checksum + repair + overwrite controls)",
            "<isolated>/hello_q04.exe (stripped environment)",
            "python -B bench/v010/q04/gui_walk.py --mode web --out <OUT>/gui_walk.json",
        ]
    else:
        selected_path = f"native-{host_id}"
        fallback_sem = "missing device -> explicit BLOCKED"
        cmds = ["python3 -B bench/v010/q04/qualify.py --out <OUT>"]
    return {
        "status": "passed_on_hardware" if host_all_ok else "not_run_on_host",
        "selected_path": selected_path,
        "fallback_semantics": fallback_sem,
        "cmds": cmds,
        "summary": (
            f"host_all_ok={host_all_ok}, dist_suite={checks['dist_unit_suite']['ok']}, "
            f"tamper_repair={checks['failed_install_and_repair']['ok']}, "
            f"disconnected_launch={checks['disconnected_launch_hidden_libs']['ok']}"
        ),
    }


def _run(args: list[str], *, cwd: Path = REPO, env: dict[str, str] | None = None, timeout: int = 180) -> subprocess.CompletedProcess[str]:
    return subprocess.run(args, cwd=cwd, env=env, capture_output=True, text=True, timeout=timeout, check=False)


def _check_dist_tests() -> dict[str, Any]:
    tests = [
        "tools/dist/test_p08_dist.py",
        "tools/dist/test_pack_archive.py",
        "tools/dist/test_compare_toolchains.py",
        "tools/dist/test_stage_compiler.py",
        "tools/dist/test_x03_desktop_installers.py",
    ]
    results = {}
    all_ok = True
    for rel in tests:
        res = _run([sys.executable, "-B", rel], timeout=60)
        ok = res.returncode == 0
        all_ok = all_ok and ok
        tail = (res.stdout + res.stderr).strip().splitlines()[-1:] or [""]
        results[rel] = {"ok": ok, "rc": res.returncode, "tail": inv_mod.redact_text(tail[0], REPO)}
    return {"ok": all_ok, "tests": results}


def _check_failed_install_and_repair(slime_bin: Path) -> dict[str, Any]:
    ver_res = _run([str(slime_bin), "--version"])
    if ver_res.returncode != 0:
        return {"ok": False, "error": "slime --version failed"}
    version = ver_res.stdout.strip().removeprefix("slime ").strip()
    host_short = _host_target_id().removesuffix("-gnu").removesuffix("-msvc")
    if platform.system() == "Windows":
        shell = shutil.which("pwsh") or shutil.which("powershell")
        if not shell:
            return {"ok": False, "error": "PowerShell (pwsh/powershell) not found for install.ps1"}
        install_ps1 = REPO / "tools/dist/install.ps1"
        archive_name = f"slime-{version}-{host_short}.zip"
        with tempfile.TemporaryDirectory(prefix="q04-inst-") as tmp:
            td_path = Path(tmp)
            mirror = td_path / "mirror"
            mirror.mkdir()
            good_zip = mirror / archive_name
            with zipfile.ZipFile(good_zip, "w", compression=zipfile.ZIP_DEFLATED) as zf:
                zf.write(slime_bin, arcname="bin/slime.exe")
                zf.writestr("README.md", "Q04 staged archive\n")
            good_sha = inv_mod.sha256_file(good_zip)
            (mirror / f"{archive_name}.sha256").write_text(f"{good_sha}  {archive_name}\n", encoding="utf-8")

            bad_mirror = td_path / "bad_mirror"
            bad_mirror.mkdir()
            bad_bytes = bytearray(good_zip.read_bytes())
            bad_bytes[-1] ^= 0x01
            (bad_mirror / archive_name).write_bytes(bytes(bad_bytes))
            (bad_mirror / f"{archive_name}.sha256").write_text(f"{good_sha}  {archive_name}\n", encoding="utf-8")

            base_args = [shell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(install_ps1), "-Version", version, "-NoPath"]
            r_bad = _run([*base_args, "-BaseUrl", bad_mirror.as_uri(), "-InstallDir", str(td_path / "install_bad")], timeout=60)
            tamper_rejected = r_bad.returncode != 0 and not (td_path / "install_bad").exists()

            bad_name_mirror = td_path / "bad_name_mirror"
            bad_name_mirror.mkdir()
            shutil.copy2(good_zip, bad_name_mirror / archive_name)
            (bad_name_mirror / f"{archive_name}.sha256").write_text(f"{good_sha}  slime-0.0.0-bogus.zip\n", encoding="utf-8")
            r_name = _run([*base_args, "-BaseUrl", bad_name_mirror.as_uri(), "-InstallDir", str(td_path / "install_name")], timeout=60)
            # Note: install.ps1 checks the hash field; wrong sidecar name must still be rejected.
            bad_name_rejected = r_name.returncode != 0 and not (td_path / "install_name").exists()

            install_ok_dir = td_path / "install_ok"
            r_ok = _run([*base_args, "-BaseUrl", mirror.as_uri(), "-InstallDir", str(install_ok_dir)], timeout=60)
            r_test = _run([str(install_ok_dir / "bin/slime.exe"), "test", str(REPO / "examples/01_hello_math.slime")], timeout=60)
            r_overwrite = _run([*base_args, "-BaseUrl", mirror.as_uri(), "-InstallDir", str(install_ok_dir)], timeout=60)
            return {
                "ok": tamper_rejected and bad_name_rejected and r_ok.returncode == 0 and r_test.returncode == 0 and r_overwrite.returncode != 0,
                "version": version,
                "archive_sha256": good_sha,
                "tamper_rejected": tamper_rejected,
                "tamper_rc": r_bad.returncode,
                "bad_checksum_name_rejected": bad_name_rejected,
                "repair_install_rc": r_ok.returncode,
                "repaired_slime_test_rc": r_test.returncode,
                "overwrite_refused": r_overwrite.returncode != 0,
            }
    archive_name = f"slime-{version}-{host_short}.tar.gz"
    install_sh = REPO / "tools/dist/install.sh"

    with tempfile.TemporaryDirectory(prefix="q04-inst-") as tmp:
        td_path = Path(tmp)
        mirror = td_path / "mirror"
        mirror.mkdir()
        stage_root = td_path / f"slime-{version}-{host_short}"
        (stage_root / "bin").mkdir(parents=True)
        shutil.copy2(slime_bin, stage_root / "bin/slime")
        os.chmod(stage_root / "bin/slime", 0o755)
        (stage_root / "README.md").write_text("Q04 staged archive\n", encoding="utf-8")

        good_tar = mirror / archive_name
        with tarfile.open(good_tar, "w:gz") as tf:
            tf.add(stage_root, arcname=stage_root.name)
        good_sha = inv_mod.sha256_file(good_tar)
        sha_file = mirror / f"{archive_name}.sha256"
        sha_file.write_text(f"{good_sha}  {archive_name}\n", encoding="utf-8")

        # Negative control 1: 1-byte tampered archive must fail closed and leave no install.
        bad_mirror = td_path / "bad_mirror"
        bad_mirror.mkdir()
        bad_bytes = bytearray(good_tar.read_bytes())
        bad_bytes[-1] ^= 0x01
        (bad_mirror / archive_name).write_bytes(bytes(bad_bytes))
        (bad_mirror / f"{archive_name}.sha256").write_text(f"{good_sha}  {archive_name}\n", encoding="utf-8")

        env_bad = {
            **os.environ,
            "SLIME_VERSION": version,
            "SLIME_DOWNLOAD_BASE": bad_mirror.as_uri(),
            "SLIME_INSTALL_DIR": str(td_path / "install_bad"),
            "SLIME_BIN_DIR": str(td_path / "bin_bad"),
        }
        r_bad = _run(["sh", str(install_sh)], env=env_bad, timeout=60)
        tamper_rejected = r_bad.returncode != 0 and not (td_path / "install_bad").exists() and not (td_path / "bin_bad/slime").exists()

        # Negative control 2: wrong filename in checksum sidecar must fail closed.
        bad_name_mirror = td_path / "bad_name_mirror"
        bad_name_mirror.mkdir()
        shutil.copy2(good_tar, bad_name_mirror / archive_name)
        (bad_name_mirror / f"{archive_name}.sha256").write_text(f"{good_sha}  slime-0.0.0-bogus.tar.gz\n", encoding="utf-8")
        env_name = {
            **os.environ,
            "SLIME_VERSION": version,
            "SLIME_DOWNLOAD_BASE": bad_name_mirror.as_uri(),
            "SLIME_INSTALL_DIR": str(td_path / "install_name"),
            "SLIME_BIN_DIR": str(td_path / "bin_name"),
        }
        r_name = _run(["sh", str(install_sh)], env=env_name, timeout=60)
        bad_name_rejected = r_name.returncode != 0 and not (td_path / "install_name").exists()

        # Repair: clean install from verified archive + checksum, then execute slime test.
        install_ok_dir = td_path / "install_ok"
        bin_ok_dir = td_path / "bin_ok"
        env_ok = {
            **os.environ,
            "SLIME_VERSION": version,
            "SLIME_DOWNLOAD_BASE": mirror.as_uri(),
            "SLIME_INSTALL_DIR": str(install_ok_dir),
            "SLIME_BIN_DIR": str(bin_ok_dir),
        }
        r_ok = _run(["sh", str(install_sh)], env=env_ok, timeout=60)
        r_test = _run([str(bin_ok_dir / "slime"), "test", str(REPO / "examples/01_hello_math.slime")], timeout=60)
        # Negative control 3: install.sh refuses to overwrite an existing install.
        r_overwrite = _run(["sh", str(install_sh)], env=env_ok, timeout=60)
        return {
            "ok": tamper_rejected and bad_name_rejected and r_ok.returncode == 0 and r_test.returncode == 0 and r_overwrite.returncode != 0,
            "version": version,
            "archive_sha256": good_sha,
            "tamper_rejected": tamper_rejected,
            "tamper_rc": r_bad.returncode,
            "bad_checksum_name_rejected": bad_name_rejected,
            "repair_install_rc": r_ok.returncode,
            "repaired_slime_test_rc": r_test.returncode,
            "overwrite_refused": r_overwrite.returncode != 0,
        }


def _check_disconnected_launch(slime_bin: Path) -> dict[str, Any]:
    with tempfile.TemporaryDirectory(prefix="q04-disc-") as tmp:
        td_path = Path(tmp)
        src_path = td_path / "hello_q04.slime"
        src_path.write_text(
            "fn compute(a: i32, b: i32) -> i32 { a * 3 + b }\n"
            "pub fn main() -> i32 { if compute(14, 0) == 42 { 0 } else { 1 } }\n",
            encoding="utf-8",
        )
        out_dir = td_path / "build"
        out_dir.mkdir()
        build = _run([str(slime_bin), "build", str(src_path), "--release", "--out", str(out_dir)], timeout=120)
        bin_name = "hello_q04.exe" if platform.system() == "Windows" else "hello_q04"
        bin_path = out_dir / bin_name
        if build.returncode != 0 or not bin_path.is_file():
            return {"ok": False, "build_rc": build.returncode, "stderr": inv_mod.redact_text(build.stderr[-400:], REPO)}
        isolated = td_path / "empty_host"
        isolated.mkdir()
        standalone = isolated / bin_name
        shutil.copy2(bin_path, standalone)
        os.chmod(standalone, 0o755)
        # Run with build/dev/cargo/library env completely stripped.
        clean_run = _run([str(standalone)], cwd=isolated, env={}, timeout=30)
        libs: list[str] = []
        non_system_libs: list[str] = []
        dep_inspector: str | None = None
        if platform.system() == "Darwin" and shutil.which("otool"):
            dep_inspector = "otool"
            ot = _run(["otool", "-L", str(standalone)], timeout=15)
            for line in ot.stdout.splitlines()[1:]:
                dep = line.strip().split(" (", 1)[0]
                if not dep:
                    continue
                libs.append(dep)
                if not (dep.startswith("/usr/lib/") or dep.startswith("/System/Library/")):
                    non_system_libs.append(dep)
        elif platform.system() == "Linux" and shutil.which("ldd"):
            dep_inspector = "ldd"
            ld = _run(["ldd", str(standalone)], timeout=15)
            libs, non_system_libs = parse_ldd_non_system(ld.stdout)
        elif platform.system() == "Windows":
            if shutil.which("dumpbin"):
                dep_inspector = "dumpbin"
                db = _run(["dumpbin", "/dependents", str(standalone)], timeout=15)
                libs, non_system_libs = parse_windows_non_system_dlls(db.stdout)
            elif shutil.which("objdump"):
                dep_inspector = "objdump"
                od = _run(["objdump", "-p", str(standalone)], timeout=15)
                libs, non_system_libs = parse_windows_non_system_dlls(od.stdout)
        dep_tool_ok = dep_inspector is not None
        return {
            "ok": clean_run.returncode == 0 and dep_tool_ok and not non_system_libs,
            "binary_bytes": standalone.stat().st_size,
            "exit_code": clean_run.returncode,
            "dep_inspector": dep_inspector,
            "dep_tool_ok": dep_tool_ok,
            "linked_libs": libs,
            "non_system_libs": non_system_libs,
        }


def _check_missing_devices_blocked() -> dict[str, Any]:
    tool = REPO / "apps/mobile_host/tools/slime_run_device.py"
    tests = _run([sys.executable, "-B", "apps/mobile_host/tools/test_mobile_tools.py"], timeout=60)
    store = _run([sys.executable, "-B", "apps/mobile_host/tools/store_check.py"], timeout=60)
    with tempfile.TemporaryDirectory(prefix="q04-mob-") as tmp:
        r_ios = _run([sys.executable, "-B", str(tool), "--device", "ios-sim", "--app", tmp], timeout=30)
        r_and = _run([sys.executable, "-B", str(tool), "--device", "android", "--app", tmp], timeout=30)
    ios_blocked = r_ios.returncode != 0 and ("BLOCKED" in (r_ios.stdout + r_ios.stderr) or "missing" in (r_ios.stdout + r_ios.stderr).lower())
    and_blocked = r_and.returncode != 0 and ("BLOCKED" in (r_and.stdout + r_and.stderr) or "android" in (r_and.stdout + r_and.stderr).lower())
    return {
        "ok": tests.returncode == 0 and store.returncode == 0 and ios_blocked and and_blocked,
        "test_mobile_tools_rc": tests.returncode,
        "store_check_rc": store.returncode,
        "ios_sim_blocked": ios_blocked,
        "ios_sim_rc": r_ios.returncode,
        "android_blocked": and_blocked,
        "android_rc": r_and.returncode,
    }


def _check_wasm_and_docker(slime_bin: Path) -> dict[str, Any]:
    with tempfile.TemporaryDirectory(prefix="q04-wasm-") as tmp:
        out_dir = Path(tmp) / "out"
        out_dir.mkdir()
        build = _run([str(slime_bin), "build", str(REPO / "apps/orbit/orbit.slime"), "--release", "--lib", "--target", "web", "--emit-compute", "--out", str(out_dir)], timeout=120)
        wasm_path = out_dir / "orbit.wasm"
        if build.returncode != 0 or not wasm_path.is_file():
            return {"ok": False, "build_rc": build.returncode}
        wasm_bytes = wasm_path.read_bytes()
        magic_ok = wasm_bytes[:4] == b"\x00asm"
        docker_ok = False
        docker_note = "docker unavailable or image not cached"
        docker_bin = shutil.which("docker") or ("/usr/local/bin/docker" if Path("/usr/local/bin/docker").is_file() else None)
        if docker_bin:
            img = _run([docker_bin, "image", "inspect", "node:26-bookworm-slim", "--format", "{{.Id}}"], timeout=10)
            if img.returncode == 0:
                js = (
                    "const fs=require('node:fs');"
                    "const b=fs.readFileSync('/w/orbit.wasm');"
                    "const m=new WebAssembly.Module(b);"
                    "const inst=new WebAssembly.Instance(m);"
                    "const f=new Float32Array(inst.exports.memory.buffer);"
                    "f.set([0.5,0.25,0.0,1.0, 0,0,0,0],0);"
                    "inst.exports.__slime_batch_0(1,0,16,32);"
                    "if(!(Number.isFinite(f[8])&&f[8]===0.5))process.exit(2);"
                    "console.log('LINUX_CONTAINER_WASM_OK',process.arch,b.length);"
                )
                dr = _run([docker_bin, "run", "--rm", "--network=none", "-v", f"{out_dir}:/w:ro", "node:26-bookworm-slim", "node", "-e", js], timeout=60)
                docker_ok = dr.returncode == 0 and "LINUX_CONTAINER_WASM_OK" in dr.stdout
                docker_note = (dr.stdout or dr.stderr).strip().splitlines()[-1] if (dr.stdout or dr.stderr) else ""
            else:
                docker_note = "docker daemon unavailable or image not cached"
        docker_x64 = docker_ok and platform.machine() == "x86_64"
        docker_arm64 = docker_ok and platform.machine() in ("arm64", "aarch64")
        return {
            "ok": magic_ok,
            "wasm_bytes": len(wasm_bytes),
            "wasm_magic_ok": magic_ok,
            "docker_linux_arm64_offline_ok": docker_arm64,
            "docker_linux_x86_64_offline_ok": docker_x64,
            "docker_note": docker_note,
        }


def _check_cross_clang_freestanding(targets: list[dict[str, Any]]) -> dict[str, dict[str, Any]]:
    """Compile a minimal freestanding C unit for each non-host target to verify real codegen vs missing backend."""
    out: dict[str, dict[str, Any]] = {}
    clang = shutil.which("clang")
    if not clang:
        return out
    with tempfile.TemporaryDirectory(prefix="q04-cc-") as tmp:
        c_file = Path(tmp) / "probe.c"
        c_file.write_text("int slime_q04_add(int a, int b) { return a + b; }\n", encoding="utf-8")
        for t in targets:
            tid = t["id"]
            if t["tier"] == "planned":
                out[tid] = {"compiled": False, "note": "planned target (no LLVM backend)"}
                continue
            obj = Path(tmp) / f"{tid}.o"
            r = _run([clang, f"--target={t['triple']}", "-ffreestanding", "-O2", "-c", str(c_file), "-o", str(obj)], timeout=20)
            if r.returncode == 0 and obj.is_file():
                out[tid] = {"compiled": True, "obj_bytes": obj.stat().st_size, "note": "clang freestanding object ok"}
            else:
                msg = (r.stderr or "").strip().splitlines()
                out[tid] = {"compiled": False, "note": inv_mod.redact_text(msg[0] if msg else "compile failed", REPO)}
    return out


def _check_browser_apps(slime_bin: Path) -> dict[str, Any]:
    env = {**os.environ, "SLIME_BIN": str(slime_bin)}
    with tempfile.TemporaryDirectory(prefix="q04-web-") as tmp:
        orb = Path(tmp) / "orbit"
        flu = Path(tmp) / "fluid"
        b1 = _run(["node", "apps/orbit/build.mjs", str(orb), "--mini"], env=env, timeout=120)
        b2 = _run(["node", "apps/fluid/build.mjs", str(flu)], env=env, timeout=120)
        if b1.returncode != 0 or b2.returncode != 0:
            return {"ok": False, "orbit_build_rc": b1.returncode, "fluid_build_rc": b2.returncode}
        v1 = _run(["node", "apps/orbit/verify_x06.mjs", str(orb)], env=env, timeout=120)
        v2 = _run(["node", "apps/fluid/verify.mjs", str(flu)], env={**env, "SLIME_REQUIRE_GPU": "1"}, timeout=120)
        return {
            "ok": v1.returncode == 0 and v2.returncode == 0,
            "orbit_verify_rc": v1.returncode,
            "fluid_verify_rc": v2.returncode,
            "orbit_mini_ok": v1.returncode == 0,
            "fluid_webgpu_ok": v2.returncode == 0,
        }


def _check_plugin_and_audio(slime_bin: Path) -> dict[str, Any]:
    env = {**os.environ, "SLIME_BIN": str(slime_bin)}
    demo = _run(["bash", "apps/plugin_editor_demo/run_demo.sh"], env=env, timeout=180)
    a1 = _run([str(slime_bin), "check", "--offline", "apps/slime_audio_synth"], timeout=60)
    a2 = _run([str(slime_bin), "check", "--offline", "apps/slime_audio_fx"], timeout=60)
    return {
        "ok": demo.returncode == 0 and a1.returncode == 0 and a2.returncode == 0,
        "plugin_editor_demo_rc": demo.returncode,
        "audio_synth_check_rc": a1.returncode,
        "audio_fx_check_rc": a2.returncode,
    }


def run_qualification(out_dir: Path, slime_bin: Path, *, skip_slow: bool = False) -> dict[str, Any]:
    out_dir.mkdir(parents=True, exist_ok=True)
    receipts_dir = out_dir / "receipts"
    receipts_dir.mkdir(parents=True, exist_ok=True)

    git_commit = (_run(["git", "rev-parse", "HEAD"]).stdout or "unknown").strip()
    slime_sha = inv_mod.sha256_file(slime_bin)
    inv = inv_mod.collect_inventory(slime_bin=slime_bin, repo_root=REPO)
    inv_sha = inv_mod.canonical_sha256(inv)
    (out_dir / "inventory.json").write_text(json.dumps(inv, indent=2, sort_keys=True) + "\n", encoding="utf-8")

    desc = td.load_descriptors_from_rust(REPO / "crates/slime-llvm/src/targets/mod.rs")
    (out_dir / "targets.json").write_text(json.dumps(desc, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    targets = desc["targets"]

    checks: dict[str, Any] = {
        "dist_unit_suite": _check_dist_tests(),
        "failed_install_and_repair": _check_failed_install_and_repair(slime_bin),
        "disconnected_launch_hidden_libs": _check_disconnected_launch(slime_bin),
        "missing_devices_blocked": _check_missing_devices_blocked(),
        "wasm_and_docker": _check_wasm_and_docker(slime_bin),
    }
    if not skip_slow:
        checks["browser_offline_apps"] = _check_browser_apps(slime_bin)
        checks["plugin_and_audio"] = _check_plugin_and_audio(slime_bin)
    clang_probes = _check_cross_clang_freestanding(targets)
    checks["clang_freestanding_probes"] = clang_probes
    (out_dir / "checks.json").write_text(json.dumps(checks, indent=2, sort_keys=True) + "\n", encoding="utf-8")

    host_id = _host_target_id()
    required_checks = (
        "dist_unit_suite",
        "failed_install_and_repair",
        "disconnected_launch_hidden_libs",
        "missing_devices_blocked",
        "wasm_and_docker",
        "browser_offline_apps",
        "plugin_and_audio",
    )
    host_all_ok = (not skip_slow) and all(bool(checks.get(k, {}).get("ok")) for k in required_checks)
    receipt_hashes: dict[str, str] = {}

    for t in targets:
        tid = t["id"]
        probe = clang_probes.get(tid, {})
        emulator: str | None = None
        if tid == host_id:
            meta = _host_receipt_metadata(host_id, checks, host_all_ok)
            status = meta["status"]
            selected_path = meta["selected_path"]
            fallback_sem = meta["fallback_semantics"]
            cmds = meta["cmds"]
            summary = meta["summary"]
        elif tid == "wasm32-browser" and checks["wasm_and_docker"]["wasm_magic_ok"]:
            status = "passed_on_hardware" if (not skip_slow and checks.get("browser_offline_apps", {}).get("ok")) else "cross_compiled_only"
            selected_path = "wasm32-unknown-unknown + Chrome headless WebGPU/CPU + Orbit Mini (<3KB gz)"
            fallback_sem = "WebGPU absent -> Wasm CPU; streaming unavailable on file:// -> buffered compile"
            cmds = ["node apps/orbit/build.mjs <out> --mini", "node apps/orbit/verify_x06.mjs <out>"]
            summary = f"wasm_bytes={checks['wasm_and_docker']['wasm_bytes']}, docker_linux_arm64_offline={checks['wasm_and_docker']['docker_linux_arm64_offline_ok']}, docker_linux_x86_64_offline={checks['wasm_and_docker'].get('docker_linux_x86_64_offline_ok', False)}"
        elif tid == "linux-arm64-gnu" and checks["wasm_and_docker"]["docker_linux_arm64_offline_ok"]:
            status = "passed_in_emulator"
            emulator = "Docker Desktop aarch64 node:26-bookworm-slim (--network=none)"
            selected_path = "offline Linux aarch64 container executing Slime orbit.wasm"
            fallback_sem = "full native Linux desktop installer walk remains open on physical host"
            cmds = ["docker run --rm --network=none node:26-bookworm-slim node -e <orbit.wasm check>"]
            summary = checks["wasm_and_docker"]["docker_note"]
        elif tid == "linux-x86_64-gnu" and checks["wasm_and_docker"].get("docker_linux_x86_64_offline_ok"):
            status = "passed_in_emulator"
            emulator = "Docker x86_64 node:26-bookworm-slim (--network=none)"
            selected_path = "offline Linux x86_64 container executing Slime orbit.wasm"
            fallback_sem = "full native Linux desktop installer walk remains open on physical host"
            cmds = ["docker run --rm --network=none node:26-bookworm-slim node -e <orbit.wasm check>"]
            summary = checks["wasm_and_docker"]["docker_note"]
        elif tid.startswith("android-") and not inv["os_sdk"].get("android_sdk"):
            status = "blocked_missing_toolchain"
            selected_path = "none (Android SDK/NDK/Gradle absent on host)"
            fallback_sem = "fail-closed BLOCKED via apps/mobile_host/tools/slime_run_device.py"
            cmds = ["python3 -B apps/mobile_host/tools/slime_run_device.py --device android --app <dir>"]
            summary = f"android_blocked={checks['missing_devices_blocked']['android_blocked']}"
        elif tid == "ios-arm64":
            status = "blocked_missing_toolchain"
            selected_path = "none (libmobile_core_sim.a / physical iPhone absent)"
            fallback_sem = "fail-closed BLOCKED via apps/mobile_host/tools/slime_run_device.py"
            cmds = ["python3 -B apps/mobile_host/tools/slime_run_device.py --device ios-sim --app <dir>"]
            summary = f"ios_sim_blocked={checks['missing_devices_blocked']['ios_sim_blocked']}"
        elif t["tier"] == "planned":
            status = "blocked_missing_toolchain"
            selected_path = "none (planned target; backend not implemented)"
            fallback_sem = "explicit unsupported target error"
            cmds = []
            summary = probe.get("note", "planned target")
        elif probe.get("compiled"):
            status = "cross_compiled_only"
            selected_path = f"clang --target={t['triple']} -ffreestanding -O2 -c"
            fallback_sem = "runtime execution requires physical device or provisioned OS image"
            cmds = [f"clang --target={t['triple']} -ffreestanding -O2 -c probe.c -o {tid}.o"]
            summary = f"freestanding object compiled ({probe['obj_bytes']} B); hardware execution open"
        else:
            status = "not_run_on_host"
            selected_path = "none (hardware/SDK absent on macOS arm64 host)"
            fallback_sem = "no fallback claimed; remains open under Q04 external hardware check"
            cmds = []
            summary = probe.get("note", "not run on this host")

        constraints = [f"tier={t['tier']}", f"usize={t['usize_rule']['rule_id']}"]
        if t.get("backend_plan_doc"):
            constraints.append(f"plan={t['backend_plan_doc']}")
        rec = rec_mod.make_receipt(
            target=t,
            status=status,
            selected_path=selected_path,
            fallback_semantics=fallback_sem,
            feature_constraints=constraints,
            git_commit=git_commit,
            slime_sha256=slime_sha,
            inventory_sha256=inv_sha,
            evidence_commands=cmds,
            observed_summary=summary,
            emulator=emulator,
        )
        (receipts_dir / f"{tid}.json").write_text(json.dumps(rec, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        receipt_hashes[tid] = rec["receipt_sha256"]

    allowed_hw = frozenset({host_id, "wasm32-browser"})
    counts = {}
    for tid in receipt_hashes:
        r = json.loads((receipts_dir / f"{tid}.json").read_text(encoding="utf-8"))
        counts[r["status"]] = counts.get(r["status"], 0) + 1

    summary_obj = {
        "schema": "slime.q04.summary.v1",
        "git_commit": git_commit,
        "host_target_id": host_id,
        "slime_sha256": slime_sha,
        "inventory_sha256": inv_sha,
        "target_count": len(targets),
        "status_counts": dict(sorted(counts.items())),
        "core_checks_ok": host_all_ok,
        "receipt_sha256": dict(sorted(receipt_hashes.items())),
    }
    (out_dir / "summary.json").write_text(json.dumps(summary_obj, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    rec_mod.verify_receipt_bundle(out_dir, expected_target_ids=[t["id"] for t in targets], allowed_hardware_ids=allowed_hw)
    return summary_obj


def main() -> int:
    ap = argparse.ArgumentParser(description="Run Q04 installation and device qualification.")
    ap.add_argument("--out", required=True, type=Path)
    ap.add_argument("--slime", required=True, type=Path)
    ap.add_argument("--skip-slow", action="store_true")
    args = ap.parse_args()
    summary = run_qualification(args.out.resolve(), args.slime.resolve(), skip_slow=args.skip_slow)
    print(json.dumps(summary, indent=2, sort_keys=True))
    return 0 if summary["core_checks_ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
