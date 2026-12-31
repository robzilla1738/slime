# K01 · Drivers and boards

- **Work order:** `docs/v0.1.0/work/K01.md`
- **Branch:** `v0.1.0/work/K01-drivers-and-boards`
- **Base branch:** `v0.1.0/integration` (started from `706a95cc`)
- **Applicable scorecard rows:** `A01`, `A14`, `A21`
- **Host / toolchain:** macOS ARM64 (`Darwin 27.3.0 arm64`), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang 23.1.8`, `Homebrew LLD 23.1.8`, `QEMU emulator version 11.2.0` (`qemu-system-arm`, `qemu-system-riscv32`, `qemu-system-xtensa`), `Python 3.15.3`
- **Scope:** `crates/slime-bind-registers/`, `packages/hal/`, `Cargo.toml` (+1 member line), `Cargo.lock` (+4 lines, zero new external crates), `docs/v0.1.0/evidence/orders/K01/`

## Deliverables

1. **Compile-time CMSIS-SVD register generator (`crates/slime-bind-registers/`):**
   - `#![forbid(unsafe_code)]`, zero external dependencies, strict `clippy -D warnings` clean.
   - Bounded, XXE-safe XML parser (`src/xml.rs`) rejecting `<!DOCTYPE>`/`<!ENTITY>`, duplicate attributes, mismatched tags, >64 nesting depth, >16 MiB inputs, and >200k nodes with line/column diagnostics.
   - Full SVD normalization and validation (`src/svd.rs`, `src/model.rs`): `derivedFrom` chains with cycle detection (`SVD019`), clusters, `dim`/`dimIncrement`/`dimIndex` arrays, `bitOffset`/`bitWidth` + `lsb`/`msb` + `bitRange`, `enumeratedValues`, interrupts, address overflow (`SVD008`), natural alignment (`SVD009`), Xtensa LX6/LX7 32-bit word-aligned MMIO enforcement (`SVD010`), overlapping registers (`SVD012`) and fields (`SVD015`), access consistency (`SVD016`), and enum bounds (`SVD018`).
   - Deterministic emitters:
     - Untrusted `@no_alloc` Slime 0.5 (`src/emit_slime.rs`) with `@copy` register field structs, `@linear` single-owner peripheral tokens, access-gated `read_*` / `write_*` / `modify_*` (`w1c` neutral-0 / `w0c` neutral-1 preservation), `@linear` `writeOnce` tokens, and optional inline self-tests. Zero `trusted`, zero `extern "c"`, zero `Ptr<T>`/`MutPtr<T>`.
     - Strict freestanding C11 header (`src/emit_c.rs`) with `_Static_assert` alignment/width guards and `SLIME_MMIO_WORD_ALIGNED_ONLY` on Xtensa.
     - Deterministic JSON manifest (`src/emit_manifest.rs`) and FIPS 180-4 SHA-256 provenance (`src/sha256.rs`), plus `--verify-slime` drift guard CLI (`src/main.rs`).

