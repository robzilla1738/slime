# stock_span

Compute the length of the consecutive run ending at each observation whose values do not exceed the current one. Equal values count. Supply n output and n scratch cells. Each index enters and leaves the stack at most once.

```slime
use stock_span.{spans}

test "example" {
    let mut out = [0usize; 4]
    let mut work = [0usize; 4]
    spans([9u32,3u32,3u32,6u32], mut out, mut work)?
    assert out[2usize] == 2usize && out[3usize] == 3usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded planning and sequence inputs of increasing lengths to a Python reference.
