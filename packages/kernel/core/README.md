# `kernel_core` — Pure `@no_alloc` Kernel & Module Logic

Untrusted, grant-free Slime library (`edition = "0.5"`, `license = "MIT OR Apache-2.0"`, `slime = ">=0.0.10"`, zero `trusted` blocks, zero `extern "c"`, zero raw pointers, zero allocation) shared by `packages/kernel/os` (RISC-V 32-bit QEMU `virt` OS kernel) and `packages/kernel/linux_mod` (Linux kernel module C shim).

## Exports

- Sv32 page-table entry construction and W^X / privilege validation (`sk_sv32_pte_make`, `sk_sv32_validate_leaf`, `sk_sv32_vpn1`, `sk_sv32_vpn0`, `sk_sv32_satp`)
- Bounded DMA descriptor state machine and reset-epoch recovery (`sk_dma_validate_range`, `sk_dma_can_submit`, `sk_dma_can_complete`, `sk_dma_epoch_reset`)
- Round-robin scheduler, U-mode syscall guard, RFC 1071 checksum, Ethernet/IPv4/TCP/HTTP helpers, bounded kmod ring checks, and FNV-1a32

## Dependencies & Trust Boundary

- Dependencies: none (`dependencies = []`)
- Capabilities / grants: none (grant-free, untrusted)
- Native links / `extern "c"`: none

## Verification

```sh
slime check packages/kernel/core --locked --offline
slime test packages/kernel/core --offline --no-record
```

See [packages/kernel/README.md](../README.md) for the RISC-V OS kernel and Linux module harnesses.
