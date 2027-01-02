# holt_trend

Forecast an evenly spaced series with Holt’s additive linear trend. Pass at least two observations, level and trend weights in [0,1], and a horizon in steps. Start with the first observation and first difference. Horizon zero returns the smoothed final level. Use finite binary64 inputs. Invalid data and arithmetic overflow return errors. Scratch and output buffers may change before an error.

```slime
use holt_trend.{forecast}

test "example" {
    assert forecast([2.0f64,5.0f64,8.0f64], 0.3f64, 0.2f64, 2usize)? == 14.0f64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numerical inputs of increasing lengths to a Python reference.
