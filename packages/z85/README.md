# z85

Convert four-byte groups to five printable ZeroMQ Z85 characters and back. Use complete groups with no padding or whitespace. Reject values outside the unsigned 32-bit range. Both functions return the number of output elements written. An error may leave a partial prefix.

```slime
use z85.{encode, decode}

test "example" {
    let mut buf = [0u8; 5]
    assert encode([134u8,79u8,210u8,111u8], mut buf)? == 5usize
    let mut out = [0u8; 4]
    assert decode(buf, mut out)? == 4usize && buf[0usize] == 72u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded binary inputs of increasing lengths to a Python reference.
