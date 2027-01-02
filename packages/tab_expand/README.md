# tab_expand

Expand horizontal tabs to ASCII spaces aligned at multiples of a positive tab size. Columns count bytes, reset on CR or LF and advance by a full stop for a tab at column zero. Return the written length. Insufficient output leaves the entire buffer intact.

```slime
use tab_expand.{expand}

test "example" {
    let mut dst = [0u8; 9]
    assert expand([97u8, 9u8, 9u8, 98u8], 4usize, mut dst)? == 9usize
    assert dst[8usize] == 98u8 && dst[7usize] == 32u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded text inputs of increasing lengths to a Python reference.