2. **Untrusted, `@no_alloc` hardware abstraction layer (`packages/hal/`):**
   - `packages/hal/core/` (`hal_core`, untrusted): `HalError`, bus/pin traits (`MmioBus8/16/32`, `GpioInput`, `GpioOutput`, `I2cBus`, `SpiBus`, `UartPort`, `DelayUs`), common `SensorSample`/`RadioRxFrame`/`DisplayInfo`, `@linear` `PinToken`/`I2cBusToken`/`SpiBusToken`/`UartToken`/`DmaDescToken` (`CpuOwned -> DeviceSubmitted -> DeviceComplete -> Reclaimed`), `be_i16`/`le_i16`/`rgb565`, Sensirion CRC-8, and Dallas 1-Wire CRC-8.
   - `packages/hal/drivers/` (`hal_drivers`, untrusted, `src/lib.slime` SHA-256 `9cdad891cff726af2a1d611e6e9014e09ca0f317086d618b7b13dea463a3531f`):
     - **10 sensors:** `BME280` (I2C, Bosch 64-bit integer T/P/H), `BMP280` (I2C, Bosch T/P), `SHT31` (I2C, dual Sensirion CRC-8), `MPU6050` (I2C, 6-axis accel), `LSM6DSO` (SPI, 6-axis accel), `INA219` (I2C, V/I/P), `VEML7700` (I2C, mLux), `VL53L0X` (I2C, ToF mm + range status), `ADS1115` (I2C, 16-bit ADC uV), `DS18B20` (1-Wire GPIO + Dallas CRC-8).
     - **2 radios:** `SX1276` (LoRa SPI, FRF calc, TX/RX FIFO, RSSI/SNR, CRC flag, W1C IRQ clear), `nRF24L01+` (2.4 GHz SPI, TX/RX payload, `TX_DS`/`RX_DR`/`MAX_RT` W1C IRQ handling).
     - **2 displays:** `SSD1306` (128x64 I2C OLED, `[u8; 1024]` framebuffer + page flush), `ST7735` (128x160 SPI RGB565 TFT, DC pin control + window fill).
   - `packages/hal/mmio/` (`hal_mmio`): single minimal `trusted = true` volatile MMIO boundary (`slime.toml` + `src/lib.slime` + `slime_mmio.h`). Zero drivers import `hal_mmio` or declare `trusted`.
   - `packages/hal/boards/`: validated CMSIS-SVD files and generated `_regs.slime`, `_regs.h`, and `_regs.json` for `mps2_an386` (ARM Cortex-M4), `sifive_e` (RISC-V FE310), `esp32` (Xtensa LX6), and `esp32s3` (Xtensa LX7).
   - `packages/hal/xtensa/README.md`: dedicated Xtensa LX6/LX7 backend and board plan (`planned`, separate from upstream LLVM ARM/RISC-V).
   - `packages/hal/sim/` (`hal_sim`, untrusted): simulated I2C/SPI/GPIO/MMIO/delay bus, fault injection, and freestanding `step(state, sample)` entry point.
   - `packages/hal/tools/qemu_proof.py`: end-to-end audit, SVD drift checks, Xtensa `SVD010` negative control, `@linear` double-move negative control, C11 header checks, and Cortex-M4 / RISC-V QEMU execution against independent Python host oracles.

## Board SVD Summary

| Board / MCU | Chip family | Triple | Status | Peripherals | Registers | SVD SHA-256 prefix |
| --- | --- | --- | --- | ---: | ---: | --- |
| `MPS2_AN386` | `arm-cortex-m` | `thumbv7em-none-eabihf` | `tier3` | 5 | 19 | `f35b1ee73ad39e58` |
| `FE310` | `riscv32` | `riscv32-unknown-none-elf` | `tier3` | 5 | 24 | `821995e4e9b6299e` |
| `ESP32` | `xtensa-lx6` | `xtensa-esp32-none-elf` | `planned` | 4 | 13 | `06acf4db983c2ac0` |
| `ESP32S3` | `xtensa-lx7` | `xtensa-esp32s3-none-elf` | `planned` | 4 | 9 | `5e305549a39bcde0` |

## Reproduction Commands

