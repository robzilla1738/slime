# silence_gate

Gate quiet signed PCM samples. A magnitude at least threshold (0 through 32768) opens the gate for that sample and the next hold samples. Each new crossing retriggers it. Start closed. Return samples written.

```slime
use silence_gate.{gate}

test "example" {
    let mut out = [0i16; 5]
    assert gate([1i16,-8i16,3i16,2i16,4i16], 8u32, 2usize, mut out)? == 5usize
    assert out[0usize] == 0i16 && out[3usize] == 2i16 && out[4usize] == 0i16
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded digital signal inputs of increasing lengths to a Python reference.
