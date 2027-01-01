# duration_parse

Parse compact nonempty durations into u64 milliseconds. Concatenate one or more unsigned decimal amounts followed by d, h, m, s or ms. Repeated units add. A day is exactly 24 hours. Reject whitespace, signs, fractions, missing units and arithmetic overflow.

```slime
use duration_parse.{millis}

test "example" {
    assert millis("1d2h3m4s5ms")? == 93784005u64
    assert millis("1ms1m")? == 60001u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded calendar and timing inputs of increasing lengths to a Python reference.
