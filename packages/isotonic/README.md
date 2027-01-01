# isotonic

Fit the least-squares nondecreasing approximation with pooled adjacent violators. Provide output and usize scratch slices at least as long as the input. Each sample has unit weight. Use finite binary64 inputs. Invalid data and arithmetic overflow return errors. Scratch and output buffers may change before an error.

```slime
use isotonic.{fit}

test "example" {
    let mut out = [0.0f64; 3]
    let mut sizes = [0usize; 3]
    fit([3.0f64,1.0f64,4.0f64], mut out, mut sizes)?
    assert out[0usize] == 2.0f64 && out[2usize] == 4.0f64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numerical inputs of increasing lengths to a Python reference.
