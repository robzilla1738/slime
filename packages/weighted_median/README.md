# weighted_median

Return the lower weighted median of unsorted i32 values with u32 frequencies. Require equal lengths and a positive weight total fitting u64. Use a fixed 32-step search over values without expanding or changing the input.

```slime
use weighted_median.{median}

test "example" {
    assert median([8i32,1i32,2i32],[2u32,1u32,1u32])? == 2i32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numeric and statistical inputs of increasing lengths to a Python reference.
