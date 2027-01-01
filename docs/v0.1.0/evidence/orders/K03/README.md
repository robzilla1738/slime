# K03 · Write a kernel and a Linux module

- **Work order:** `docs/v0.1.0/work/K03.md`
- **Branch:** `v0.1.0/work/K03-write-a-kernel-and-a-linux-module`
- **Base branch:** `v0.1.0/integration` (`08e436e2`)
- **Applicable scorecard rows:** `A01`, `A21`
- **Host / toolchain:** macOS ARM64 (`Darwin 27.3.0 arm64`), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang 23.1.8`, `Homebrew LLD 23.1.8`, `QEMU emulator version 11.2.0` (`qemu-system-riscv32`), `Python 3.15.3`
- **Scope:** `packages/kernel/` and `docs/v0.1.0/evidence/orders/K03/` only (zero compiler, runtime, or workspace config edits)

## Deliverables

1. **Shared untrusted `@no_alloc` Slime kernel core (`packages/kernel/core/`):**
   - Pure Slime (`0` `trusted`, `0` `extern "c"`, `0` raw pointers, `0` allocation; compiled native Mach-O code size `1,300 B`, freestanding RV32IMAC linked with zero unresolved/allocator symbols).
   - Exports Sv32 PTE builder & W^X/alignment/write-only validators, bounded DMA range/submit/complete/reclaim/epoch-recovery state machine, fair round-robin 8-slot scheduler, U-mode syscall privilege guard, RFC 1071 internet checksum, Ethernet/IPv4 validators, TCP state machine, HTTP route classifier, bounded `kmod` ring guards, and FNV-1a32.

2. **Linux kernel module interface (`packages/kernel/linux_mod/`):**
   - Real `Kbuild`/`Makefile` dual-target module (`/dev/slime_k03`, `miscdevice`, `mutex`-serialized ring + DMA lease state, `memzero_explicit` copy-buffer zeroing, rollback on `misc_register` failure, deregister-then-free exit).
   - `slime_kmod_abi.h`: strict `_Static_assert` checks on struct sizes (`slime_kmod_stats == 32 B`, `slime_kmod_msg == 272 B`), offsets, and 32-bit ABI widths across the C <-> Slime edge.
   - `check_kmod_host.c`: links exact `slime_kmod.c` state machine against real compiled `libkernel_core.a` under `-std=c11 -Wall -Wextra -Werror -pedantic`, ASan+UBSan, and TSan with negative controls (0/257-byte push, empty pop, ring overflow drop, DMA double-submit, premature reclaim, stale completion, reset epoch recovery) and a **100,000-op 4-thread sustained stress run**.

3. **Bootable freestanding RISC-V 32-bit OS kernel (`packages/kernel/os/`):**
   - `boot.S` + `linker.ld` + `kernel_abi.h` (`_Static_assert` VirtIO v2 struct sizes & offsets) + `kernel.c` + `builtins.c` + `build_and_boot.py`.
   - Boots M-mode -> S-mode (`-M virt -m 64M -bios none -global virtio-mmio.force-legacy=false`).
   - Enables real **Sv32 hardware MMU paging** (`1,027` PTEs, W^X enforced, kernel `U=0` vs user `U=1` isolated at `0x80400000`, read-only guard page at `0x80402000`).
   - Runs **two real U-mode processes** (`u_proc_a`, `u_proc_b`) scheduled via Slime `sk_sched_next`: `7` `ecall` syscalls, `1` privileged syscall (`SYS_KMOD_ADMIN`) denied with `KERR_PRIV_DENIED`, and `1` deliberate Store Page Fault (`scause=15` at `0x80402000`) caught & recovered in S-mode.
   - Drives real **VirtIO-MMIO v2 `virtio-blk`** (bounded DMA descriptors validated by Slime): writes/reads sector `1` (`fnv1=0xba9dd1c5`), resets device & rejects pre-reset stale completion (`KERR_DMA_STALE_SEQ`), recovers (`dma_recoveries=1`), writes/reads sector `2` (`fnv2=0x3e6e3dc5`), and verifies both raw sectors persisted byte-for-byte in the host disk image after QEMU exits.
   - Drives real **VirtIO-MMIO v2 `virtio-net`** with ARP, IPv4, ICMP echo, TCP handshake/FIN/RST, and HTTP/1.1 serving live telemetry over QEMU user-mode networking (`-netdev user,hostfwd=tcp:127.0.0.1:<port>-:80`) to real host TCP sockets.

## Reproduction Commands

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo build --locked --offline -p slime-cli
export SLIME_BIN="$CARGO_TARGET_DIR/debug/slime"

# 1. Pure Slime kernel_core self-tests
"$SLIME_BIN" test packages/kernel/core

# 2. Linux module C <-> Slime ABI + 100k-op sustained stress under ASan/UBSan and TSan
"$SLIME_BIN" build --target native --lib --release --opt size --out "$CARGO_TARGET_DIR/kmod_check/core" packages/kernel/core
clang -std=c11 -Wall -Wextra -Werror -pedantic -O2 -fsanitize=address,undefined -pthread \
  -Ipackages/kernel/linux_mod packages/kernel/linux_mod/check_kmod_host.c "$CARGO_TARGET_DIR/kmod_check/core/libkernel_core.a" -o "$CARGO_TARGET_DIR/kmod_check/kmod_asan"
"$CARGO_TARGET_DIR/kmod_check/kmod_asan"
clang -std=c11 -Wall -Wextra -Werror -pedantic -O2 -fsanitize=thread -pthread \
  -Ipackages/kernel/linux_mod packages/kernel/linux_mod/check_kmod_host.c "$CARGO_TARGET_DIR/kmod_check/core/libkernel_core.a" -o "$CARGO_TARGET_DIR/kmod_check/kmod_tsan"
"$CARGO_TARGET_DIR/kmod_check/kmod_tsan"

# 3. Bootable RISC-V 32-bit virt kernel in QEMU + real TCP HTTP web-page check
python3 -B packages/kernel/os/build_and_boot.py
```

