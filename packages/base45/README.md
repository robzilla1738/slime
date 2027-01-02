# base45

RFC 9285 Base45 for QR payloads. Spaces are data. Decoding rejects partial groups, invalid symbols and out-of-range pairs or triples.

Both functions take a byte slice and a mutable output slice. They return the
written length or a typed error. Discard partial output on error. Inputs and
outputs must be disjoint. No heap allocation or ambient grants are required.

```slime
use base45.{encode_base45, decode_base45}

test "example" {
    let payload = [72u8, 101u8, 108u8, 108u8, 111u8, 33u8, 33u8]
    let mut frame = [0u8; 11]
    let n = encode_base45(payload, mut frame)?
    assert n == 11usize
    let mut out = [0u8; 7]
    assert decode_base45(frame, mut out)? == payload.len()
    for i in 0usize..payload.len() { assert out[i] == payload[i] }
}
```

Version 0.1.0 supports Slime >=0.0.10. License MIT OR Apache-2.0.
Maintainer policy follows semantic versioning with zero dependencies.
Run `slime test . --offline --no-record` to replay the deterministic cases.
