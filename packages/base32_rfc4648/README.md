# base32_rfc4648

Strict RFC 4648 Base32 alphabet, quantum encoder/decoder, canonical padding checker, and slice length estimator (`@no_alloc`, zero grants, no `trusted` code).

- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`
- **Grants:** none
- **Maintainer policy:** semantic versioning; zero external dependencies.

```slime
let enc = encode_quantum(0x66u8, 0x6fu8, 0x6fu8, 0u8, 0u8, 3u32)
// "MZXW6==="
```
