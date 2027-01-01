# cbor_wire

Canonical RFC 8949 CBOR encoder and decoder (`@no_alloc`, bounded depth) in pure safe Slime `0.5`.

- **Capabilities / grants:** none (grant-free, no `trusted`, no `extern "c"`).
- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`

## API

- `CborError`, `CborHead`
- `encode_head(major: u8, arg: u64, mut out: [u8], pos: usize) -> Result<usize, CborError>` (canonical shortest width)
- `decode_head(src: [u8], pos: usize) -> Result<(CborHead, usize), CborError>` (rejects non-canonical overlong encodings, indefinite lengths, and truncation)
- `encode_uint`, `encode_nint`, `encode_bytes`, `encode_text`, `encode_bool`, `encode_null`, `encode_f64_bits`
- `validate_cbor_item(src: [u8], pos: usize, max_depth: usize) -> Result<usize, CborError>`
