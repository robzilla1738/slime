# utf16le

Convert UTF-8 bytes to UTF-16 little endian and back. Reject malformed UTF-8, odd byte counts and unpaired surrogates. Treat a BOM as an ordinary scalar.

Both functions take a byte slice and a mutable output slice. They return the
written length or a typed error. Discard partial output on error. Inputs and
outputs must be disjoint. No heap allocation or ambient grants are required.

```slime
use utf16le.{encode_utf16le, decode_utf16le}

test "example" {
    let payload = [97u8, 240u8, 159u8, 141u8, 142u8]
    let mut frame = [0u8; 6]
    let n = encode_utf16le(payload, mut frame)?
    assert n == 6usize
    let mut out = [0u8; 5]
    assert decode_utf16le(frame, mut out)? == payload.len()
    for i in 0usize..payload.len() { assert out[i] == payload[i] }
}
```

Version 0.1.0 supports Slime >=0.0.10. License MIT OR Apache-2.0.
Maintainer policy follows semantic versioning with zero dependencies.
Run `slime test . --offline --no-record` to replay the deterministic cases.
