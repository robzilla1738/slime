"""Build and boot the K03 RISC-V 32-bit `virt` OS kernel in QEMU.

Proves end-to-end:
  1. Real Slime `@no_alloc` kernel_core compiled to `riscv32-unknown-none-elf`.
  2. Sv32 hardware MMU paging enabled with W^X enforced.
  3. Two real U-mode processes execute ecall syscalls, privileged syscall denied,
     and deliberate Store Page Fault on read-only guard page caught & recovered.
  4. Real VirtIO-MMIO v2 `virtio-blk` writes/reads sector 1, resets & rejects stale
     completion epoch, recovers & writes/reads sector 2 — verified directly in the
     host disk image file after QEMU exits.
  5. Real VirtIO-MMIO v2 `virtio-net` + Slime Ethernet/ARP/IPv4/ICMP/TCP/HTTP serves
     live HTTP/1.1 200 OK HTML (`/`), 200 OK JSON (`/health`), and 404 (`/missing`)
     to real host TCP sockets over QEMU user-mode networking.
"""

from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import time

REPO_ROOT = Path(__file__).resolve().parents[3]
KERN = REPO_ROOT / "packages/kernel"
OS_DIR = KERN / "os"


def run(*cmd: str) -> str:
    return subprocess.check_output(cmd, text=True)


def fnv1a32(data: bytes) -> int:
    h = 2166136261
    for b in data:
        h = ((h ^ b) * 16777619) & 0xFFFFFFFF
    return h


def pick_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def http_raw(port: int, payload: bytes, timeout: float = 5.0) -> bytes:
    with socket.create_connection(("127.0.0.1", port), timeout=timeout) as sock:
        sock.settimeout(timeout)
        sock.sendall(payload)
        chunks = []
        while True:
            try:
                data = sock.recv(4096)
            except socket.timeout:
                break
            if not data:
                break
            chunks.append(data)
        return b"".join(chunks)


def http_get(port: int, path: str, timeout: float = 5.0) -> bytes:
    return http_raw(port, f"GET {path} HTTP/1.1\r\nHost: slime-k03\r\nConnection: close\r\n\r\n".encode(), timeout)


