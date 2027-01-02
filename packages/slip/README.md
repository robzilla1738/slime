# slip

RFC 1055 serial framing. Encoding appends END and escapes both special octets. Decode one terminated frame without a leading sync byte. Split a stream at END first and discard synchronization frames as needed.

Both functions take a byte slice and a mutable output slice. They return the
written length or a typed error. Discard partial output on error. Inputs and
outputs must be disjoint. No heap allocation or ambient grants are required.

```slime
use slip.{encode_slip, decode_slip}

test "example" {
    let payload = [97u8, 192u8, 219u8]
    let mut frame = [0u8; 6]
    let n = encode_slip(payload, mut frame)?
    assert n == 6usize
    let mut out = [0u8; 3]
    assert decode_slip(frame, mut out)? == payload.len()
    for i in 0usize..payload.len() { assert out[i] == payload[i] }
}
```

Version 0.1.0 supports Slime >=0.0.10. License MIT OR Apache-2.0.
Maintainer policy follows semantic versioning with zero dependencies.
Run `slime test . --offline --no-record` to replay the deterministic cases.
