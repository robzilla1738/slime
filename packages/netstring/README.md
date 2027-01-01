# netstring

Binary-safe netstrings. Decimal lengths count bytes. Decode exactly one frame, rejecting leading zeros, missing commas, truncation and trailing data.

Both functions take a byte slice and a mutable output slice. They return the
written length or a typed error. Discard partial output on error. Inputs and
outputs must be disjoint. No heap allocation or ambient grants are required.

```slime
use netstring.{encode_netstring, decode_netstring}

test "example" {
    let payload = [104u8, 101u8, 108u8, 108u8, 111u8, 32u8, 119u8, 111u8, 114u8, 108u8, 100u8, 33u8]
    let mut frame = [0u8; 16]
    let n = encode_netstring(payload, mut frame)?
    assert n == 16usize
    let mut out = [0u8; 12]
    assert decode_netstring(frame, mut out)? == payload.len()
    for i in 0usize..payload.len() { assert out[i] == payload[i] }
}
```

Version 0.1.0 supports Slime >=0.0.10. License MIT OR Apache-2.0.
Maintainer policy follows semantic versioning with zero dependencies.
Run `slime test . --offline --no-record` to replay the deterministic cases.
