# binomial_row

Write row n of Pascal's triangle, from choose(n,0) through choose(n,n). Return elements written. All coefficients through n=67 fit u64. Reject larger rows and short destinations before writing.

```slime
use binomial_row.{coefficients}

test "example" {
    let mut dst = [0u64;6]
    assert coefficients(5usize,mut dst)? == 6usize
    assert dst[3usize] == 10u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numeric and statistical inputs of increasing lengths to a Python reference.
