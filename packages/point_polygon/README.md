# point_polygon

Exact even-odd containment of an i16 point in a closed ring of flat i16 x,y pairs. Outside is 0, inside is 1, any edge or vertex is 2. Includes the implicit closing edge. Empty rings are outside. Odd coordinates fail.

```slime
use point_polygon.{classify}

test "example" {
    let ring = [0i16,0i16, 9i16,0i16, 0i16,9i16]
    assert classify(ring, 2i16, 2i16)? == 1u8
    assert classify(ring, 4i16, 5i16)? == 2u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded geometry inputs of increasing lengths to a Python reference.
