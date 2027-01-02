# threshold_spans

Find maximal consecutive spans at or above an inclusive threshold. Keep runs of at least the positive minimum length. Write half-open start and end pairs in order. Return the number of indices written. Detect short output before writing.

```slime
use threshold_spans.{excursions}

test "example" {
    let mut out = [0usize; 2]
    assert excursions([3i32,1i32,2i32,3i32],2i32,2usize,mut out)? == 2usize
    assert out[0usize] == 2usize && out[1usize] == 4usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded event and signal inputs of increasing lengths to a Python reference.