def main() -> int:
    slime_bin = os.environ.get("SLIME_BIN", "slime")
    with tempfile.TemporaryDirectory(prefix="slime-k03-os-") as td:
        work = Path(td)
        core_out = work / "core"
        triple = "riscv32-unknown-none-elf"
        cpu = ("-march=rv32imac_zicsr", "-mabi=ilp32")
        run(
            slime_bin, "build", "--target", "native", "--lib",
            "--target-triple", triple, "--release", "--opt", "size", "--emit-llvm",
            "--out", str(core_out), str(KERN / "core"),
        )
        ir, = core_out.glob("*.ll")
        imports = set(run("llvm-nm", "--undefined-only", "--just-symbol-name", *[str(p) for p in core_out.glob("*.o")]).split())
        if imports - {"__slime_trap", "memcpy", "memset"}:
            raise ValueError(f"forbidden runtime imports in kernel_core: {sorted(imports)}")

        boot_o = work / "boot.o"
        kern_o = work / "kernel.o"
        core_o = work / "core.o"
        buil_o = work / "builtins.o"
        run("clang", "-target", triple, *cpu, "-c", str(OS_DIR / "boot.S"), "-o", str(boot_o))
        run("clang", "-target", triple, *cpu, "-std=c11", "-Oz", "-ffreestanding",
            "-fno-builtin", "-fno-stack-protector", "-Wall", "-Wextra", "-Werror",
            "-I", str(OS_DIR), "-c", str(OS_DIR / "kernel.c"), "-o", str(kern_o))
        run("clang", "-target", triple, *cpu, "-Oz", "-ffreestanding", "-fno-builtin",
            "-Wall", "-Wextra", "-Werror", "-c", str(OS_DIR / "builtins.c"), "-o", str(buil_o))
        run("clang", "-target", triple, *cpu, "-Oz", "-ffreestanding", "-ffunction-sections",
            "-c", str(ir), "-o", str(core_o))

        elf = work / "slime_kernel.elf"
        run("ld.lld", "--no-undefined", "--gc-sections", "--no-relax",
            "-T", str(OS_DIR / "linker.ld"),
            str(boot_o), str(kern_o), str(core_o), str(buil_o), "-o", str(elf))
        unresolved = run("llvm-nm", "--undefined-only", "--just-symbol-name", str(elf)).split()
        if unresolved:
            raise ValueError(f"unresolved kernel symbols: {unresolved}")

        raw_bin = work / "slime_kernel.bin"
        run("llvm-objcopy", "-O", "binary", str(elf), str(raw_bin))

        # Blank 64 KiB disk image for VirtIO-blk persistence verification.
        disk = work / "disk.img"
        disk.write_bytes(b"\x00" * 65536)

        port = pick_free_port()
        cmd = [
            "qemu-system-riscv32",
            "-M", "virt",
            "-m", "64M",
            "-bios", "none",
            "-nographic",
            "-monitor", "none",
            "-global", "virtio-mmio.force-legacy=false",
            "-drive", f"file={disk},if=none,format=raw,id=hd0",
            "-device", "virtio-blk-device,drive=hd0",
            "-netdev", f"user,id=net0,hostfwd=tcp:127.0.0.1:{port}-:80",
            "-device", "virtio-net-device,netdev=net0",
            "-kernel", str(elf),
        ]

        uart_lines: list[str] = []
        ready_ev = threading.Event()
        proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)

        def reader() -> None:
            assert proc.stdout is not None
            for line in proc.stdout:
                uart_lines.append(line.rstrip("\r\n"))
                if "[OK] virtio-net READY" in line:
                    ready_ev.set()

        t = threading.Thread(target=reader, daemon=True)
        t.start()
        try:
            if not ready_ev.wait(timeout=15):
                raise RuntimeError("kernel did not reach virtio-net READY:\n" + "\n".join(uart_lines))
            # Give SLIRP hostfwd a moment to settle, then send real TCP HTTP requests.
            time.sleep(0.3)
            resp_root = http_get(port, "/").decode("utf-8", errors="replace")
            resp_health = http_get(port, "/health").decode("utf-8", errors="replace")
            resp_hack = http_get(port, "/hack").decode("utf-8", errors="replace")
            resp_404 = http_get(port, "/missing").decode("utf-8", errors="replace")
            resp_400 = http_raw(port, b"BADREQ\r\n\r\n").decode("utf-8", errors="replace")
        finally:
            proc.terminate()
            proc.wait(timeout=5)
            t.join(timeout=2)

        uart_text = "\n".join(uart_lines)
        for marker in (
            "[OK] Sv32 paging enabled",
            "W^X=enforced",
            "procs=2",
            "priv_denied=1",
            "page_faults_recovered=1",
            "[OK] virtio-blk sectors=1,2",
            "dma_recoveries=1",
            "[OK] virtio-net READY",
        ):
            if marker not in uart_text:
                raise AssertionError(f"missing kernel boot milestone `{marker}`:\n{uart_text}")

        if "HTTP/1.1 200 OK" not in resp_root or "Slime K03 Kernel" not in resp_root:
            raise AssertionError(f"bad GET / response:\n{resp_root}")
        if "page_faults_recovered=1" not in resp_root or "dma_recoveries=1" not in resp_root:
            raise AssertionError(f"missing live kernel telemetry in HTML:\n{resp_root}")
        if "HTTP/1.1 200 OK" not in resp_health or '{"ok":true}' not in resp_health:
            raise AssertionError(f"bad GET /health response:\n{resp_health}")
        if "HTTP/1.1 404 Not Found" not in resp_hack:
            raise AssertionError(f"GET /hack spoofed /health:\n{resp_hack}")
        if "HTTP/1.1 404 Not Found" not in resp_404:
            raise AssertionError(f"bad GET /missing response:\n{resp_404}")
        if "HTTP/1.1 400 Bad Request" not in resp_400:
            raise AssertionError(f"bad malformed HTTP response:\n{resp_400}")

        # Verify raw disk image bytes persisted by QEMU virtio-blk match expected FNV-1a32.
        disk_bytes = disk.read_bytes()
        exp_s1 = bytes((i * 7 + 0x53) & 0xFF for i in range(512))
        exp_s2 = bytes((i * 13 + 0xA9) & 0xFF for i in range(512))
        if disk_bytes[512:1024] != exp_s1:
            raise AssertionError("virtio-blk sector 1 did not persist accurately to disk image")
        if disk_bytes[1024:1536] != exp_s2:
            raise AssertionError("virtio-blk sector 2 (post-reset recovery) did not persist accurately")

        print(json.dumps({
            "machine": "qemu-system-riscv32 -M virt (bios=none)",
            "elf_bytes": elf.stat().st_size,
            "bin_bytes": raw_bin.stat().st_size,
            "elf_sha256": hashlib.sha256(elf.read_bytes()).hexdigest(),
            "bin_sha256": hashlib.sha256(raw_bin.read_bytes()).hexdigest(),
            "sector1_fnv32": f"0x{fnv1a32(exp_s1):08x}",
            "sector2_fnv32": f"0x{fnv1a32(exp_s2):08x}",
            "uart_milestones": uart_lines,
            "http_root_status": resp_root.splitlines()[0],
            "http_health_status": resp_health.splitlines()[0],
            "http_hack_status": resp_hack.splitlines()[0],
            "http_404_status": resp_404.splitlines()[0],
            "http_400_status": resp_400.splitlines()[0],
            "http_root_body": resp_root.split("\r\n\r\n", 1)[1].strip(),
        }, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
