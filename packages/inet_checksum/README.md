# inet_checksum

Compute the Internet checksum of a byte slice in network order. Odd input gets a trailing zero byte. Include the populated checksum field to verify a packet, expecting zero.

```slime
use inet_checksum.{checksum}

test "example" {
    assert checksum([0u8,1u8,0xf2u8,3u8,0xf4u8,0xf5u8,0xf6u8,0xf7u8]) == 0x220du16
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded network packet and address inputs of increasing lengths to a Python reference.
