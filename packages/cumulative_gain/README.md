# cumulative_gain

Return cumulative gains at each rank. Sort scores descending with stable input-order ties. Provide matching unsigned rewards and a scratch index and output slot per sample. Write sorted original indices to order and cumulative u64 totals to dst. Return count. Overflow leaves the completed prefix.

```slime
use cumulative_gain.{gains}

test "example" {
    let mut order = [0usize;3]
    let mut dst = [0u64;3]
    assert gains([2i32,4i32,2i32],[8u32,1u32,3u32],mut order,mut dst)? == 3usize
    assert dst[1usize] == 9u64 && order[2usize] == 2usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numeric and statistical inputs of increasing lengths to a Python reference.
