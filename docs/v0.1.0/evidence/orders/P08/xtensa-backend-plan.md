# Xtensa Backend Plan (`xtensa-esp32-none-elf`, `xtensa-esp32s3-none-elf`)

**Status:** `planned` (not enabled in Slime v0.1.0). Requests to target Xtensa fail immediately with diagnostic `P08_PLANNED_TARGET` pointing to this plan.

## Why Separate From Mainstream LLVM Targets

Upstream LLVM's Xtensa backend remains experimental and lacks full production feature parity for ESP32 (LX6) and ESP32-S3 (LX7) windowed ABI, hardware loops, and ESP-IDF ROM/IRAM section conventions. Slime v0.1.0 ships descriptors and honest rejection diagnostics instead of claiming unverified Xtensa codegen.

## Target Specifications

| Property | `xtensa-esp32-none-elf` | `xtensa-esp32s3-none-elf` |
| --- | --- | --- |
| Core ISA | Xtensa LX6 (dual-core, optional FPU) | Xtensa LX7 (dual-core, PIE/vector extensions) |
| Data layout | `e-m:e-p:32:32-i8:8:32-i16:16:32-i64:64-n32-S128` | `e-m:e-p:32:32-i8:8:32-i16:16:32-i64:64-n32-S128` |
| `usize` rule | `slime-usize-w32-v1` (32-bit, `uint32_t`, `i32`) | `slime-usize-w32-v1` (32-bit, `uint32_t`, `i32`) |
| Calling ABI | Windowed ABI (`entry`/`retw`) default; `CALL0` option for interrupt handlers | Windowed ABI default; `CALL0` option for ISRs |
| Linker | `xtensa-esp32-elf-ld` (GNU binutils / Espressif toolchain) | `xtensa-esp32s3-elf-ld` |
| Debug format | DWARF 4 (`xtensa-esp32-elf-gdb` + OpenOCD) | DWARF 4 (`xtensa-esp32s3-elf-gdb` + OpenOCD) |
| Runtime profile | `slime-rt-freestanding` (no OS heap/threads by default; optional FreeRTOS adapter) | `slime-rt-freestanding` (optional FreeRTOS adapter) |
| Default link mode | `static` (no dynamic loader) | `static` (no dynamic loader) |

## Implementation Milestones

1. **Toolchain pin & offline packaging.** Pin an immutable Espressif LLVM fork release (`xtensa` target enabled) and matching `xtensa-esp32-elf` / `xtensa-esp32s3-elf` binutils/newlib sysroot. Package separately as an opt-in offline toolchain component so primary Slime kits stay below the 10 MB / 15 MiB budget.
2. **ABI & lowering support.**
   - Validate `slime_hir::PointerWidth::W32` across all core std/runtime code paths.
   - Verify 64-bit integer emulation (`i64` arithmetic, checked overflow intrinsics, division helpers) and `f32`/`f64` soft-float vs LX6/LX7 single-precision FPU behavior (`-ffp-contract=off` preserved!).
   - Define `entry`/`retw` vs `CALL0` trampoline wrappers for interrupt and C FFI boundaries.
3. **Memory & linker layout.**
   - Add board linker scripts separating `.iram0.text`, `.dram0.data`, `.dram0.bss`, and flash-mapped `.irom0.text` / `.rodata` (32-bit word-aligned instruction-RAM access rule!).
   - Provide a freestanding trap shim (`__slime_trap`) routing to panic halt or serial diagnostic output without `malloc` or POSIX headers.
   - Enforce stack-usage ceilings matching ESP32 FreeRTOS task stack budgets (default 4-8 KiB).
4. **Reproducibility.**
   - Apply `-fno-ident`, `-ffile-prefix-map=<staging>=/slime-build`, `-Wl,--build-id=none`, `ZERO_AR_DATE=1`, `LC_ALL=C`, `TZ=UTC`, and `SOURCE_DATE_EPOCH=0`.
   - Verify identical unsigned `.elf` payloads across two clean checkouts before any ESP32 Secure Boot signing is applied (track Secure Boot signing variance separately).
5. **Emulator & hardware qualification.**
   - Tier 3 -> Tier 2 gate: pass core conformance and `usize` W32 boundary suites on Espressif QEMU (`qemu-system-xtensa -machine esp32` / `esp32s3`).
   - Tier 2 -> Tier 1 gate: run the same suite plus DWARF line-table stepping (`xtensa-esp32-elf-gdb` via OpenOCD) on physical ESP32 and ESP32-S3 devkits, measuring flash/IRAM footprint and worst-case ISR latency.

## Explicit Non-Goals for v0.1.0

- No upstream/unverified `clang -target xtensa` fallback.
- No dynamic linking or desktop/HTTP-FFI capability claims.
- No promotion above `planned` until milestones 1-5 have reproducible evidence logs.
