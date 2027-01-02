# tbcd

Convert ASCII phone symbols 0–9, *, #, a, b and c to and from telephony BCD. Store the first symbol in the low nibble. Only the final high nibble may be a filler (15). Both functions return the number of output elements written. An error may leave a partial prefix.

```slime
use tbcd.{encode, decode}

test "example" {
    let mut buf = [0u8; 2]
    assert encode([49u8,50u8,35u8], mut buf)? == 2usize
    let mut out = [0u8; 3]
    assert decode(buf, mut out)? == 3usize && out[2usize] == 35u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded binary inputs of increasing lengths to a Python reference.
