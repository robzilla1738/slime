# trapezoid

Integrate paired samples over strictly increasing, possibly irregular coordinates. Supply at least two points. Signed trapezoid areas are accumulated with compensated summation. Use finite binary64 inputs. Invalid data and arithmetic overflow return errors. Scratch and output buffers may change before an error.

```slime
use trapezoid.{integral}

test "example" {
    assert integral([1.0f64,2.0f64,5.0f64], [1.0f64,3.0f64,1.0f64])? == 8.0f64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numerical inputs of increasing lengths to a Python reference.
