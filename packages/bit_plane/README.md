# bit_plane

Split bytes into eight bit planes from most significant to least significant, MSB first within each byte. The input length must be divisible by eight. Both functions return bytes written. Discard partial output on error.

```slime
use bit_plane.{encode, decode}

test "example" {
    let mut planes = [0u8; 8]
    let mut data = [0u8; 8]
    assert encode([128u8; 8], mut planes)? == 8usize
    assert planes[0usize] == 255u8
    assert decode(planes, mut data)? == 8usize
    assert data[7usize] == 128u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded compression inputs of increasing lengths to a Python reference.
