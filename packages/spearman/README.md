# spearman

Calculate Spearman correlation between paired samples with average ranks for ties. Supply two equal, nonconstant series and two scratch slices each at least as long as the series. Quadratic rank counting is intended for short windows. Use finite binary64 inputs. Invalid data and arithmetic overflow return errors. Scratch and output buffers may change before an error.

```slime
use spearman.{correlation}

test "example" {
    let mut a = [0.0f64; 3]
    let mut b = [0.0f64; 3]
    let r = correlation([1.0f64,1.0f64,3.0f64],[8.0f64,8.0f64,4.0f64],mut a,mut b)?
    assert abs(r + 1.0f64) < 0.000000001f64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numerical inputs of increasing lengths to a Python reference.
