# roman_numbers

Encode integers 1 through 3999 as canonical subtractive uppercase Roman numerals in ASCII. Return bytes written with no terminator. Fifteen bytes suffice. Errors leave output unchanged.

```slime
use roman_numbers.{format_roman}

test "example" {
    let mut dst = [0u8; 15]
    assert format_roman(49u32,mut dst)? == 4usize
    assert dst[0usize] == 88u8 && dst[3usize] == 88u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numeric and statistical inputs of increasing lengths to a Python reference.
