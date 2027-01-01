# window_cardinality

Count distinct bytes per complete window with a sliding frequency table. Width must be positive. Oversized windows produce no results. Supply one cell per window. Capacity errors leave output intact. Runs in linear time.

```slime
use window_cardinality.{distinct}

test "example" {
    let mut out = [0usize; 3]
    assert distinct("aaabc".as_bytes(), 3usize, mut out)? == 3usize
    assert out[0usize] == 1usize && out[1usize] == 2usize && out[2usize] == 3usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded sequence and indexing inputs of increasing lengths to a Python reference.
