# hal_mmio

Single minimal audited `trusted = true` volatile MMIO boundary for real hardware. No sensor, radio, or display driver imports `extern "c"` or declares `trusted = true`. All drivers consume safe `hal_core` traits and `@linear` tokens; board startup code wires this single shim to the generated SVD register addresses on physical targets. Note: raw `extern "c"` volatile accesses are intentionally kept outside `@no_alloc` because foreign declarations have no compiler-verified allocation summary.

- **Version:** `0.1.0` (edition `0.5`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** trusted (`trusted = true`), includes `extern "c"` in 1 file(s)
- **Tests:** 1 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`volatile_read_u32`, `volatile_write_u32`

## Safety Notes

This package is the single hardware-only volatile MMIO boundary for the HAL. Callers must pass non-null, 4-byte-aligned addresses pointing to mapped 32-bit peripheral registers (annotated with `@slime-obligation` tags in `src/lib.slime` and `slime_mmio.h`). Host unit tests validate alignment invariants only; physical register dereferences are exercised under QEMU in `packages/hal/tools/qemu_proof.py`.

## Usage

```sh
slime check packages/hal/mmio --offline
slime verify packages/hal/mmio --json
slime test packages/hal/mmio --offline --no-record --json
```