## Round 2 Review Fixes (`#130`, `helium-maple`)

All 4 blocking defects and key non-blocking notes returned on PR #506 were fixed and re-verified:

1. **`packages/kernel/core/src/lib.slime` (`sk_http_route_bytes` / `sk_http_route_target`):** `sk_http_route_bytes` no longer guesses `/health` from `b5 == 'h'` (returns `404` for non-`/` 6-byte prefixes). Added `@export("sk_http_route_target")` inspecting all 12 bytes + `plen`, requiring exact `GET / ` (`200`) or `GET /health ` (`201`), returning `404` for `GET /hack` or `/healthx`, and `400` for malformed/short requests (`plen < 6`).
2. **`packages/kernel/os/kernel.c` (HTTP `400 Bad Request` + TCP state guard):** handles `plen > 0U` when `prev` is `TCP_SYN_RCVD` or `TCP_ESTABLISHED`, calls `sk_http_route_target`, explicitly emits `HTTP/1.1 400 Bad Request` for `route == 400U` (live `BADREQ\r\n\r\n` no longer returns `404`), and sets `g_tcp_state = TCP_SYN_RCVD` on `SYN`.
3. **`packages/kernel/os/kernel.c` (VirtIO-net RX bounds check):** validates `id < QSZ` before indexing `g_net_rx_bufs[id]` or reposting `net_post_rx`, and validates `len > 12U && len <= 2048U` before calling `handle_frame(g_net_rx_bufs[id] + 12U, len - 12U)`.
4. **`packages/kernel/linux_mod/slime_kmod.c` (64-bit `ioctl` truncation + alignment + safe read):** added `slime_kmod_ioctl_u32_arg` / `slime_kmod_dma_ioctl_locked` rejecting `arg > UINT32_MAX` with `-EINVAL` (tested with `0x100000040UL` and `0x100000000UL | epoch` in `check_kmod_host.c`); aligned `dma_buf` with `_Alignas(16)` and passed its real runtime alignment offset into `sk_dma_can_submit`; split `slime_kmod_peek_locked` / `slime_kmod_drop_head_locked` so `slime_dev_read` does not drop the head message on `copy_to_user` `-EFAULT`.

