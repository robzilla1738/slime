# cover_window

Locate the shortest span containing all requested bytes with multiplicity. Return start and length, breaking ties to the left. Empty demand returns (0, 0), missing coverage returns (input length, 0). Two cursors move forward with fixed byte-frequency storage.

```slime
use cover_window.{locate}

test "example" {
    let answer = locate("abbbcaac".as_bytes(), "aac".as_bytes())
    assert answer.0 == 4usize && answer.1 == 3usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded sequence and indexing inputs of increasing lengths to a Python reference.
