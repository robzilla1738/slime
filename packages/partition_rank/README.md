# partition_rank

SQL-style RANK for ascending i32 partitions and ascending i32 scores within each partition. Equal scores share a one-based rank, the next rank counts every earlier row. Checks ordering and lengths before writing. Returns row count in linear time.

```slime
use partition_rank.{rank}

test "example" {
    let mut ranks = [0usize; 4]
    assert rank([1i32, 1i32, 1i32, 2i32], [5i32, 5i32, 8i32, 1i32], mut ranks)? == 4usize
    assert ranks[1usize] == 1usize && ranks[2usize] == 3usize && ranks[3usize] == 1usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded relational and allocation inputs of increasing lengths to a Python reference.
