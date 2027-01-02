# sample_debounce

Debounce a digital trace. Require a nonzero number of consecutive samples in the new state before switching at the confirming sample. Input and initial state must be zero or one. Return the number of samples written. Discard partial output on error.

```slime
use sample_debounce.{clean}

test "example" {
    let mut dst = [0u8; 5]
    assert clean([1u8,0u8,1u8,1u8,0u8], 2usize, 0u8, mut dst)? == 5usize
    assert dst[2usize] == 0u8 && dst[3usize] == 1u8 && dst[4usize] == 1u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded digital signal inputs of increasing lengths to a Python reference.
