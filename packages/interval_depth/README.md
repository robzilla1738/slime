# interval_depth

Count active half-open intervals at nondecreasing i32 query times. Supply separately sorted starts and ends, with start[i] strictly less than end[i]. Equal timestamps end before new starts. Returns query count. Validates order, feasibility and capacity before a linear sweep.

```slime
use interval_depth.{depth}

test "example" {
    let mut active = [0usize; 3]
    assert depth([0i32, 1i32], [2i32, 4i32], [1i32, 2i32, 4i32], mut active)? == 3usize
    assert active[0usize] == 2usize && active[1usize] == 1usize && active[2usize] == 0usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded relational and allocation inputs of increasing lengths to a Python reference.
