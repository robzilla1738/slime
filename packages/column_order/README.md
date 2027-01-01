# column_order

Stable ascending lexicographic order for two parallel i32 columns. Returns the row count and writes zero-based row indices. Supply separate scratch and output slices with at least one slot per row. Checks shape and capacity before writing. Iterative merge sort uses O(n log n) time.

```slime
use column_order.{order}

test "example" {
    let mut out = [0usize; 3]
    let mut scratch = [0usize; 3]
    assert order([5i32, 1i32, 1i32], [3i32, 8i32, 7i32], mut scratch, mut out)? == 3usize
    assert out[0usize] == 2usize && out[1usize] == 1usize && out[2usize] == 0usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded relational and allocation inputs of increasing lengths to a Python reference.
