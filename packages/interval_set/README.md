# interval_set

Keep sorted disjoint half-open time ranges. Insertions coalesce both overlaps and touching endpoints. Use empty paired buffers with a live count of zero. Each successful call returns the new count. Invalid input and insufficient capacity leave storage intact.

```slime
use interval_set.{insert_range, contains_time}

test "example" {
    let mut lo = [0u64; 2]
    let mut hi = [0u64; 2]
    let n = insert_range(mut lo, mut hi, 0usize, 20u64, 30u64)?
    let m = insert_range(mut lo, mut hi, n, 5u64, 10u64)?
    assert insert_range(mut lo, mut hi, m, 40u64, 50u64).is_err()
    let k = insert_range(mut lo, mut hi, m, 10u64, 20u64)?
    assert k == 1usize && lo[0usize] == 5u64 && hi[0usize] == 30u64
    assert contains_time(lo, hi, k, 29u64)?
    assert !contains_time(lo, hi, k, 30u64)?
}
```

This library requires no grants, trusted code or external dependencies.
It supports Slime >=0.0.10 and uses MIT OR Apache-2.0 licensing.
The maintainer policy is semantic versioning. Replay the examples and
boundary checks with `slime test . --offline --no-record`.
