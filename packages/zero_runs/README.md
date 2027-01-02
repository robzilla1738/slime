# zero_runs

Compress sparse byte streams. Nonzero bytes are literal. Zero followed by a count from 1 to 255 represents that many zero bytes. Both functions return bytes written. Discard partial output on error.

```slime
use zero_runs.{encode, decode}

test "example" {
    let mut buf = [0u8; 3]
    let mut out = [9u8; 5]
    assert encode([1u8,0u8,0u8,0u8,0u8], mut buf)? == 3usize
    assert buf[2usize] == 4u8
    assert decode(buf, mut out)? == 5usize
    assert out[4usize] == 0u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded compression inputs of increasing lengths to a Python reference.
