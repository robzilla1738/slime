# fenwick_tree

Maintain nonnegative event counts with logarithmic point updates, prefix totals and half-open interval queries. Start with zero-filled storage. Failed updates preserve every cell.

```slime
use fenwick_tree.{increment, prefix_sum, range_sum}

test "example" {
    let mut tree = [0u64; 7]
    increment(mut tree, 1usize, 7u64)?
    increment(mut tree, 3usize, 2u64)?
    increment(mut tree, 6usize, 5u64)?
    assert prefix_sum(tree, 7usize)? == 14u64
    assert range_sum(tree, 2usize, 7usize)? == 7u64
    assert increment(mut tree, 0usize, 18446744073709551615u64).is_err()
    assert prefix_sum(tree, 1usize)? == 0u64
    assert range_sum(tree, 5usize, 2usize).is_err()
}
```

This library requires no grants, trusted code or external dependencies.
It supports Slime >=0.0.10 and uses MIT OR Apache-2.0 licensing.
The maintainer policy is semantic versioning. Replay the examples and
boundary checks with `slime test . --offline --no-record`.
