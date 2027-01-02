# dns_txt

Concatenate all length-prefixed character strings in one DNS TXT record's RDATA. Preserve arbitrary bytes, including NUL. Return bytes written. Require at least one string. Truncation and short output leave complete earlier strings.

```slime
use dns_txt.{join_text}

test "example" {
    let mut dst = [0u8; 3]
    assert join_text([1u8,65u8,2u8,66u8,67u8],mut dst)? == 3usize
    assert dst[2usize] == 67u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded network packet and address inputs of increasing lengths to a Python reference.
