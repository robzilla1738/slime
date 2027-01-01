# asof_join

Match sorted, nondecreasing event times to the latest reference at or before each event in linear time. Output is a one-based row number or zero when no match exists. Equal timestamps select the last row. Both timelines are checked before writes.

```slime
use asof_join.{backward}

test "example" {
    let mut rows = [0usize; 4]
    backward([1u64, 4u64, 5u64, 7u64], [4u64, 4u64, 6u64], mut rows)?
    assert rows[0usize] == 0usize && rows[1usize] == 2usize
    assert rows[2usize] == 2usize && rows[3usize] == 3usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded series of increasing lengths to a Python reference.