## Observed Results (Round 2)

- **`kernel_core` (`slime test`):** **3/3 ok** (`9.30 ms`, native Mach-O code `1,508 B`): Sv32 W^X/alignment/write-only, DMA overflow/stale-seq/double-submit, scheduler/syscall-guard/RFC 1071/TCP/HTTP (including `/hack`, `/healthx`, and short malformed requests).
- **`linux_mod` ASan + UBSan (100,000 ops, 4 threads):** `kmod_stress_ok: pushed=100065 popped=100001 drops=1 dma_epoch=202 dma_recoveries=201 last_fnv32=0x5a5f8d52` (0 sanitizer errors, 0 leaks, 0 lock imbalances, 64-bit `ioctl` overflow rejected, `dma_buf` 16-byte aligned, peek/drop-head verified).
- **`linux_mod` TSan (100,000 ops, 4 threads):** `kmod_stress_ok: pushed=100065 popped=100001 drops=1 dma_epoch=202 dma_recoveries=201 last_fnv32=0xe24a75bc` (0 data races).
- **QEMU `riscv32 -M virt` OS kernel (`build_and_boot.py`):**
  - ELF: `33,340 B` (`sha256: e4df74261c6fdc2a7eae7bdfbb62ed1ad6e248a57d46aa01e73767cf7e37f6c7`), flat bin: `4,198,400 B` (sparse gap to user VA `0x80400000`, `sha256: a7a94b75ec5688533af6015a1cd120bde9b46316aff5b5f75196cf4074ea2673`).
  - Zero unresolved symbols, zero allocator/scheduler imports from `kernel_core`.
  - UART milestones:
    - `[OK] Sv32 paging enabled ptes=1027 W^X=enforced`
    - `[OK] U-mode procs=2 syscalls=7 priv_denied=1 page_faults_recovered=1`
    - `[OK] virtio-blk sectors=1,2 fnv1=0xba9dd1c5 fnv2=0x3e6e3dc5 dma_recoveries=1`
    - `[OK] virtio-net READY ip=10.0.2.15:80`
  - Real host TCP HTTP responses:
    - `GET /` -> `HTTP/1.1 200 OK`, body: `<!doctype html><html><body><h1>Slime K03 Kernel</h1><p>sv32=on ptes=1027 page_faults_recovered=1 priv_denied=1 procs=2 dma_recoveries=1 rx=4 tx=2 http_served=1</p></body></html>`
    - `GET /health` -> `HTTP/1.1 200 OK`, body: `{"ok":true}`
    - `GET /hack` -> `HTTP/1.1 404 Not Found`
    - `GET /missing` -> `HTTP/1.1 404 Not Found`
    - `BADREQ\r\n\r\n` -> `HTTP/1.1 400 Bad Request`
  - Host disk image verification after QEMU exit: sector 1 matches `fnv1=0xba9dd1c5`, sector 2 (post-reset recovery) matches `fnv2=0x3e6e3dc5`.

## Before / After & Failing Control

- **Before (`08e436e2`):** `packages/kernel/` did not exist.
- **Negative controls exercised:**
  - Early linker bring-up hit a real Sv32 Instruction Page Fault (`scause=12`, `sepc=0x80000120` / `0x80012000`) when `.user_text` landed outside `U=1` `0x80400000`, confirming hardware MMU enforcement before fixing `linker.ld`.
  - Runtime W^X negative control (`PTE_R | PTE_W | PTE_X` -> `KERR_WX_VIOLATION`) checked before enabling `satp`.
  - U-mode `SYS_KMOD_ADMIN` (`priv_denied=1`) and read-only guard page write (`page_faults_recovered=1`, `scause=15`).
  - Pre-reset stale DMA completion rejected (`KERR_DMA_STALE_SEQ`) on both `virtio-blk` and `linux_mod`.
  - `linux_mod` 0-byte, 257-byte, empty-pop, ring-full drop, double-submit, and premature-reclaim rejections.

