# session_gaps

Segment sorted u64 event ticks into sessions separated by gaps strictly greater than a u64 timeout. Emit flat usize start,end index pairs with exclusive ends. Return the number of indices written, twice the sessions. Descending input or insufficient capacity can leave a prefix of complete pairs.

```slime
use session_gaps.{sessions}

test "example" {
    let mut spans = [0usize; 4]
    assert sessions([7u64,10u64,14u64],3u64,mut spans)? == 4usize
    assert spans[1usize] == 2usize && spans[2usize] == 2usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded calendar and timing inputs of increasing lengths to a Python reference.
