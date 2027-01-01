# tridiagonal

Solve a real tridiagonal linear system without pivoting. For n positive, pass the lower diagonal (n−1), main diagonal (n), upper diagonal (n−1), right side (n) and two n-element buffers for solution and scratch. A zero pivot is an error. Use well-conditioned systems such as strictly diagonally dominant matrices. Use finite binary64 inputs. Invalid data and arithmetic overflow return errors. Scratch and output buffers may change before an error.

```slime
use tridiagonal.{solve}

test "example" {
    let mut x = [0.0f64; 2]
    let mut work = [0.0f64; 2]
    solve([1.0f64], [2.0f64,2.0f64], [1.0f64], [4.0f64,5.0f64], mut x, mut work)?
    assert x[0usize] == 1.0f64 && x[1usize] == 2.0f64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numerical inputs of increasing lengths to a Python reference.
