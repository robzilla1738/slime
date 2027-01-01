# range_min

Index a series in a flat segment tree with linear construction, logarithmic replacement and half-open minimum queries. Supply two cells per element. Keep exactly the active tree slice for later calls.

```slime
use range_min.{build_tree, replace_at, minimum}

test "example" {
    let mut tree = [0i32; 10]
    build_tree([5i32, 3i32, 7i32, -8i32, 9i32], mut tree)?
    assert minimum(tree, 0usize, 3usize)? == 3i32
    assert minimum(tree, 2usize, 5usize)? == -8i32
    replace_at(mut tree, 3usize, 10i32)?
    assert minimum(tree, 2usize, 5usize)? == 7i32
    assert minimum(tree, 3usize, 3usize).is_err()
}
```

This library requires no grants, trusted code or external dependencies.
It supports Slime >=0.0.10 and uses MIT OR Apache-2.0 licensing.
The maintainer policy is semantic versioning. Replay the examples and
boundary checks with `slime test . --offline --no-record`.
