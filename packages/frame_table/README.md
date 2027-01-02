# frame_table

Locate sorted playback queries in a variable-duration frame sequence.

Supply positive u32 frame durations and nondecreasing u64 timestamps,
both measured in the same ticks from zero. A single sweep returns the
number of indices written. Boundaries select the next frame. Times past
the last frame map to the frame count. Zero durations and descending
queries return `InvalidData`, cumulative overflow `Overflow` and short
output `Capacity`.

```slime
use frame_table.{lookup}

test "example" {
    let mut ids = [0usize; 3]
    assert lookup([8u32,5u32],[7u64,8u64,13u64],mut ids)? == 3usize
    assert ids[0usize] == 0usize && ids[1usize] == 1usize && ids[2usize] == 2usize
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_formats.py` uses Python reference
answers and seed 773109 over eight increasing input sizes.
