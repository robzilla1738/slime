# dns_name

Convert absolute ASCII hostnames with a trailing dot to uncompressed DNS wire names and back. Preserve case. Enforce LDH labels, the 63-byte label and 255-byte wire limits. Use a single dot for the root. Reject pointers and trailing data.

Both functions take a byte slice and a mutable output slice. They return the
written length or a typed error. Discard partial output on error. Inputs and
outputs must be disjoint. No heap allocation or ambient grants are required.

```slime
use dns_name.{encode_dns_name, decode_dns_name}

test "example" {
    let payload = [119u8, 119u8, 119u8, 46u8, 101u8, 120u8, 97u8, 109u8, 112u8, 108u8, 101u8, 46u8, 99u8, 111u8, 109u8, 46u8]
    let mut frame = [0u8; 17]
    let n = encode_dns_name(payload, mut frame)?
    assert n == 17usize
    let mut out = [0u8; 16]
    assert decode_dns_name(frame, mut out)? == payload.len()
    for i in 0usize..payload.len() { assert out[i] == payload[i] }
}
```

Version 0.1.0 supports Slime >=0.0.10. License MIT OR Apache-2.0.
Maintainer policy follows semantic versioning with zero dependencies.
Run `slime test . --offline --no-record` to replay the deterministic cases.
