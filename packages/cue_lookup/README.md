# cue_lookup

Find every active subtitle or annotation at one timestamp.

Pass an unsorted flat sequence of start/end u32 pairs in a common
time unit, a timestamp and an index buffer. Starts are inclusive, ends
exclusive. Overlapping cues keep their input order. Returns the number
of zero-based cue indices written. Empty, reversed or incomplete
intervals return `InvalidData`. Too few output slots return `Capacity`.

```slime
use cue_lookup.{active}

test "example" {
    let mut ids = [0usize; 2]
    let cues = [4u32,8u32,0u32,4u32,3u32,6u32]
    assert active(cues,4u32,mut ids)? == 2usize
    assert ids[0usize] == 0usize && ids[1usize] == 2usize
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_formats.py` uses Python reference
answers and seed 773109 over eight increasing input sizes.
