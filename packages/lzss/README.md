# lzss

Compress byte slices with a 4095-byte sliding window. Each low-bit-first flag byte covers up to eight tokens. A clear bit stores a literal, a set bit stores a big-endian word with 12 bits of distance and four bits of length minus three. The longest match wins, nearest on ties. Overlap is allowed. Unused flag bits must be zero. Both functions return byte counts. Discard partial output on error.

```slime
use lzss.{encode, decode}

test "example" {
    let mut buf = [0u8; 4]
    let mut out = [0u8; 12]
    assert encode([65u8; 12], mut buf)? == 4usize
    assert buf[0usize] == 2u8 && buf[3usize] == 24u8
    assert decode(buf, mut out)? == 12usize
    assert out[11usize] == 65u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded compression inputs of increasing lengths to a Python reference.
