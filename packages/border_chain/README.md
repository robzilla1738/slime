# border_chain

Find the minimum period of every nonempty byte prefix, allowing a partial last repetition. Each result is prefix length minus its longest proper border. Uses the output as a failure table in linear time. Short output stays intact.

```slime
use border_chain.{periods}

test "example" {
    let mut out = [0usize; 5]
    assert periods("xyxyx".as_bytes(), mut out)? == 5usize
    assert out[4usize] == 2usize && out[0usize] == 1usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded sequence and indexing inputs of increasing lengths to a Python reference.
