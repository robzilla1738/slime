# linear_fit

Fit y = slope × x + intercept with ordinary least squares in one pass. Provide at least two paired samples with nonconstant x. Returns slope first. Use finite binary64 inputs. Invalid data and arithmetic overflow return errors. Scratch and output buffers may change before an error.

```slime
use linear_fit.{fit}

test "example" {
    let (m,b) = fit([1.0f64,2.0f64], [4.0f64,7.0f64])?
    assert m == 3.0f64 && b == 1.0f64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numerical inputs of increasing lengths to a Python reference.
