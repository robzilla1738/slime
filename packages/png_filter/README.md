# png_filter

Filter and reconstruct PNG scanlines. Supply the previous unfiltered row (zero-filled for the first row), bytes per pixel rounded up and the filter number (0 None, 1 Sub, 2 Up, 3 Average, 4 Paeth). Omit the filter tag from the row bytes. Both functions return the number of output elements written. An error may leave a partial prefix.

```slime
use png_filter.{encode, decode}

test "example" {
    let mut buf = [0u8; 2]
    let prev = [0u8,0u8]
    assert encode([255u8,1u8], prev, 1usize, 1u8, mut buf)? == 2usize
    let mut out = [0u8; 2]
    assert decode(buf, prev, 1usize, 1u8, mut out)? == 2usize && out[1usize] == 1u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded binary inputs of increasing lengths to a Python reference.
