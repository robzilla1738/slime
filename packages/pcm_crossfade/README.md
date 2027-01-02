# pcm_crossfade

Crossfade equal-length interleaved PCM buffers linearly by frame.

Pass outgoing samples, incoming samples and a nonzero channel count.
The first frame is fully outgoing and the last fully incoming. Integer
rounding breaks ties away from zero. Both inputs must contain the same
two to 4,294,967,295 complete frames. Invalid layouts return
`InvalidShape`. A short output returns `Capacity`. The result counts
interleaved samples written.

```slime
use pcm_crossfade.{mix}

test "example" {
    let mut pcm = [0i16; 3]
    assert mix([80i16; 3], [-21i16; 3], 1usize, mut pcm)? == 3usize
    assert pcm[0usize] == 80i16 && pcm[1usize] == 30i16 && pcm[2usize] == -21i16
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_consumers.py` uses Python reference
answers and seed 972131 over eight increasing input sizes.
