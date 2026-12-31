# Xtensa HAL & Board Backend Plan (`xtensa-esp32-none-elf`, `xtensa-esp32s3-none-elf`)

This extends [`docs/v0.1.0/evidence/orders/P08/xtensa-backend-plan.md`](../../../docs/v0.1.0/evidence/orders/P08/xtensa-backend-plan.md) with the **K01 driver, register-binding, and peripheral bus rules** for Espressif Xtensa boards.

**Current status:** `planned` (NOT enabled for native codegen in v0.1.0). Upstream Homebrew Clang/LLVM 23.1.8 does not ship the experimental Xtensa backend, and upstream QEMU 11.2.0 only models generic `dc232b`/`de212` Xtensa machines (not `esp32` or `esp32s3`). Requests to compile Slime directly to `xtensa-esp32-none-elf` or `xtensa-esp32s3-none-elf` fail closed with `P08_PLANNED_TARGET`.

## Why Xtensa Has Its Own Plan

| Concern | ARM Cortex-M (`mps2-an386`) | RISC-V RV32 (`sifive_e`) | Xtensa LX6/LX7 (`esp32` / `esp32s3`) |
| --- | --- | --- | --- |
| Upstream LLVM 23 backend | Tier 3 enabled (`thumbv7em-none-eabihf`) | Tier 3 enabled (`riscv32-unknown-none-elf`) | **Absent** — requires Espressif LLVM fork |
| Calling ABI | AAPCS hard-float (`FPv4-SP-D16`) | `ilp32` | **Windowed ABI** (`entry`/`retw`) default; **`CALL0`** for ISRs |
| Peripheral MMIO access | Byte/halfword/word allowed | Byte/halfword/word allowed | **32-bit word-aligned only** (`SVD010` enforced by `slime-bind-registers`) |
| Instruction RAM rule | Byte/halfword allowed | Byte/halfword allowed | `.iram0.text` & peri windows reject unaligned / sub-word accesses |
| `usize` width rule | `slime-usize-w32-v1` | `slime-usize-w32-v1` | `slime-usize-w32-v1` |
| Linker | `ld.lld` | `ld.lld` | `xtensa-esp32-elf-ld` / `xtensa-esp32s3-elf-ld` |
| HAL driver source changes | **Zero** (`packages/hal/drivers`) | **Zero** (`packages/hal/drivers`) | **Zero** (`packages/hal/drivers`) |

## What K01 Ships Ready Today

1. **Validated CMSIS-SVD register descriptions:**
   - `packages/hal/boards/esp32/esp32.svd` (`xtensa-esp32-none-elf`, LX6)
   - `packages/hal/boards/esp32s3/esp32s3.svd` (`xtensa-esp32s3-none-elf`, LX7)
2. **Generated typed bindings + freestanding C11 headers:**
   - `slime-bind-registers` strictly enforces `SVD010` (32-bit width and 4-byte address alignment) for both `xtensa-lx6` and `xtensa-lx7`.
   - Emits `SLIME_MMIO_WORD_ALIGNED_ONLY 1` and `_Static_assert` guards in the C11 header.
   - Emits untrusted `@no_alloc` Slime bindings with `@linear` single-owner peripheral tokens (`Uart0Token`, `GpioToken`, `Spi2Token`, `I2c0Token`, `Timg0Token`, `RtccntlToken`).
3. **Unchanged driver suite verified against simulated ESP32 MMIO map:**
   - All 10 sensors, 2 radios, and 2 displays compile against `hal_core` with zero Xtensa-specific edits.

## Promotion Milestones (Planned -> Tier 3 -> Tier 2 -> Tier 1)

1. **Immutable Espressif toolchain component:** pin Espressif LLVM (`xtensa` target enabled) + `xtensa-esp32-elf` / `xtensa-esp32s3-elf` binutils/newlib as an opt-in offline kit outside the 15 MiB primary Slime toolchain budget.
2. **ISR & `CALL0` trampoline:** keep foreground Slime code on windowed ABI (`entry`/`retw`) and wrap timer/GPIO/SPI/I2C ISRs in `CALL0` leaf stubs that publish samples via aligned atomic release/acquire words (matching `runtime/slime-rt-freestanding/core.ll`).
3. **Linker script & memory protection:** split `.iram0.text`, `.dram0.data`, `.dram0.bss`, and flash-mapped `.irom0.text`/`.rodata`; reserve FreeRTOS task stack budget (4–8 KiB) with static `.su` stack-bound checks.
4. **Espressif QEMU smoke gate (`Tier 3`):** execute all 14 `packages/hal/drivers` fixtures on Espressif's `qemu-system-xtensa -machine esp32` and `-machine esp32s3`, verifying byte-exact parity with the Python host oracles and zero unresolved/allocator symbols.
5. **Physical hardware qualification (`Tier 2/1`):** run on physical ESP32 (LX6) and ESP32-S3 (LX7) devkits with DWARF 4 debugging (`xtensa-esp32-elf-gdb` + OpenOCD), verifying physical sensors/radios/displays, worst-case ISR latency, and reproducible unsigned ELF builds (`-fno-ident`, `-ffile-prefix-map`, `SOURCE_DATE_EPOCH=0`).

## Explicit Non-Goals in v0.1.0

- Never fall back to upstream `clang -target xtensa` or generic `dc232b` machine emulation while claiming ESP32 hardware equivalence.
- No RF certification, ESP-IDF Wi-Fi/BLE binary blob linkage, or Secure Boot signing claims.
