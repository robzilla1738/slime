# ip_fragment

Plan IPv4 fragmentation with a 20-byte header, no options, DF clear and MTU at least 68. Write wire flags plus fragment offset and total length pairs. Input length excludes the header. Return output element count. A single fragment represents an unfragmented packet. Short output retains completed pairs.

```slime
use ip_fragment.{fragments}

test "example" {
    let mut out = [0u16; 4]
    assert fragments(1500u16,1500u16,mut out)? == 4usize
    assert out[0usize] == 8192u16 && out[2usize] == 185u16
    assert out[3usize] == 40u16
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded network packet and address inputs of increasing lengths to a Python reference.
