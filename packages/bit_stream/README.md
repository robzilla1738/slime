# bit_stream

Read and write arbitrary fields up to 64 bits, most significant bit first, using bit offsets. Both operations preserve unrelated bits. A rejected write leaves the byte slice intact.

```slime
use bit_stream.{write_bits, read_bits}

test "example" {
    let mut data = [255u8, 255u8]
    write_bits(mut data, 3usize, 9usize, 257u64)?
    assert data[0usize] == 240u8 && data[1usize] == 31u8
    assert read_bits(data, 3usize, 9usize)? == 257u64
    assert write_bits(mut data, 2usize, 3usize, 8u64).is_err()
    assert read_bits(data, 12usize, 5usize).is_err()
    assert read_bits(data, 3usize, 9usize)? == 257u64
}
```

This library requires no grants, trusted code or external dependencies.
It supports Slime >=0.0.10 and uses MIT OR Apache-2.0 licensing.
The maintainer policy is semantic versioning. Replay the examples and
boundary checks with `slime test . --offline --no-record`.
