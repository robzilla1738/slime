# ascii85

Raw ASCII85 with z compression for zero tuples. Decode whitespace and short tails. Strip Adobe delimiters first. Reject impossible 32-bit groups, incomplete tails and misplaced z.

Both functions take a byte slice and a mutable output slice. They return the
written length or a typed error. Discard partial output on error. Inputs and
outputs must be disjoint. No heap allocation or ambient grants are required.

```slime
use ascii85.{encode_ascii85, decode_ascii85}

test "example" {
    let payload = [77u8, 97u8, 110u8, 32u8, 105u8, 115u8, 32u8, 100u8, 105u8, 115u8, 116u8, 105u8, 110u8, 103u8, 117u8, 105u8, 115u8, 104u8, 101u8, 100u8]
    let mut frame = [0u8; 25]
    let n = encode_ascii85(payload, mut frame)?
    assert n == 25usize
    let mut out = [0u8; 20]
    assert decode_ascii85(frame, mut out)? == payload.len()
    for i in 0usize..payload.len() { assert out[i] == payload[i] }
}
```

Version 0.1.0 supports Slime >=0.0.10. License MIT OR Apache-2.0.
Maintainer policy follows semantic versioning with zero dependencies.
Run `slime test . --offline --no-record` to replay the deterministic cases.
