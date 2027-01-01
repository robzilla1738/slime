# prefix_block

Front-code one byte key against the preceding key in a sorted index. Store the common prefix length as two big-endian bytes followed by the literal suffix. Prefixes longer than 65535 bytes leave the excess in the suffix. Both functions return bytes written. Discard partial output on error.

```slime
use prefix_block.{encode, decode}

test "example" {
    let last = "hello".as_bytes()
    let mut buf = [0u8; 4]
    let mut key = [0u8; 5]
    assert encode("helps".as_bytes(), last, mut buf)? == 4usize
    assert decode(buf, last, mut key)? == 5usize
    assert key[3usize] == 112u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded compression inputs of increasing lengths to a Python reference.
