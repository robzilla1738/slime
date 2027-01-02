# runs_test

Return the observed number of runs, longest run and count of ones for a binary sequence. These are the sample statistics for a runs test. Empty input returns three zeros. Reject bytes other than 0 and 1.

```slime
use runs_test.{runs}

test "example" {
    let (r,m,k) = runs([1u8,1u8,0u8,1u8,1u8,1u8])?
    assert r == 3usize && m == 3usize && k == 5usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numeric and statistical inputs of increasing lengths to a Python reference.
