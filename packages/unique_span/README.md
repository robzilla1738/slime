# unique_span

Find the leftmost longest contiguous range of distinct bytes. Returns start and length, both zero for empty input. One linear pass records the last occurrence of each byte.

```slime
use unique_span.{longest}

test "example" {
    let found = longest("abccdbef".as_bytes())
    assert found.0 == 3usize && found.1 == 5usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded sequence and indexing inputs of increasing lengths to a Python reference.
