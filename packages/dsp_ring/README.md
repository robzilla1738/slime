# dsp_ring

Generic `@no_alloc` DSP delay-line and biquad package parameterized by const `N: usize`.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 2 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`Ring`, `Biquad`, `ring_new`, `ring_push_read`, `sum_array`, `delay_line_sum`, `biquad_step`, `run_dsp_kernel`

## Usage

```sh
slime check packages/dsp_ring --offline
slime verify packages/dsp_ring --json
slime test packages/dsp_ring --offline --no-record --json
```
