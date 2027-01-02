# ebml_vint

Write finite EBML element sizes using the shortest width and decode streams of one- through eight-byte sizes, including padded sizes. Reserve all-ones payloads for the unknown-length marker and reject them here. Both functions return the number of output elements written. An error may leave a partial prefix.

```slime
use ebml_vint.{encode, decode}

test "example" {
    let mut buf = [0u8; 3]
    assert encode([126u64,127u64], mut buf)? == 3usize
    let mut out = [0u64; 2]
    assert decode(buf, mut out)? == 2usize && out[1usize] == 127u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded binary inputs of increasing lengths to a Python reference.
