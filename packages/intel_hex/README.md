# intel_hex

Read and write a single Intel HEX type 00 data record without a line terminator. Address and payload must fit one 64 KiB segment. Accept either hex case, emit uppercase. The writer returns the record length. The reader validates size and checksum and returns (address, byte count). Discard output on error.

```slime
use intel_hex.{encode, decode}

test "example" {
    let mut record = [0u8; 13]
    assert encode(4096u32, [255u8], mut record)? == 13usize
    let mut data = [0u8; 1]
    let (addr, count) = decode(record, mut data)?
    assert addr == 4096u32 && count == 1usize && data[0usize] == 255u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded developer tool inputs of increasing lengths to a Python reference.
