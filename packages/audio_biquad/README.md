# audio_biquad

Pure `@no_alloc` RBJ biquad filter, ADSR envelope, and cubic soft-clip DSP primitives.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 2 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`Biquad`, `lowpass`, `step`, `soft_clip`, `Adsr`

## Usage

```sh
slime check packages/audio_biquad --offline
slime verify packages/audio_biquad --json
slime test packages/audio_biquad --offline --no-record --json
```
