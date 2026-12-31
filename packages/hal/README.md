# Slime Hardware Abstraction Layer (`packages/hal`)

Zero-allocation, untrusted driver stack for embedded Slime (`K01`).

## Layout

| Path | Trust | Purpose |
| --- | --- | --- |
| `packages/hal/core/` | Untrusted (`@no_alloc`) | Common bus/pin/device traits, `@linear` pin/bus/DMA ownership tokens, CRCs |
| `packages/hal/drivers/` | Untrusted (`@no_alloc`) | 10 sensors, 2 radios, 2 displays — zero `trusted`, zero `extern "c"`, zero raw pointers |
| `packages/hal/sim/` | Untrusted (`@no_alloc`) | Simulated hardware bus/devices, fault injection, and freestanding `step(state, sample)` harness |
| `packages/hal/mmio/` | Single `trusted = true` shim | Minimal volatile MMIO boundary for physical hardware register access |
| `packages/hal/boards/` | Generated + SVD | Vendor CMSIS-SVD inputs and deterministic `slime-bind-registers` outputs for `mps2_an386` (ARM Cortex-M4), `sifive_e` (RISC-V FE310), `esp32` (Xtensa LX6), and `esp32s3` (Xtensa LX7) |
| `packages/hal/xtensa/README.md` | Plan | Dedicated Xtensa LX6/LX7 backend and board plan (`planned`, separate from upstream LLVM ARM/RISC-V) |
| `packages/hal/tools/qemu_proof.py` | Verification harness | Builds the unedited `hal_sim`/`hal_drivers` package onto ARM Cortex-M4 and RISC-V FE310 QEMU ELFs, verifies byte-exact output against independent Python host oracles, checks SVD drift, and asserts zero `trusted` in drivers |

## Quickstart

```sh
slime test packages/hal/core
slime test packages/hal/sim
python3 -B packages/hal/tools/qemu_proof.py
```

## Hardware Open Check

Emulated execution covers ARM Cortex-M4 (`mps2-an386`) and RISC-V RV32IMAC (`sifive_e`) via QEMU, plus host simulation across all 14 drivers and ESP32/ESP32-S3 SVD validation. Physical boards from three chip families, ten physical sensors, two physical radios, two physical displays, and Espressif Xtensa LLVM/QEMU execution remain open external hardware checks.