## Still Open

- **External hardware check (`OWNER-LIST.md`):** `hardware: one real machine that may be wiped to boot the kernel. An emulator covers the rest`.
- **Live Linux kernel checker run (missed target on macOS host, needs `--missed` + `--second` at acceptance):** Docker daemon is stopped and Linux kernel headers are absent on this macOS host, so live Linux `kbuild` / `insmod` / `rmmod` / `KASAN` / `lockdep` / `kmemleak` / `sparse` (`C=2`) remain unrun here (ready-to-build `Kbuild` + `Makefile` are shipped in `packages/kernel/linux_mod/`). Note: `linux_mod/Kbuild` expects `kernel_core.o` compiled from `packages/kernel/core` via `slime build --lib --emit-llvm` for the target Linux arch.
- **Broader OS scope:** single-connection sequential HTTP handling, polling VirtIO (vs PLIC IRQ-driven), and RISC-V `virt` target only (`x86_64`/`aarch64` bare-metal bring-up not yet added).
- **Scorecard campaign scope:** `A01` and `A21` remain open at the repository campaign level.


## Wave 1G addendum — PLIC IRQ-driven VirtIO-net, `aarch64`/`x86_64` bare-metal targets, and `Kbuild` arch rules

- **PLIC IRQ-driven VirtIO-MMIO RX/TX (`packages/kernel/os/boot.S`, `packages/kernel/os/kernel.c`):**
  - Delegated S-mode external interrupts (`1 << 9`) in `mideleg` and made `s_trap_vec` safe for both U-mode traps (`sscratch != 0`) and S-mode interrupts (`sscratch == 0`), saving/restoring all caller-saved registers (`ra`, `a0-a7`, `t0-t6`).
  - Mapped SiFive PLIC (`0x0C000000`) via Sv32 4 MiB superpage; initialized/claimed/completed VirtIO-net IRQ (`((base - 0x10001000) / 0x1000) + 1`, `plic_irq=7` on QEMU `virt`) on `scause == 0x80000009`; ACKs `VIO_INT_STATUS`/`VIO_INT_ACK` and tracks `g_net_irqs_handled` (exposed as `irqs=` in the HTTP status HTML).
  - Replaced busy-poll idle loop with a race-free `csrc sstatus, SIE` / check / `wfi` / `csrs sstatus, SIE` wait and fixed `net_send_frame` to detect TX completion against `prev_tx_used` captured prior to `VIO_Q_NOTIFY` so an early TX IRQ advancing `g_tx_used` cannot cause a 2M-iteration spin.
- **Multi-arch bare-metal targets (`packages/kernel/os/{boot,linker}_{aarch64,x86_64}.{S,ld}`, `packages/kernel/os/kernel.c`):**
  - Added `aarch64` (`ORIGIN = 0x40080000`, 64 KiB stack, DAIF masked, `.bss` zeroed, `vbar_el1`, PL011 UART0 `0x09000000` `kmain_aarch64`) and `x86_64` (`ORIGIN = 0x00100000`, Multiboot1 header, 64 KiB stack, `cli`, `.bss` zeroed, COM1 `0x3F8` `kmain_x86_64` — compile/link skeleton only; booting via Multiboot1 requires a 32→64-bit long-mode trampoline) bare-metal entry/linker targets.
- **Target-arch Linux module build rule (`packages/kernel/linux_mod/Kbuild`):**
  - Added `ARCH`-parameterized (`arm64` -> `aarch64-unknown-linux-gnu`, `riscv` -> `riscv64-unknown-linux-gnu`, default `x86_64-unknown-linux-gnu`) freestanding `kernel_core.o` build rule building `$(src)/../core` and copying `libkernel_core.o`.
