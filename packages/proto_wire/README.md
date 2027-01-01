# proto_wire

Protobuf v3 wire-format encoder, decoder, zig-zag codec, and unknown-field skipper (`@no_alloc`) in pure safe Slime `0.5`.

- **Capabilities / grants:** none (grant-free, no `trusted`, no `extern "c"`).
- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`

## API

- `ProtoError`, `ProtoTag`, `WIRE_VARINT`, `WIRE_FIXED64`, `WIRE_LEN`, `WIRE_FIXED32`
- `zigzag_encode_i64`, `zigzag_decode_i64`, `encode_varint`, `decode_varint`
- `encode_tag`, `decode_tag`, `encode_fixed32`, `decode_fixed32`, `encode_fixed64`, `decode_fixed64`
- `encode_len_delimited`, `decode_len_delimited`, `skip_field`
