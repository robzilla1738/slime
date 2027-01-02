# ima_adpcm

Decode one mono IMA ADPCM payload to signed 16-bit PCM.

Pass packed bytes, the initial signed predictor and the step index from
the block header. The low nibble comes first. The caller supplies space for
two samples per byte. The return value excludes the initial predictor,
which the caller can prepend for a WAV block. An index above 88 returns
`InvalidIndex`. Short output returns `Capacity`.

```slime
use ima_adpcm.{decode}

test "example" {
    let mut pcm = [0i16; 2]
    assert decode([0x07u8], 0i16, 0u8, mut pcm)? == 2usize
    assert pcm[0usize] == 11i16 && pcm[1usize] == 13i16
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_consumers.py` uses Python reference
answers and seed 972131 over eight increasing input sizes.
