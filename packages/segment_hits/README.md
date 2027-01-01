# segment_hits

Report the segment indices of a flat i16 x,y polyline that touch or cross a closed query segment. Include point contacts and collinear overlap. Return the number written in travel order. Odd input fails. Capacity errors preserve a prefix.

```slime
use segment_hits.{contacts}

test "example" {
    let mut ids = [0usize; 2]
    assert contacts([0i16,0i16, 3i16,3i16, 6i16,0i16], 0i16,2i16, 6i16,2i16, mut ids)? == 2usize
    assert ids[1usize] == 1usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded geometry inputs of increasing lengths to a Python reference.
