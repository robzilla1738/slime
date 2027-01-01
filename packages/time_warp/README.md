# time_warp

Compute the minimum sum of squared distances over monotone paths through two nonempty series. Paths may advance either series or both at each step. Start and end at the corners. Supply scratch space for one row, as long as the second series. Use finite binary64 inputs. Invalid data and arithmetic overflow return errors. Scratch and output buffers may change before an error.

```slime
use time_warp.{distance}

test "example" {
    let mut work = [0.0f64; 2]
    assert distance([1.0f64,1.0f64,3.0f64],[1.0f64,3.0f64],mut work)? == 0.0f64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numerical inputs of increasing lengths to a Python reference.
