# wave_format

Read or write the canonical 16-byte WAVE integer PCM format payload.

Pass nonzero channels, nonzero samples per second, sample width in
bits (8, 16, 24 or 32) and a byte buffer. `pcm_format` returns 16.
`parse_pcm` checks PCM code, byte rate and block alignment, then returns
the three arguments in that order. The RIFF header and size are external.
Invalid values return `InvalidData`, derived fields outside their unsigned
ranges `Overflow` and short output `Capacity`.

```slime
use wave_format.{pcm_format, parse_pcm}

test "example" {
    let mut fmt = [0u8; 16]
    assert pcm_format(2u16,48000u32,24u16,mut fmt)? == 16usize
    let (ch,rate,bits) = parse_pcm(fmt)?
    assert ch == 2u16 && rate == 48000u32 && bits == 24u16
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_formats.py` uses Python reference
answers and seed 773109 over eight increasing input sizes.
