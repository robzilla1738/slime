# dc_block

Remove DC offset from a mono PCM block using the first difference plus the previous output times a Q15 feedback coefficient from 0 to 32767. Start with zero history, truncate feedback toward zero and saturate each output to i16. Returns samples written.

```slime
use dc_block.{remove}

test "example" {
    let mut out = [0i16; 4]
    assert remove([16i16; 4], 16384u32, mut out)? == 4usize
    assert out[0usize] == 16i16 && out[3usize] == 2i16
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded digital signal inputs of increasing lengths to a Python reference.
