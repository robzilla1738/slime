# kmp_search

Find overlapping byte patterns in linear time across arbitrary chunks. Build the prefix table once. Feed each chunk in order with the same state. Reset the state for a new stream. An empty pattern is invalid.

```slime
use kmp_search.{prepare, feed, start_search}

test "example" {
    let pat = "abab".as_bytes()
    let mut table = [0usize; 4]
    prepare(pat, mut table)?
    let mut state = start_search()
    assert feed(pat, table, mut state, "xxaba".as_bytes())? == 0usize
    assert feed(pat, table, mut state, "bab".as_bytes())? == 2usize
    assert state.first == 2usize && state.seen == 8usize
    assert prepare("".as_bytes(), mut table).is_err()
}
```

This library requires no grants, trusted code or external dependencies.
It supports Slime >=0.0.10 and uses MIT OR Apache-2.0 licensing.
The maintainer policy is semantic versioning. Replay the examples and
boundary checks with `slime test . --offline --no-record`.
