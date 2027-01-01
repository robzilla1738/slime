# json_pointer

Encode or decode one RFC 6901 reference token in bytes. Escapes ~ as ~0 and / as ~1. Raw slashes and unknown or incomplete escapes are rejected on decode. Returns bytes written. Discard partial output on error.

```slime
use json_pointer.{escape, unescape}

test "example" {
    let mut buf = [0u8; 4]
    assert escape([47u8, 126u8], mut buf)? == 4usize
    let mut token = [0u8; 2]
    assert unescape(buf, mut token)? == 2usize
    assert token[0usize] == 47u8 && token[1usize] == 126u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded developer tool inputs of increasing lengths to a Python reference.
