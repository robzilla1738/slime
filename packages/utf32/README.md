# utf32

Convert strict UTF-8 to UTF-32 and back. Pass true for little endian and false for big endian. Preserve byte order marks as ordinary scalars and reject surrogate code points. Both functions return the number of output elements written. An error may leave a partial prefix.

```slime
use utf32.{encode, decode}

test "example" {
    let mut buf = [0u8; 4]
    assert encode([195u8,169u8], true, mut buf)? == 4usize
    let mut out = [0u8; 2]
    assert decode(buf, true, mut out)? == 2usize && out[1usize] == 169u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded binary inputs of increasing lengths to a Python reference.
