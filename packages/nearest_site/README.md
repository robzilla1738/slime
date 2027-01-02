# nearest_site

Assign flat i16 x,y points to Euclidean nearest sites (also flat i16 pairs). Emit one site index per point and return the count. Ties favor the first site. At least one site is required. Shape and capacity errors leave output untouched.

```slime
use nearest_site.{assign}

test "example" {
    let mut owners = [0usize; 2]
    assert assign([3i16,4i16, 0i16,1i16], [0i16,0i16, 3i16,3i16], mut owners)? == 2usize
    assert owners[0usize] == 1usize && owners[1usize] == 0usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded geometry inputs of increasing lengths to a Python reference.
