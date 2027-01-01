# convex_hull

Jarvis march on flat x,y pairs of i16 pixels. Emit original point indices in counterclockwise order from the lexicographic minimum, excluding collinear interiors and the repeated closing vertex. Earliest duplicate wins. Returns the count. Odd inputs fail and a short destination may contain a prefix.

```slime
use convex_hull.{wrap}

test "example" {
    let mut ids = [0usize; 3]
    assert wrap([1i16,0i16, 0i16,1i16, 0i16,0i16], mut ids)? == 3usize
    assert ids[0usize] == 2usize && ids[1usize] == 0usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded geometry inputs of increasing lengths to a Python reference.
