# lcs_sequence

Compute the length of the longest common subsequence of two byte sequences. Matches may skip bytes. Supply at least the length of the second input plus one usize cells. Put the shorter input second to minimize scratch. Time is proportional to the product of the lengths.

```slime
use lcs_sequence.{common_length}

test "example" {
    let mut row = [0usize; 5]
    assert common_length("banana".as_bytes(), "anba".as_bytes(), mut row)? == 3usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded text inputs of increasing lengths to a Python reference.
