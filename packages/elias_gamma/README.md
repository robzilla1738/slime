# elias_gamma

Elias gamma-code positive u32 values using a unary prefix followed by the low binary digits. Bytes are MSB first and the last byte is zero padded. Encoding returns meaningful bits. Decode exactly that many bits to recover the number of integers written. Discard partial output on error.

```slime
use elias_gamma.{encode, decode}

test "example" {
    let mut buf = [255u8; 1]
    let mut out = [0u32; 2]
    let bits = encode([1u32,3u32], mut buf)?
    assert bits == 4usize
    assert decode(buf, bits, mut out)? == 2usize
    assert out[1usize] == 3u32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded compression inputs of increasing lengths to a Python reference.
