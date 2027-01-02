# pcm_delta

Compress signed 16-bit PCM samples. Predict from the previous sample (initially zero), ZigZag the difference and write canonical unsigned LEB128. Encoding returns bytes, decoding returns samples. Reject nonminimal codes and out-of-range reconstruction. Discard partial output on error.

```slime
use pcm_delta.{encode, decode}

test "example" {
    let mut buf = [0u8; 4]
    let mut out = [0i16; 3]
    assert encode([1i16,-1i16,64i16], mut buf)? == 4usize
    assert buf[1usize] == 3u8 && buf[2usize] == 130u8
    assert decode(buf, mut out)? == 3usize
    assert out[2usize] == 64i16
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded compression inputs of increasing lengths to a Python reference.
