# g711_mulaw

Convert signed 16-bit PCM to and from G.711 µ-law bytes.

Each call returns the number of samples written. Both directions need one
destination element per source element. Encoding first reduces PCM to
14 bits by an arithmetic right shift. Decoding maps both zero codes to
zero. Quantization is lossy. Only a short output returns `Capacity`.

```slime
use g711_mulaw.{encode, decode}

test "example" {
    let mut codes = [0u8; 3]
    assert encode([-32768i16, 0i16, 32767i16], mut codes)? == 3usize
    assert codes[0usize] == 0u8 && codes[1usize] == 255u8 && codes[2usize] == 128u8
    let mut pcm = [0i16; 3]
    decode(codes, mut pcm)?
    assert pcm[0usize] == -32124i16 && pcm[2usize] == 32124i16
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_consumers.py` uses Python reference
answers and seed 972131 over eight increasing input sizes.
