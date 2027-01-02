# modified_utf8

Convert strict UTF-8 to Java modified UTF-8 payload bytes and back, without a length header. Encode NUL in two bytes and supplementary scalars as surrogate pairs. Reject unpaired surrogates and other overlong forms. Both functions return the number of output elements written. An error may leave a partial prefix.

```slime
use modified_utf8.{encode, decode}

test "example" {
    let mut buf = [0u8; 3]
    assert encode([0u8,65u8], mut buf)? == 3usize
    let mut out = [0u8; 2]
    assert decode(buf, mut out)? == 2usize && out[0usize] == 0u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded binary inputs of increasing lengths to a Python reference.
