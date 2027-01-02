# kendall_pairs

Count pairwise rank agreement in two equal-length integer series. Return concordant, discordant and tied pair counts. A tie on either coordinate counts only once. Uses constant space and quadratic time.

```slime
use kendall_pairs.{concordance}

test "example" {
    let (a,b,t) = concordance([1i32,2i32,3i32],[4i32,6i32,5i32])?
    assert a == 2u64 && b == 1u64 && t == 0u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numeric and statistical inputs of increasing lengths to a Python reference.
