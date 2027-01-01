# pareto_front

Return the count and original indices of nondominated cost pairs (flat i16, minimize both). Equal pairs are retained in input order. Reject odd length. Short output leaves a valid prefix.

```slime
use pareto_front.{front}

test "example" {
    let mut ids = [0usize; 2]
    assert front([5i16,9i16, 2i16,7i16, 6i16,4i16], mut ids)? == 2usize
    assert ids[0usize] == 1usize && ids[1usize] == 2usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded geometry inputs of increasing lengths to a Python reference.
