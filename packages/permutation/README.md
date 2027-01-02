# permutation

Rank and unrank permutations of zero-based indices in lexicographic order. Reject duplicates, out-of-range elements and ranks outside the factorial domain. Supports up to 20 items because 21 factorial exceeds u64.

```slime
use permutation.{rank, unrank, next_permutation}

test "example" {
    let mut order = [0usize; 4]
    unrank(13u64, mut order)?
    assert order[0usize] == 2usize && order[1usize] == 0usize
    assert order[2usize] == 3usize && order[3usize] == 1usize
    assert rank(order)? == 13u64
    assert next_permutation(mut order)?
    assert rank(order)? == 14u64
    assert unrank(24u64, mut order).is_err()
    assert rank([0usize, 1usize, 0usize]).is_err()
}
```

This library requires no grants, trusted code or external dependencies.
It supports Slime >=0.0.10 and uses MIT OR Apache-2.0 licensing.
The maintainer policy is semantic versioning. Replay the examples and
boundary checks with `slime test . --offline --no-record`.
