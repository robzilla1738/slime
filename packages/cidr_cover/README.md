# cidr_cover

Cover an inclusive IPv4 range with the smallest sequence of aligned CIDR blocks. Addresses are big-endian numeric values. Write network and prefix length pairs in order. Return the number of elements. Capacity errors leave only earlier pairs.

```slime
use cidr_cover.{blocks}

test "example" {
    let mut out = [0u32; 4]
    assert blocks(1u32,3u32,mut out)? == 4usize
    assert out[1usize] == 32u32 && out[3usize] == 31u32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded network packet and address inputs of increasing lengths to a Python reference.