Set `SLIME_BIN` and `SLIME_BIND_BIN` to the built binaries from your isolated `CARGO_TARGET_DIR`.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo build --locked --offline -p slime-cli -p slime-bind-registers
cargo test --offline -p slime-bind-registers
cargo clippy --offline -p slime-bind-registers --all-targets -- -D warnings
export SLIME_BIN="$CARGO_TARGET_DIR/debug/slime"
export SLIME_BIND_BIN="$CARGO_TARGET_DIR/debug/slime-bind-registers"
"$SLIME_BIN" test packages/hal/core
"$SLIME_BIN" check packages/hal/mmio
"$SLIME_BIN" check packages/hal/drivers
"$SLIME_BIN" test packages/hal/sim
"$SLIME_BIN" test packages/hal/boards/mps2_an386/mps2_an386_regs.slime
"$SLIME_BIN" test packages/hal/boards/sifive_e/fe310_regs.slime
"$SLIME_BIN" test packages/hal/boards/esp32/esp32_regs.slime
"$SLIME_BIN" test packages/hal/boards/esp32s3/esp32s3_regs.slime
python3 -B packages/hal/tools/qemu_proof.py
```

## Before / After & Negative Controls

- **Before (`706a95cc`):** Neither `crates/slime-bind-registers/` nor `packages/hal/` existed.
- **Negative controls verified passing (all fail closed for the intended reason):**
  - XXE `<!DOCTYPE>` / `<!ENTITY>` rejected by XML parser.
  - `derivedFrom` cycle (`SVD019`), overlapping registers (`SVD012`), misaligned register (`SVD009`), overlapping fields (`SVD015`), field width overflow (`SVD014`), RO/WO access mismatch (`SVD016`), enum value out of range (`SVD018`).
  - Xtensa LX6/LX7 sub-word 8-bit peripheral register rejected (`SVD010`) while accepted on ARM Cortex-M and RISC-V.
  - Generated Slime rejects dropping `@linear` peripheral token (`E_LINEAR_UNCONSUMED`), double-use of `@linear` pin (`E0407`), double-write of `writeOnce` register, and writing to a `read-only` register.
  - `slime-bind-registers --verify-slime` fails on drift (verified during bring-up when `--emit-tests` flag mismatch was caught immediately).
  - Law of Exclusivity (`E0404`) caught passing the same `mut bus` twice in `ds18b20` and `st7735` harness calls, enforcing distinct bus/pin arguments.
  - Fault injection in `hal_sim`: bad chip ID (`BadId`), Sensirion/Dallas/LoRa bad CRC (`BadCrc` / `crc_ok == false`), I2C NACK (`Nack`), SX1276 TX timeout and nRF24 `MAX_RT` (`Timeout`).
- **Passing controls:**
  - `cargo test -p slime-bind-registers`: **4/4 ok** (includes strict `clang -std=c11 -ffreestanding -Wall -Wextra -Werror -pedantic` header check, generated Slime `slime test` + `w1c`/`w0c` safe `modify_*` check, and Round 2 regressions for hex `enumeratedValue` + `SVD018`, fieldless `oneToClear` `rmw_clear_mask()`, checked `u32` overflow bounds in `dimIndex`/`lsb`/`msb`/`bitRange`, `checked_mul` offset calculation, and `device.version` comment-injection rejection + direct-emit sanitization).
  - `cargo clippy -p slime-bind-registers --all-targets -- -D warnings`: **0 warnings**.
  - `hal_core`: **3/3 ok** (Sensirion/Dallas CRC-8 datasheet vectors, two's-complement `be_i16`/`le_i16`/`rgb565`, `@linear` DMA handoff `submit -> complete_irq -> reclaim`).
  - `hal_mmio`: `slime check` **0 errors** (single `trusted = true` shim).
  - `hal_drivers`: `slime check` **0 errors** (0 `trusted`, 0 `extern "c"`, 0 raw pointers, 0 allocation).
  - `hal_sim`: **3/3 ok** (all 14 devices match independent Python host oracle values, fault injection, 3-family `MmioBus32` register map test).
  - All 4 generated `*_regs.slime` self-tests: **1/1 ok** each.
  - All 5 C11 headers (`slime_mmio.h` + 4 `*_regs.h`): strict `clang -std=c11 -ffreestanding -Wall -Wextra -Werror -pedantic -fsyntax-only` ok.

## Emulated Device Results (Unedited `hal_drivers`)

All 15 UART test inputs (device IDs `0..13` + invalid sentinel `14`) matched the independent Python host oracle bit-for-bit on both ARM Cortex-M4 and RISC-V FE310 QEMU:

| Board | Target | Devices | Samples | Flash (B) | Static stack bound / reserved (B) | Observed high-water (B) | Missed deadlines | ELF SHA-256 prefix | BIN SHA-256 prefix |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- | --- |
| `mps2-an386` | `thumbv7em-none-eabihf` | 14 | 15 | 3,892 | 664 / 4,096 | 504 | 0 | `47da44597197aacc` | `c3b732e4e77df96e` |
| `sifive_e` | `riscv32-unknown-none-elf` | 14 | 15 | 4,532 | 656 / 4,096 | 468 | 0 | `d9d2714e885b8c37` | `afd2caf67c86b4de` |

Zero unresolved symbols after `ld.lld --no-undefined --gc-sections`, zero allocator symbols, zero scheduler symbols, zero `trusted` blocks in drivers.

## Costs & Freestanding Compiler Findings

- **Build/test cost:** `slime-bind-registers` builds in ~0.5 s; `hal_core`/`hal_sim` tests complete in <0.1 s; full `qemu_proof.py` (two cross-compiles + two QEMU boots) completes in ~13 s.
- **Compiler/runtime findings (kept unmodified, handled cleanly in `packages/hal/tools/`):**
  1. Bosch 64-bit integer division (`sdiv i64`) in `bme280_compensate` emits `__aeabi_ldivmod` (ARM) and `__divdi3` (RV32); `packages/hal/tools/freestanding_builtins.c` provides minimal pure-integer freestanding builtins (`__aeabi_ldivmod`, `__divdi3`, `__aeabi_memclr4`, `memcpy`, `memset`) with zero heap/libc.
  2. `ssd1306`'s `[u8; 1024]` framebuffer triggers `slime-llvm`'s `internal thread_local global @__slime_stack_bytes` stack guard (`__aeabi_read_tp` on ARM; Local-Exec `tp`-relative access on RV32 while `runtime/slime-rt-freestanding/sifive_e.S` leaves `tp = 0`). Single-core bare-metal TLS slots are supplied via `freestanding_builtins.c` (`__aeabi_read_tp` on ARM) and `packages/hal/tools/sifive_e_tp.S` (`--wrap=boot` setting `tp` on RV32). Neither `runtime/` nor `crates/slime-llvm/` was modified.
  3. `hal_mmio` (`packages/hal/mmio/`) intentionally omits `@no_alloc` on its two `extern "c"` wrappers because Slime rejects foreign calls without allocation summaries inside `@no_alloc`. All 14 drivers, `hal_core`, `hal_sim`, and every generated `*_regs.slime` remain strictly `@no_alloc`.
- **Workspace impact:** Zero changes to existing compiler crates, runtime files, or guarded benchmark binaries.

## Still Open (External Hardware & Qualification)

- **Open external check (`OWNER-LIST.md`):** `hardware: boards from three chip families, ten sensors, two radios and two displays`. Physical ARM Cortex-M, RISC-V, and Xtensa boards, physical I2C/SPI/1-Wire sensors, RF radio transmission/reception, and physical OLED/TFT displays remain unverified.
- **Xtensa codegen & QEMU:** `xtensa-esp32-none-elf` and `xtensa-esp32s3-none-elf` remain `planned` (`P08_PLANNED_TARGET`). Upstream Clang/LLVM 23.1.8 lacks the Espressif Xtensa backend and upstream QEMU 11.2.0 lacks `esp32`/`esp32s3` machine models.
- **Broader scorecard scope:** `A01`, `A14` (audio callback campaign), and `A21` (full platform matrix, Linux/Windows CI, clean installs) remain open at the campaign level.

## Round 2 Review Fixes (`#59`, `reviewer-aspen`)

