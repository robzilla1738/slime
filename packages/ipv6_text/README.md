# ipv6_text

Format eight network-order IPv6 words in lowercase hexadecimal, compressing the leftmost longest run of at least two zero words. Use hex even for IPv4-mapped addresses. Return the byte count without NUL. A 39-byte output fits every address. Errors leave output unchanged.

```slime
use ipv6_text.{compress}

test "example" {
    let mut out = [0u8; 39]
    assert compress([0u16;8],mut out)? == 2usize
    assert out[0usize] == 58u8 && out[1usize] == 58u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded network packet and address inputs of increasing lengths to a Python reference.
