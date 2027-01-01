# srt_time

Parse and print the timing line of a SubRip subtitle cue.

Use exactly `HH:MM:SS,mmm --> HH:MM:SS,mmm` with ASCII digits, no
line ending and hours 00–99. Parsing returns start and end in milliseconds
as a pair of u64 values. Formatting takes these values and a byte buffer
and returns 29 bytes written. Bad syntax returns `InvalidTime`, invalid
order or duration beyond the clock returns `InvalidRange`, and a short
buffer returns `Capacity`. The end must be later than the start.

```slime
use srt_time.{parse, format_range}

test "example" {
    let (start, end) = parse("00:00:58,050 --> 00:01:03,240")?
    assert start == 58050u64 && end == 63240u64
    let mut line = [0u8; 29]
    assert format_range(start, end, mut line)? == 29usize && line[28usize] == 48u8
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_consumers.py` uses Python reference
answers and seed 972131 over eight increasing input sizes.
