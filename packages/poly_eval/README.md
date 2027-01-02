# poly_eval

Evaluate a nonempty polynomial and its first derivative together with Horner’s rule. Supply coefficients from constant term through highest power. Returns the value followed by the derivative. Use finite binary64 inputs. Invalid data and arithmetic overflow return errors. Scratch and output buffers may change before an error.

```slime
use poly_eval.{evaluate}

test "example" {
    let (value, slope) = evaluate([1.0f64,0.0f64,3.0f64], 2.0f64)?
    assert value == 13.0f64 && slope == 12.0f64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numerical inputs of increasing lengths to a Python reference.
