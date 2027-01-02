# newline_codec

Convert mixed CR, LF and CRLF line endings to LF or, when crlf is true, CRLF. Preserve all other bytes and whether the last line was terminated. Return output byte count. The destination stays unchanged if too short.

```slime
use newline_codec.{normalize}

test "example" {
    let mut dst = [0u8; 6]
    assert normalize([97u8, 13u8, 10u8, 98u8, 13u8], false, mut dst)? == 4usize
    assert dst[1usize] == 10u8 && dst[2usize] == 98u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded text inputs of increasing lengths to a Python reference.
