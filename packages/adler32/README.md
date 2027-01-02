# adler32

Compute Adler-32 for a full byte slice or continue an existing checksum across successive fragments. Pass 1 as the initial state for update.

```slime
use adler32.{checksum, update}

test "example" {
    let data = [97u8, 98u8, 99u8]
    assert checksum(data) == 38600999u32
    assert update(checksum([97u8]), [98u8, 99u8]) == checksum(data)
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded developer tool inputs of increasing lengths to a Python reference.
