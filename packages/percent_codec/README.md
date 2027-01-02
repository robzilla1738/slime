# percent_codec

RFC 3986 component encoding. Only unreserved bytes pass unchanged. The decoder accepts either hex case and preserves literal plus signs. Do not use as a form decoder.

Both functions take a byte slice and a mutable output slice. They return the
written length or a typed error. Discard partial output on error. Inputs and
outputs must be disjoint. No heap allocation or ambient grants are required.

```slime
use percent_codec.{encode_percent_codec, decode_percent_codec}

test "example" {
    let payload = [97u8, 43u8, 32u8, 126u8, 47u8]
    let mut frame = [0u8; 11]
    let n = encode_percent_codec(payload, mut frame)?
    assert n == 11usize
    let mut out = [0u8; 5]
    assert decode_percent_codec(frame, mut out)? == payload.len()
    for i in 0usize..payload.len() { assert out[i] == payload[i] }
}
```

Version 0.1.0 supports Slime >=0.0.10. License MIT OR Apache-2.0.
Maintainer policy follows semantic versioning with zero dependencies.
Run `slime test . --offline --no-record` to replay the deterministic cases.
