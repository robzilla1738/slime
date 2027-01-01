# rational_limit

Find the closest reduced fraction to numerator / denominator with denominator at most limit. All arguments are u32. Require a positive denominator and limit. Ties favor the smaller denominator then smaller numerator. Return numerator first.

```slime
use rational_limit.{approximate}

test "example" {
    let (a,b) = approximate(355u32,113u32,10u32)?
    assert a == 22u32 && b == 7u32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numeric and statistical inputs of increasing lengths to a Python reference.
