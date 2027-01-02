# byte_mismatch

Compute the Hamming distance to a byte pattern at every full alignment, including overlaps. Distances count unequal bytes. Reject empty patterns. A longer pattern has no alignments. Use one cell per alignment. Insufficient space leaves output unchanged.

```slime
use byte_mismatch.{distances}

test "example" {
    let mut out = [0usize; 3]
    assert distances("abrab".as_bytes(), "abr".as_bytes(), mut out)? == 3usize
    assert out[0usize] == 0usize && out[1usize] == 3usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded sequence and indexing inputs of increasing lengths to a Python reference.
