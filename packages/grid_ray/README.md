# grid_ray

Traverse cells crossed by a segment connecting two cell centers. Emit flat i16 x,y pairs including both endpoints. Exact corner crossings advance both axes and omit grazing cells. Return the number of coordinates, twice the cell count. A short destination retains whole cells only.

```slime
use grid_ray.{traverse}

test "example" {
    let mut out = [0i16; 6]
    assert traverse(2i16,0i16, 0i16,2i16, mut out)? == 6usize
    assert out[2usize] == 1i16 && out[3usize] == 1i16
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded geometry inputs of increasing lengths to a Python reference.
