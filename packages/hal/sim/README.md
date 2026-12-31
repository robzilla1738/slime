# hal_sim

Pure untrusted `@no_alloc` simulated hardware bus and devices for all 10 sensors, 2 radios, and 2 displays, plus the freestanding `step` harness used unchanged on host, ARM Cortex-M4 (`mps2-an386`), and RISC-V (`sifive_e`).

- **Version:** `0.1.0` (edition `0.5`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `hal_core`, `hal_drivers`
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 3 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`SimBus`, `clean`, `exercise_device`, `step`

## Usage

```sh
slime check packages/hal/sim --offline
slime verify packages/hal/sim --json
slime test packages/hal/sim --offline --no-record --json
```
