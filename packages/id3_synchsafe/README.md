# id3_synchsafe

Convert 28-bit ID3 sizes to and from four synchsafe bytes each.

Pass unsigned values to `pack` or big-endian groups of four 7-bit
bytes to `unpack`. Each operation returns the number of destination
elements written. Rejects high bits, incomplete groups and values
above 268435455 as `InvalidData`. Short output returns `Capacity`.

```slime
use id3_synchsafe.{pack, unpack}

test "example" {
    let mut raw = [0u8; 4]
    let mut value = [0u32; 1]
    assert pack([128u32],mut raw)? == 4usize && raw[2usize] == 1u8
    assert unpack(raw,mut value)? == 1usize && value[0usize] == 128u32
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_formats.py` uses Python reference
answers and seed 773109 over eight increasing input sizes.
