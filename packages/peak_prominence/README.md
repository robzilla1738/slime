# peak_prominence

Measure topographic prominence of strict local peaks in signed 16-bit traces. Scan to the nearest strictly higher value or boundary on each side. Subtract the higher valley floor. Flat peaks and endpoints score zero. One output slot per sample, constant scratch, quadratic worst case.

```slime
use peak_prominence.{prominence}

test "example" {
    let mut out = [0u32; 5]
    prominence([0i16, 6i16, 4i16, 8i16, 1i16], mut out)?
    assert out[1usize] == 2u32 && out[3usize] == 7u32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded series of increasing lengths to a Python reference.