- **Verification (macOS ARM64, Homebrew LLVM 23 `clang`/`ld.lld`, `qemu-system-riscv32`):**
  - Cross-compiled and linked `k03_aarch64.elf` (`clang --target=aarch64-unknown-none-elf -Wall -Wextra -Werror` + `ld.lld --no-undefined`), `k03_x86_64.elf` (`clang --target=x86_64-unknown-none-elf -Wall -Wextra -Werror` + `ld.lld --no-undefined`), and `riscv32` `boot.o`/`kernel.o` cleanly.
  - Direct QEMU `riscv32` HTTP probe printed `plic_irq=7` and returned `HTTP/1.1 200 OK` with `rx=4 tx=2 irqs=3 http_served=1`.
  - `python3 -B packages/kernel/tests/review_maple_adversarial.py -v`: **5/5 PASS** (58.883s), including Sv32/DMA/kmod ASan+UBSan, ioctl truncation guard, RX bounds check, HTTP 200/400/404 route exactness, and persisted disk sectors 1 & 2 FNV-1a checks.
- **Open items:** full Linux kernel-tree module build (`make -C <kdir> M=... modules`) and `aarch64`/`x86_64` Sv48/paging + VirtIO drivers remain outside this bring-up slice; physical hardware runs stay open per `OWNER-LIST.md`.

## Wave 3A Addendum — Live QEMU `x86_64` Multiboot1 32→64-bit Long-Mode Trampoline

- **Files changed:**
  - `packages/kernel/os/boot_x86_64.S`: genuine 32-bit Multiboot1 (`.code32`) -> 64-bit long-mode (`.code64`) trampoline saving `%eax` (`0x2BADB002`) in `%ebx`, zeroing `.bss`, building a 4 KiB-aligned `pml4`/`pdpt`/`pd` 1 GiB (`512 × 2 MiB`) identity map, enabling `CR4.PAE`, loading `CR3`, setting `IA32_EFER.LME`, enabling `CR0.PG | CR0.PE`, loading a 64-bit GDT, far-jumping (`ljmp $0x08, $_start64`), aligning `%rsp`, and calling `kmain_x86_64(uint32_t multiboot_magic)`.
  - `packages/kernel/os/linker_x86_64.ld`: places `*(.bss.boot)` inside 4 KiB-aligned `.bss (NOLOAD)`.
  - `packages/kernel/os/kernel.c`: `kmain_x86_64` reads `IA32_EFER` (MSR `0xC0000080`) verifying `EFER.LMA == 1`, checks Multiboot1 magic `0x2BADB002`, prints status on COM1 `0x3F8`, and writes `outb(0xF4, 0x00)` for clean QEMU `isa-debug-exit` shutdown (falls through to `hlt` if absent).
  - `packages/kernel/os/build_and_boot_x86_64.py`: cross-compiles (`clang --target=x86_64-unknown-none-elf`), links (`ld.lld --no-undefined`), converts the ELF container with `llvm-objcopy -O elf32-i386` for QEMU `-kernel` Multiboot1 loading, and boots live in `qemu-system-x86_64 -machine pc -m 64M -nographic -serial stdio -monitor none -no-reboot -device isa-debug-exit,iobase=0xf4,iosize=0x04`.
- **Exact commands & results (macOS ARM64, Homebrew LLVM 23, `QEMU 11.2.0`):**
```sh
python3 -B packages/kernel/os/build_and_boot_x86_64.py
python3 -B packages/kernel/tests/review_maple_adversarial.py -v
```
  - `qemu-system-x86_64` printed:
    - `[BOOT] Slime K03 x86_64 Multiboot1 kernel ready`
    - `[OK] x86_64 long mode active EFER.LMA=1`
    - `[OK] Multiboot1 magic verified 0x2BADB002`
    - `k03_x86_64_boot: OK` (clean exit `1` via `isa-debug-exit`).
  - `aarch64` cross-compile + `ld.lld --no-undefined`: `k03_aarch64_link: OK`.
  - `packages/kernel/tests/review_maple_adversarial.py -v`: **5/5 OK** (`2.768s`).
- **Remaining open:** `x86_64`/`aarch64` full paging/VirtIO/user-mode port beyond boot trampoline, live Linux `kbuild`/KASAN/lockdep/sparse on a Linux host with kernel headers, and physical bare-metal boot (`OWNER-LIST.md`).
