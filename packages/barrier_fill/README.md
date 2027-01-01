# barrier_fill

Compute the trapped water depth above each column of a one-dimensional elevation profile. The profile drains at either end. Uses one forward and one reverse pass. Return the number of depths written. Short output remains unchanged.

```slime
use barrier_fill.{fill_depth}

test "example" {
    let mut out = [0u32; 4]
    assert fill_depth([5u32,1u32,2u32,3u32],mut out)? == 4usize
    assert out[1usize] == 2u32 && out[2usize] == 1u32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded event and signal inputs of increasing lengths to a Python reference.
