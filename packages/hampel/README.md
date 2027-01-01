# hampel

Replace isolated outliers with a local median. Pass a radius, nonnegative threshold in unscaled median absolute deviations, output for every sample and scratch space for the largest clipped window. Replacement uses strict greater-than and the unmodified input. Even windows use the two central values’ mean. Use finite binary64 inputs. Invalid data and arithmetic overflow return errors. Scratch and output buffers may change before an error.

```slime
use hampel.{smooth}

test "example" {
    let mut out = [0.0f64; 3]
    let mut work = [0.0f64; 3]
    smooth([2.0f64,50.0f64,2.0f64],1usize,3.0f64,mut out,mut work)?
    assert out[1usize] == 2.0f64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numerical inputs of increasing lengths to a Python reference.
