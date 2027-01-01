#!/usr/bin/env python3
"""Cross-compile, link, and boot the K03 x86_64 Multiboot1 kernel in QEMU."""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile


def main() -> int:
    os_dir = os.path.dirname(os.path.abspath(__file__))
    with tempfile.TemporaryDirectory(prefix="slime-k03-x86_64-") as out:
        boot_o = os.path.join(out, "boot_x86_64.o")
        kern_o = os.path.join(out, "kernel_x86_64.o")
        elf64 = os.path.join(out, "k03_x86_64.elf")
        elf32 = os.path.join(out, "k03_x86_64_mb.elf")

        subprocess.run(
            [
                "clang",
                "--target=x86_64-unknown-none-elf",
                "-c",
                os.path.join(os_dir, "boot_x86_64.S"),
                "-o",
                boot_o,
            ],
            check=True,
        )
        subprocess.run(
            [
                "clang",
                "--target=x86_64-unknown-none-elf",
                "-ffreestanding",
                "-fno-stack-protector",
                "-mno-red-zone",
                "-O2",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-c",
                os.path.join(os_dir, "kernel.c"),
                "-o",
                kern_o,
            ],
            check=True,
        )
        subprocess.run(
            [
                "ld.lld",
                "--no-undefined",
                "-T",
                os.path.join(os_dir, "linker_x86_64.ld"),
                boot_o,
                kern_o,
                "-o",
                elf64,
            ],
            check=True,
        )
        # QEMU `-kernel` Multiboot1 expects a 32-bit ELF container.
        subprocess.run(
            ["llvm-objcopy", "-O", "elf32-i386", elf64, elf32],
            check=True,
        )
        proc = subprocess.run(
            [
                "qemu-system-x86_64",
                "-machine",
                "pc",
                "-m",
                "64M",
                "-kernel",
                elf32,
                "-nographic",
                "-serial",
                "stdio",
                "-monitor",
                "none",
                "-no-reboot",
                "-device",
                "isa-debug-exit,iobase=0xf4,iosize=0x04",
            ],
            capture_output=True,
            text=True,
            timeout=20,
        )
        # isa-debug-exit writes 0x00 -> QEMU exits (0 << 1) | 1 == 1.
        print(proc.stdout, end="")
        if proc.stderr:
            print(proc.stderr, file=sys.stderr, end="")
        required = (
            "[BOOT] Slime K03 x86_64 Multiboot1 kernel ready",
            "[OK] x86_64 long mode active EFER.LMA=1",
            "[OK] Multiboot1 magic verified 0x2BADB002",
        )
        missing = [line for line in required if line not in proc.stdout]
        if proc.returncode != 1 or missing:
            print(
                f"FAIL: rc={proc.returncode} (expected 1 from isa-debug-exit), missing={missing}",
                file=sys.stderr,
            )
            return 1
        print("k03_x86_64_boot: OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
