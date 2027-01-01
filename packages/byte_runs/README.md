# byte_runs

Partition a byte stream into maximal constant runs. Writes alternating byte and run length as machine words without splitting long runs. Returns slots used. A linear counting pass ensures output stays untouched if too small.

```slime
use byte_runs.{partition}

test "example" {
    let mut dst = [0usize; 4]
    assert partition("xxxzz".as_bytes(), mut dst)? == 4usize
    assert dst[0usize] == 120usize && dst[1usize] == 3usize && dst[3usize] == 2usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded sequence and indexing inputs of increasing lengths to a Python reference.
