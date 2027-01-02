# packbits

TIFF PackBits row compression. Runs of three or more use repeat packets. The decoder handles literal and repeat packets, including two-byte repeats and the reserved no-op. Limit expansion with the output slice.

Both functions take a byte slice and a mutable output slice. They return the
written length or a typed error. Discard partial output on error. Inputs and
outputs must be disjoint. No heap allocation or ambient grants are required.

```slime
use packbits.{encode_packbits, decode_packbits}

test "example" {
    let payload = [97u8, 97u8, 97u8, 98u8, 99u8, 99u8]
    let mut frame = [0u8; 6]
    let n = encode_packbits(payload, mut frame)?
    assert n == 6usize
    let mut out = [0u8; 6]
    assert decode_packbits(frame, mut out)? == payload.len()
    for i in 0usize..payload.len() { assert out[i] == payload[i] }
}
```

Version 0.1.0 supports Slime >=0.0.10. License MIT OR Apache-2.0.
Maintainer policy follows semantic versioning with zero dependencies.
Run `slime test . --offline --no-record` to replay the deterministic cases.
