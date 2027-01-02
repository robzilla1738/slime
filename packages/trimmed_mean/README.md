# trimmed_mean

Compute an exact trimmed mean as signed sum and retained count. Discard cut observations from each end after sorting. Require at least one retained value, at most 2^32 - 1 inputs, and one scratch slot per input. Shell sort preserves the source.

```slime
use trimmed_mean.{trim}

test "example" {
    let mut work = [0i32;4]
    let (sum,n) = trim([12i32,-8i32,1i32,2i32],1usize,mut work)?
    assert sum == 3i64 && n == 2usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numeric and statistical inputs of increasing lengths to a Python reference.
