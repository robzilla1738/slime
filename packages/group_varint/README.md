# group_varint

Store groups of four u32 values in minimal little-endian widths. Each group starts with one control byte holding four two-bit widths minus one, low pair first. Encoding returns bytes written. Decoding rejects redundant high zeros and returns the number of integers. Discard partial output on error.

```slime
use group_varint.{encode, decode}

test "example" {
    let mut buf = [0u8; 6]
    let mut out = [0u32; 4]
    assert encode([0u32,256u32,2u32,3u32], mut buf)? == 6usize
    assert buf[0usize] == 4u8
    assert decode(buf, mut out)? == 4usize
    assert out[1usize] == 256u32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded compression inputs of increasing lengths to a Python reference.
