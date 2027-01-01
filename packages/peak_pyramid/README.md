# peak_pyramid

Build multiresolution waveform peaks in linear time. Write consecutive minimum and maximum pairs for blocks of width 1, 2, 4 and so on through one final pair. Keep a partial block at the end of every level. Return the scalar count. Empty input needs no space. Discard incomplete levels on error.

```slime
use peak_pyramid.{build}

test "example" {
    let mut p = [0i16; 12]
    assert build([3i16,-1i16,5i16], mut p)? == 12usize
    assert p[6usize] == -1i16 && p[7usize] == 3i16
    assert p[10usize] == -1i16 && p[11usize] == 5i16
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded digital signal inputs of increasing lengths to a Python reference.
