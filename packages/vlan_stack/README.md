# vlan_stack

Read consecutive 0x8100 and 0x88a8 VLAN headers after the two Ethernet addresses. Write raw tag control words in wire order and return their count. The low twelve bits hold the VLAN ID. Require the final type or length field. Truncation and short output leave the completed prefix.

```slime
use vlan_stack.{tags}

test "example" {
    let mut out = [0u16; 1]
    let frame = [0u8,1u8,2u8,3u8,4u8,5u8,6u8,7u8,8u8,9u8,10u8,11u8,129u8,0u8,0u8,42u8,8u8,0u8]
    assert tags(frame,mut out)? == 1usize
    assert out[0usize] == 42u16
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded network packet and address inputs of increasing lengths to a Python reference.
