# increasing_chain

Find a longest strictly increasing subsequence in O(n log n) time. Return its length and read that prefix of out as zero-based source indices. Both buffers require n cells. Equal values replace the current tail.

```slime
use increasing_chain.{longest}

test "example" {
    let mut out = [0usize; 5]
    let mut prev = [0usize; 5]
    assert longest([5u32,2u32,1u32,3u32,4u32], mut out, mut prev)? == 3usize
    assert out[0usize] == 2usize && out[2usize] == 4usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded planning and sequence inputs of increasing lengths to a Python reference.
