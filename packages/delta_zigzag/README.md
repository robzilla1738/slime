# delta_zigzag

Encode signed 32-bit samples as unsigned zigzag deltas from a zero starting value. Decode rejects deltas or accumulated samples outside the original range before writing. Both functions return the sample count and need one output slot per input.

```slime
use delta_zigzag.{encode, decode}

test "example" {
    let mut buf = [0u64; 3]
    assert encode([1i32,-1i32,0i32],mut buf)? == 3usize
    assert buf[1usize] == 3u64
    let mut out = [0i32; 3]
    assert decode(buf,mut out)? == 3usize && out[1usize] == -1i32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded event and signal inputs of increasing lengths to a Python reference.
