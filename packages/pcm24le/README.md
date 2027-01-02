# pcm24le

Read and write signed 24-bit little-endian PCM. Pass i32 samples from -8388608 through 8388607. Packing validates every sample before writing and returns bytes. Unpacking rejects incomplete triples and returns samples.

```slime
use pcm24le.{pack, unpack}

test "example" {
    let mut data = [0u8; 6]
    let mut out = [0i32; 2]
    assert pack([-2i32,256i32], mut data)? == 6usize
    assert data[0usize] == 254u8 && data[4usize] == 1u8
    assert unpack(data, mut out)? == 2usize
    assert out[0usize] == -2i32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded digital signal inputs of increasing lengths to a Python reference.
