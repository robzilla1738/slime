# sample_quantile

Find an inclusive sample quantile (type 7) by linear interpolation of order statistics. Pass a nonempty sample, a probability in [0,1] and scratch space for the full sample. The input remains unchanged. Scratch receives the sorted values. Use finite binary64 inputs. Invalid data and arithmetic overflow return errors. Scratch and output buffers may change before an error.

```slime
use sample_quantile.{quantile}

test "example" {
    let mut work = [0.0f64; 4]
    assert quantile([8.0f64,0.0f64,4.0f64,12.0f64],0.75f64,mut work)? == 9.0f64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numerical inputs of increasing lengths to a Python reference.
