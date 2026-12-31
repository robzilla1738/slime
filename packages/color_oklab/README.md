# color_oklab

Pure `@copy` sRGB, linear RGB, HSV, OKLab, luminance, and WCAG contrast math.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 2 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`Rgb`, `Oklab`, `srgb_to_linear`, `linear_to_srgb`, `linear_to_oklab`, `oklab_to_linear`, `relative_luminance`, `wcag_contrast`

## Usage

```sh
slime check packages/color_oklab --offline
slime verify packages/color_oklab --json
slime test packages/color_oklab --offline --no-record --json
```
