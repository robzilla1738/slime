# palindrome

Find the leftmost longest palindromic byte substring in linear time. The result is (start, length), or (0, 0) on empty input. Supply one usize of scratch per byte. Odd and even centers share the same scratch space.

```slime
use palindrome.{longest}

test "example" {
    let mut scratch = [0usize; 7]
    let (start, size) = longest("zabbaaa".as_bytes(), mut scratch)?
    assert start == 1usize && size == 4usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded text inputs of increasing lengths to a Python reference.
