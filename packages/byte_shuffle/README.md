# byte_shuffle

Transpose fixed-width binary records to byte-major order before compression. Width must be nonzero and divide the input size. Both functions return bytes written. Discard partial output on error.

```slime
use byte_shuffle.{encode, decode}

test "example" {
    let mut data = [0u8; 4]
    let mut out = [0u8; 4]
    assert encode([1u8,2u8,3u8,4u8], 2usize, mut data)? == 4usize
    assert data[1usize] == 3u8
    assert decode(data, 2usize, mut out)? == 4usize
    assert out[1usize] == 2u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded compression inputs of increasing lengths to a Python reference.
