# haar_lift

Split signed PCM into a low band of floor-rounded pair averages followed by a high band of differences (second minus first). Odd trailing samples pass through at the end of the low band. Both directions require one output slot per input sample. Invalid coefficients leave the output untouched.

```slime
use haar_lift.{forward, inverse}

test "example" {
    let mut bands = [0i32; 3]
    forward([-3i16, 2i16, 10i16], mut bands)?
    assert bands[0usize] == -1i32 && bands[1usize] == 10i32 && bands[2usize] == 5i32
    let mut back = [0i16; 3]
    inverse(bands, mut back)?
    assert back[0usize] == -3i16 && back[1usize] == 2i16 && back[2usize] == 10i16
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded series of increasing lengths to a Python reference.
