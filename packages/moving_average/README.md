# moving_average

Smooth signed samples using a complete sliding window. Compute integer means toward zero in linear time. Width must fit the input and be between 1 and 4294967296. Pass one output per complete window and receive the number written. Check all sizes up front.

```slime
use moving_average.{smooth}

test "example" {
    let mut dst = [0i32; 2]
    assert smooth([-5i32,0i32,7i32],2usize,mut dst)? == 2usize
    assert dst[0usize] == -2i32 && dst[1usize] == 3i32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded event and signal inputs of increasing lengths to a Python reference.
