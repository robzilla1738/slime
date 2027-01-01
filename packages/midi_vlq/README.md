# midi_vlq

Pack and read sequences of standard MIDI file variable-length quantities. Use minimal one-to-four-byte encodings, most significant group first. Reject redundant leading zero groups and values above 268435455. Both functions return the number of output elements written. An error may leave a partial prefix.

```slime
use midi_vlq.{encode, decode}

test "example" {
    let mut buf = [0u8; 3]
    assert encode([0u32,128u32], mut buf)? == 3usize
    let mut out = [0u32; 2]
    assert decode(buf, mut out)? == 2usize && out[1usize] == 128u32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded binary inputs of increasing lengths to a Python reference.
