# kalman_scalar

Estimate a random-walk state from scalar measurements. Pass initial mean, initial variance, process variance per step and measurement variance. Variances must be nonnegative and measurement variance positive. Write one posterior mean per measurement and return the final posterior variance. Use finite binary64 inputs. Invalid data and arithmetic overflow return errors. Scratch and output buffers may change before an error.

```slime
use kalman_scalar.{filter_series}

test "example" {
    let mut out = [0.0f64; 1]
    let v = filter_series([6.0f64],2.0f64,1.0f64,0.0f64,1.0f64,mut out)?
    assert v == 0.5f64 && out[0usize] == 4.0f64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numerical inputs of increasing lengths to a Python reference.
