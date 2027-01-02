# midi_status

Expand MIDI channel messages that use running status.

Pass a stream of channel messages without timing data, then an output
byte slice. A first pass validates the complete stream and counts the
expanded bytes. The return value is bytes written, with a status on every
message. Program and channel pressure take one data byte, other messages
take two. Missing status, interrupted messages and system bytes return
`InvalidData`. Remove real-time messages before calling. Short output
returns `Capacity`.

```slime
use midi_status.{expand}

test "example" {
    let mut bytes = [0u8; 4]
    assert expand([195u8,7u8,8u8], mut bytes)? == 4usize
    assert bytes[2usize] == 195u8 && bytes[3usize] == 8u8
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_formats.py` uses Python reference
answers and seed 773109 over eight increasing input sizes.
