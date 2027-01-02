# pcx_rle

Pack or unpack a PCX scanline. Runs split at 63 bytes and bytes with both top bits set always use a run. Pass the exact row capacity to bound expansion and compare the returned size with the expected width. Both functions return the number of output elements written. An error may leave a partial prefix.

```slime
use pcx_rle.{encode, decode}

test "example" {
    let mut buf = [0u8; 2]
    assert encode([199u8,199u8,199u8], mut buf)? == 2usize
    let mut out = [0u8; 3]
    assert decode(buf, mut out)? == 3usize && out[2usize] == 199u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded binary inputs of increasing lengths to a Python reference.
