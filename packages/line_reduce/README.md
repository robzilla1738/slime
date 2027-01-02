# line_reduce

Losslessly compress a polyline of flat i16 x,y pairs. Emit original vertex indices without consecutive duplicates or forward collinear interiors. Preserve reversals. Returns the count. Reject odd input. A capacity error leaves the fitted prefix.

```slime
use line_reduce.{corners}

test "example" {
    let mut out = [0usize; 3]
    assert corners([0i16,0i16, 1i16,1i16, 2i16,2i16, 1i16,1i16], mut out)? == 3usize
    assert out[1usize] == 2usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded geometry inputs of increasing lengths to a Python reference.
