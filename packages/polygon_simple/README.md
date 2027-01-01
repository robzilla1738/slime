# polygon_simple

Validate a polygon boundary of flat i16 x,y points closed implicitly. Require at least three vertices. Reject repeated vertices, backtracking, crossings and nonadjacent edge contact. Allow forward collinear subdivisions. Odd input returns an error.

```slime
use polygon_simple.{simple}

test "example" {
    assert simple([0i16,0i16, 4i16,0i16, 4i16,4i16, 0i16,4i16])?
    assert !simple([0i16,0i16, 4i16,4i16, 0i16,4i16, 4i16,0i16])?
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded geometry inputs of increasing lengths to a Python reference.
