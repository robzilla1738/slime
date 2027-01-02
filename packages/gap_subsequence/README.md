# gap_subsequence

Find every start admitting a possibly noncontiguous match in byte order, with its earliest exclusive end. Writes start and end pairs in ascending start order. Reject empty patterns. A reverse dynamic scan needs one scratch cell per pattern byte and O(input length times pattern length) time. Returns written slots. Output stays intact if short.

```slime
use gap_subsequence.{align}

test "example" {
    let mut out = [0usize; 4]
    let mut scratch = [0usize; 2]
    assert align("aabba".as_bytes(), "ab".as_bytes(), mut scratch, mut out)? == 4usize
    assert out[0usize] == 0usize && out[1usize] == 3usize && out[2usize] == 1usize && out[3usize] == 3usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded sequence and indexing inputs of increasing lengths to a Python reference.
