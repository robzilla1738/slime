# rice_codes

Rice-code u32 values with k from 0 to 31. A unary quotient (zeros then one) precedes the k-bit remainder. Small k can produce long runs. Bytes are MSB first and the last byte is zero padded. Encoding returns meaningful bits. Decode exactly that many bits to recover the number of integers written. Discard partial output on error.

```slime
use rice_codes.{encode, decode}

test "example" {
    let mut buf = [255u8; 1]
    let mut out = [0u32; 2]
    let bits = encode([0u32,5u32], 2u32, mut buf)?
    assert bits == 7usize
    assert decode(buf, 2u32, bits, mut out)? == 2usize
    assert out[1usize] == 5u32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded compression inputs of increasing lengths to a Python reference.
