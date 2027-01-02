# prefix_balance

Find the earliest longest half-open range with equal numbers of zeros and ones in linear time. Return (0,0) if none. Require binary bytes and at least twice the input length plus one scratch entries. Scratch contents may change on error.

```slime
use prefix_balance.{longest}

test "example" {
    let mut scratch = [8usize; 7]
    let (start,end) = longest([1u8,0u8,1u8],mut scratch)?
    assert start == 0usize && end == 2usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded event and signal inputs of increasing lengths to a Python reference.
