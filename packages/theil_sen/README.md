# theil_sen

Estimate slope per sample for evenly spaced signed measurements using the median of all pair slopes. At least two samples. Provide n times (n minus one) divided by two f64 scratch slots. Uses heap sort. Average the central pair for even counts.

```slime
use theil_sen.{slope}

test "example" {
    let mut work = [0.0f64;6]
    assert slope([3i32,5i32,7i32,9i32],mut work)? == 2.0f64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numeric and statistical inputs of increasing lengths to a Python reference.
