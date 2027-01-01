# path_frechet

Compute discrete Fréchet distance using the Chebyshev metric. Both paths are nonempty flat i16 x,y pairs in traversal order. Return u32 maximum separation along the best monotone coupling. Provide u32 scratch with one entry per point of the second path.

```slime
use path_frechet.{distance}

test "example" {
    let mut row = [0u32; 2]
    assert distance([0i16,0i16, 1i16,1i16, 2i16,2i16], [0i16,0i16, 2i16,2i16], mut row)? == 1u32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded geometry inputs of increasing lengths to a Python reference.
