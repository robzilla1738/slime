# route_lookup

Find the longest matching IPv4 prefix for an unsigned network-order destination. Supply canonical network and prefix length pairs. Validate every pair. Return the first best zero-based pair index, or the number of pairs if unmatched.

```slime
use route_lookup.{lookup}

test "example" {
    let routes = [0u32,0u32,0x0a000000u32,8u32]
    assert lookup(0x0a010203u32,routes)? == 1usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded network packet and address inputs of increasing lengths to a Python reference.
