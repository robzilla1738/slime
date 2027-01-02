# smpte_bcd

Convert packed non-drop timecodes to absolute frame counts within a day.

Supply groups of four BCD bytes in hours, minutes, seconds and frame
order, a whole-number rate from 1 through 30 and one u32 per group.
No drop flag or user bits may be present. Returns counts written. Invalid
digits, hours outside 00–23, out-of-range fields or short groups return
`InvalidData`. Short output returns `Capacity`.

```slime
use smpte_bcd.{frames}

test "example" {
    let mut dst = [0u32; 1]
    assert frames([0u8,1u8,0x10u8,0x23u8],24u8,mut dst)? == 1usize
    assert dst[0usize] == 1703u32
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_formats.py` uses Python reference
answers and seed 773109 over eight increasing input sizes.