1. **`src/svd.rs` hex `<enumeratedValue>` fix:** replaced `val_raw.contains('x') || val_raw.contains('X')` with a strict binary-pattern check (`#`/`0b`/`0B` prefix with only `[01xX_]`), so hex literals (`0x2`, `0xff`) are preserved and validated against `SVD018`.
2. **`src/model.rs` fieldless `rmw_clear_mask()` fix:** added the `if self.fields.is_empty()` branch matching `w1c_mask()` and `rmw_preserve_one_mask()`, so fieldless `oneToClear`/side-effect registers zero side-effect bits in both Slime and C11 `modify_*`.
3. **`src/svd.rs` overflow hardening:** replaced unguarded `end - start + 1` / `msb - lsb + 1` with `checked_sub` + `checked_add(1)` (returning `SVD001`/`SVD014` instead of panicking) and replaced `saturating_mul` offset scaling with `checked_mul` (`SVD008`).
4. **`src/model.rs`, `src/emit_slime.rs`, `src/emit_c.rs` comment-injection fix:** rejected control characters, newlines, and `/*`/`*/` in `device.version` (`SVD002`) and added `sanitize_comment()` on emitted Slime and C11 headers.
5. **Regression test:** `round2_aspen_review_regressions_hex_enum_w1c_overflow_and_comment_injection` in `crates/slime-bind-registers/tests/svd_suite.rs` (`4/4` passing, `clippy -D warnings` clean, `qemu_proof.py` bit-identical `47da4459...` / `d9d2714e...`).
