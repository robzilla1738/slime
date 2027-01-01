# source_vlq

Encode or decode one canonical signed 32-bit source map Base64 VLQ field. The sign bit alone denotes the minimum i32. Reject overflow, redundant groups and trailing bytes. The writer returns the output length. Discard partial output on error.

```slime
use source_vlq.{encode, decode}

test "example" {
    let mut buf = [0u8; 7]
    assert encode(-17i32, mut buf)? == 2usize
    assert decode(buf[0usize..2usize])? == -17i32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded developer tool inputs of increasing lengths to a Python reference.
