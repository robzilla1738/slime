# rectangle_union

Exact covered area of half-open i16 rectangles stored as left,right,bottom,top quadruples. Overlap counts once. Zero width or height contributes nothing. Reject reversed bounds and incomplete rectangles. Uses endpoint sweeps with constant scratch space for small sets.

```slime
use rectangle_union.{area}

test "example" {
    let boxes = [0i16,4i16,0i16,3i16, 2i16,6i16,1i16,4i16]
    assert area(boxes)? == 20u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded geometry inputs of increasing lengths to a Python reference.
