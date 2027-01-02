# linear_resample

Resample a nonempty sequence of i32 values to a positive output count with endpoint-aligned linear interpolation and exact rational arithmetic. Round toward zero. A single output takes the first input. Limit both lengths to the u32 range. Return samples written. Validate before writing.

```slime
use linear_resample.{resample}

test "example" {
    let mut dst = [0i32;4]
    assert resample([-2i32,2i32],4usize,mut dst)? == 4usize
    assert dst[1usize] == 0i32 && dst[3usize] == 2i32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numeric and statistical inputs of increasing lengths to a Python reference.
