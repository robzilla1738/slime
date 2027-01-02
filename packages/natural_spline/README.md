# natural_spline

Interpolate strictly increasing x coordinates and their paired y values with a natural cubic spline. Supply at least two points. Prepare second derivatives and scratch in two n-element buffers. Pass the derivatives with the same knots to sample inside the closed range. Both endpoint second derivatives are zero. Use finite binary64 inputs. Invalid data and arithmetic overflow return errors. Scratch and output buffers may change before an error.

```slime
use natural_spline.{prepare, sample}

test "example" {
    let x = [0.0f64,1.0f64,2.0f64]
    let y = [0.0f64,1.0f64,0.0f64]
    let mut d = [0.0f64; 3]
    let mut work = [0.0f64; 3]
    prepare(x,y,mut d,mut work)?
    assert sample(x,y,d,0.5f64)? == 0.6875f64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numerical inputs of increasing lengths to a Python reference.
