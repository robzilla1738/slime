# rolling_energy

Calculate the exact sum of squared signed 16-bit samples for every complete sliding window in linear time. Width must fit the input and lie in 1 through 17179869183. Supply one u64 per window. Check shape and capacity before writing. Return window count.

```slime
use rolling_energy.{energy}

test "example" {
    let mut out = [0u64; 2]
    assert energy([3i16,-4i16,0i16],2usize,mut out)? == 2usize
    assert out[0usize] == 25u64 && out[1usize] == 16u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded event and signal inputs of increasing lengths to a Python reference.
