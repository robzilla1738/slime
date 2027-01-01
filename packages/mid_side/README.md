# mid_side

Reversible stereo transform. Split returns floor((left+right)/2) and signed left minus right, using 17 bits for the side channel. Join rejects impossible sample pairs. Both functions return stereo frame counts. Discard partial output on error.

```slime
use mid_side.{split, join}

test "example" {
    let mut m = [0i16; 1]
    let mut s = [0i32; 1]
    assert split([-4i16], [1i16], mut m, mut s)? == 1usize
    assert m[0usize] == -2i16 && s[0usize] == -5i32
    let mut a = [0i16; 1]
    let mut b = [0i16; 1]
    assert join(m, s, mut a, mut b)? == 1usize
    assert a[0usize] == -4i16 && b[0usize] == 1i16
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded digital signal inputs of increasing lengths to a Python reference.
