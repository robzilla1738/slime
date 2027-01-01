# mac_text

Parse six hexadecimal byte pairs with consistent colon or hyphen separators. Return a 48-bit address packed most significant byte first in u64. Accept either case and reject whitespace.

```slime
use mac_text.{parse_mac}

test "example" {
    assert parse_mac("aA:bb:CC:00:01:02")? == 0xaabbcc000102u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded network packet and address inputs of increasing lengths to a Python reference.
