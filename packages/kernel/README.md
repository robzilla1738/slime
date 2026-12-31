# Slime Kernel & Linux Module (`packages/kernel`)

Order **K03** deliverables — pure `@no_alloc` Slime kernel logic shared by a Linux kernel module interface and a bootable RISC-V 32-bit (`virt`) freestanding OS kernel.

## Components

| Path | Description |
| --- | --- |
| `packages/kernel/core/` | Untrusted `@no_alloc` Slime library exporting Sv32 PTE/W^X validators, bounded DMA state machine & reset epoch recovery, round-robin scheduler, U-mode syscall guard, RFC 1071 checksum, Ethernet/IPv4/TCP/HTTP helpers, bounded kmod ring checks, and FNV-1a32 |
| `packages/kernel/linux_mod/` | Dual-target Linux module (`/dev/slime_k03`, `Kbuild`, `Makefile`, `_Static_assert` ABI header `slime_kmod_abi.h`, `slime_kmod.c`, and 100k-op multi-threaded ASan/UBSan/TSan host checker `check_kmod_host.c`) |
| `packages/kernel/os/` | Bootable RISC-V 32-bit QEMU `virt` OS kernel (`boot.S`, `linker.ld`, `kernel_abi.h`, `kernel.c`, `builtins.c`, `build_and_boot.py`) with real Sv32 paging, U-mode processes & Store Page Fault recovery, VirtIO-MMIO v2 `virtio-blk` storage with DMA reset recovery, and `virtio-net` ARP/IPv4/ICMP/TCP/HTTP server |

## Quickstart

```sh
slime test packages/kernel/core
python3 -B packages/kernel/os/build_and_boot.py
```

On a Linux host with kernel headers installed:

```sh
cd packages/kernel/linux_mod && make && make check
```

## Open External Checks

- Physical bare-metal machine that may be wiped to boot the kernel (`OWNER-LIST.md`).
- Live Linux kernel `insmod`/`rmmod` + KASAN/lockdep/kmemleak/sparse run on a Linux host with kernel headers (Docker daemon is stopped on the macOS build host).
