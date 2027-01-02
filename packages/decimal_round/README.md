# decimal_round

Round signed integer amounts to the nearest multiple of a positive step, ties to an even multiple. Return output count. Short output and nonpositive step fail before writing. Overflow leaves the earlier rounded prefix.

```slime
use decimal_round.{round_units}

test "example" {
    let mut dst = [0i64;2]
    assert round_units([-15i64,25i64],10i64,mut dst)? == 2usize
    assert dst[0usize] == -20i64 && dst[1usize] == 20i64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numeric and statistical inputs of increasing lengths to a Python reference.
