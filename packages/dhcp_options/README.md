# dhcp_options

Index all occurrences of one DHCPv4 option after the magic cookie. Write payload offset and byte length pairs, returning the number of output elements. Skip pad and stop at the required end marker. Codes 0 and 255 cannot be queried. On error retain only earlier pairs.

```slime
use dhcp_options.{locate}

test "example" {
    let mut out = [0usize; 2]
    assert locate([0u8,53u8,1u8,2u8,255u8],53u8,mut out)? == 2usize
    assert out[0usize] == 3usize && out[1usize] == 1usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded network packet and address inputs of increasing lengths to a Python reference.
