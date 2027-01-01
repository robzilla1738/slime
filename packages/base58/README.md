# base58

Bitcoin alphabet Base58 for short binary identifiers. Preserves every leading zero. This is raw radix conversion without checksums. Time is quadratic, so bound identifier length before use.

Both functions take a byte slice and a mutable output slice. They return the
written length or a typed error. Discard partial output on error. Inputs and
outputs must be disjoint. No heap allocation or ambient grants are required.

```slime
use base58.{encode_base58, decode_base58}

test "example" {
    let payload = [0u8, 0u8, 72u8, 101u8, 108u8, 108u8, 111u8, 32u8, 87u8, 111u8, 114u8, 108u8, 100u8]
    let mut frame = [0u8; 17]
    let n = encode_base58(payload, mut frame)?
    assert n == 17usize
    let mut out = [0u8; 13]
    assert decode_base58(frame, mut out)? == payload.len()
    for i in 0usize..payload.len() { assert out[i] == payload[i] }
}
```

Version 0.1.0 supports Slime >=0.0.10. License MIT OR Apache-2.0.
Maintainer policy follows semantic versioning with zero dependencies.
Run `slime test . --offline --no-record` to replay the deterministic cases.
