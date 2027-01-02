# outer_join

Stable full outer merge join on ascending i32 keys. Returns the number of slots written as alternating one-based left and right row numbers, with zero for a missing row. Duplicate groups expand in left-major order. Validates sort order and capacity before writing. Time is linear in input plus output size.

```slime
use outer_join.{pairs}

test "example" {
    let mut out = [0usize; 6]
    assert pairs([2i32, 4i32], [1i32, 2i32], mut out)? == 6usize
    assert out[0usize] == 0usize && out[1usize] == 1usize
    assert out[2usize] == 1usize && out[3usize] == 2usize
    assert out[4usize] == 2usize && out[5usize] == 0usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded relational and allocation inputs of increasing lengths to a Python reference.
