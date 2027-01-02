# cobs

Consistent Overhead Byte Stuffing for serial packets. Pass a single frame without its trailing zero delimiter. Empty input encodes to a single code byte. Decoding accepts a final full block with or without a redundant empty block.

Both functions take a byte slice and a mutable output slice. They return the
written length or a typed error. Discard partial output on error. Inputs and
outputs must be disjoint. No heap allocation or ambient grants are required.

```slime
use cobs.{encode_cobs, decode_cobs}

test "example" {
    let payload = [97u8, 0u8, 98u8, 0u8]
    let mut frame = [0u8; 5]
    let n = encode_cobs(payload, mut frame)?
    assert n == 5usize
    let mut out = [0u8; 4]
    assert decode_cobs(frame, mut out)? == payload.len()
    for i in 0usize..payload.len() { assert out[i] == payload[i] }
}
```

Version 0.1.0 supports Slime >=0.0.10. License MIT OR Apache-2.0.
Maintainer policy follows semantic versioning with zero dependencies.
Run `slime test . --offline --no-record` to replay the deterministic cases.
