# suffix_overlap

Compute adjacent common prefix lengths in suffix array order using Kasai's linear scan. The first value is zero. Validate all offsets, uniqueness and lexical order before writing output. Provide one scratch cell and one output cell per byte. Scratch may change on invalid input.

```slime
use suffix_overlap.{adjacent}

test "example" {
    let mut rank = [0usize; 4]
    let mut out = [0usize; 4]
    assert adjacent("abab".as_bytes(), [2usize, 0usize, 3usize, 1usize], mut rank, mut out)? == 4usize
    assert out[1usize] == 2usize && out[3usize] == 1usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded sequence and indexing inputs of increasing lengths to a Python reference.
