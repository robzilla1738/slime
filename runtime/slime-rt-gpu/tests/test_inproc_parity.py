#!/usr/bin/env python3
"""TDD test verifying G08 optional in-process zero-RPC GPU shared library ABI."""
from __future__ import annotations

import ctypes
import json
import os
import pathlib
import platform
import subprocess
import sys
import tempfile


def lib_ext() -> str:
    sysname = platform.system()
    if sysname == "Darwin":
        return "dylib"
    if sysname == "Windows":
        return "dll"
    return "so"


def main() -> int:
    rt_dir = pathlib.Path(__file__).resolve().parent.parent
    build_sh = rt_dir / "build.sh"
    ext = lib_ext()
    with tempfile.TemporaryDirectory(prefix="slime_g08_inproc_") as tmp:
        out = pathlib.Path(tmp)
        res = subprocess.run(["bash", str(build_sh), str(out)], capture_output=True, text=True)
        if res.returncode != 0:
            print(res.stdout, res.stderr, file=sys.stderr)
            return 1
        lib_name = (
            f"libslime_gpu_metal.{ext}"
            if platform.system() == "Darwin"
            else f"libslime_gpu_vulkan.{ext}"
        )
        lib_path = out / lib_name
        if not lib_path.is_file():
            print(f"FAIL: missing in-process shared library {lib_path}", file=sys.stderr)
            return 1
        lib = ctypes.CDLL(str(lib_path))
        probe = ctypes.create_string_buffer(4096)
        err = ctypes.create_string_buffer(512)
        rc = lib.slime_gpu_inproc_init(probe, len(probe), err, len(err))
        if rc != 0:
            print(f"FAIL: slime_gpu_inproc_init rc={rc} err={err.value!r}", file=sys.stderr)
            return 1
        info = json.loads(probe.value.decode("utf-8"))
        assert info["backend"] in ("metal", "vulkan"), info

        # Passing control: alloc/write/read round-trip.
        payload = bytes(range(64))
        assert lib.slime_gpu_inproc_alloc(1, len(payload), 1, err, len(err)) == 0
        assert lib.slime_gpu_inproc_write(1, 0, payload, len(payload), err, len(err)) == 0
        back = ctypes.create_string_buffer(len(payload))
        assert lib.slime_gpu_inproc_read(1, 0, back, len(payload), err, len(err)) == 0
        assert back.raw == payload

        # Fail-closed controls: stale handle + device_lost + recover.
        assert lib.slime_gpu_inproc_free(1, err, len(err)) == 0
        assert lib.slime_gpu_inproc_read(1, 0, back, 4, err, len(err)) != 0
        assert b"E_GPU_STALE_HANDLE" in err.value, err.value

        assert lib.slime_gpu_inproc_fault(b"device_lost", err, len(err)) == 0
        assert lib.slime_gpu_inproc_alloc(2, 16, 1, err, len(err)) != 0
        assert b"E_GPU_DEVICE_LOST" in err.value, err.value
        epoch = ctypes.c_uint64(0)
        assert lib.slime_gpu_inproc_recover(ctypes.byref(epoch), err, len(err)) == 0
        assert epoch.value >= 2, epoch.value
        assert lib.slime_gpu_inproc_alloc(2, 16, 1, err, len(err)) == 0
        assert lib.slime_gpu_inproc_free(2, err, len(err)) == 0

        lib.slime_gpu_inproc_shutdown()
        print(f"OK: {lib_name} backend={info['backend']} device={info['device_name']}")
        return 0


if __name__ == "__main__":
    raise SystemExit(main())
