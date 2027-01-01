# least_rotation

Return the lowest starting byte offset among all lexicographically minimal rotations. Empty input returns zero. Useful for comparing cyclic samples or canonicalizing circular identifiers. Linear time, constant space.

```slime
use least_rotation.{minimum}

test "example" {
    assert minimum([3u8, 2u8, 1u8, 3u8, 1u8]) == 2usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded text inputs of increasing lengths to a Python reference.
