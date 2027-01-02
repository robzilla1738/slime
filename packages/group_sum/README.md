# group_sum

Group ascending i32 keys and parallel i32 observations into alternating i64 key and sum slots. Returns slots written. Checks lengths, order, intermediate overflow and space before writing. Uses two linear passes.

```slime
use group_sum.{aggregate}

test "example" {
    let mut out = [0i64; 4]
    assert aggregate([-1i32, -1i32, 7i32], [3i32, 1i32, -8i32], mut out)? == 4usize
    assert out[0usize] == -1i64 && out[1usize] == 4i64 && out[3usize] == -8i64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded relational and allocation inputs of increasing lengths to a Python reference.
