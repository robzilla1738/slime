# delta_frame

First-order difference coding for unsigned byte frames with a zero predictor at the start of every frame. Decode validates the entire signed delta stream before committing output. Allocate one output element per input sample.

```slime
use delta_frame.{encode, decode}

test "example" {
    let mut data = [0i16; 3]
    encode([0u8, 255u8, 1u8], mut data)?
    assert data[2usize] == -254i16
    let mut back = [0u8; 3]
    decode(data, mut back)?
    assert back[1usize] == 255u8 && back[2usize] == 1u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded series of increasing lengths to a Python reference.
