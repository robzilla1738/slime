# pbm_row

Pack PBM P4 rows from one byte per pixel (1 black, 0 white). Pass the exact pixel width as the decode output length. Padding at the low end is written as zero and ignored on input. Both functions return the number of output elements written. An error may leave a partial prefix.

```slime
use pbm_row.{encode, decode}

test "example" {
    let mut buf = [0u8; 1]
    assert encode([1u8,0u8,1u8], mut buf)? == 1usize && buf[0usize] == 160u8
    let mut out = [0u8; 3]
    assert decode(buf, mut out)? == 3usize && out[1usize] == 0u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded binary inputs of increasing lengths to a Python reference.
