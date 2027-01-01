# largest_rectangle

Find the largest contiguous rectangle under a histogram of unit-width nonnegative bars. Supply one scratch index per bar. Return area in square units. A monotonic stack gives linear running time.

```slime
use largest_rectangle.{rectangle}

test "example" {
    let mut work = [0usize; 6]
    assert rectangle([2u32,1u32,5u32,6u32,2u32,3u32], mut work)? == 10u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded planning and sequence inputs of increasing lengths to a Python reference.
