# move_to_front

Reversible byte rank transform for compression pipelines. Encode or decode a buffer in place. Start each side with a fresh alphabet, then carry its own alphabet across chunks. A full alphabet has 256 distinct entries.

```slime
use move_to_front.{reset_alphabet, encode_ranks, decode_ranks}

test "example" {
    let mut alphabet = [0u8; 256]
    reset_alphabet(mut alphabet)?
    let mut input = [98u8, 97u8, 110u8, 97u8, 110u8, 97u8]
    encode_ranks(mut alphabet, mut input)?
    assert input[0usize] == 98u8 && input[1usize] == 98u8
    assert input[3usize] == 1u8 && input[5usize] == 1u8
    reset_alphabet(mut alphabet)?
    decode_ranks(mut alphabet, mut input)?
    assert input[0usize] == 98u8 && input[5usize] == 97u8
    let mut short = [0u8; 255]
    assert reset_alphabet(mut short).is_err()
}
```

This library requires no grants, trusted code or external dependencies.
It supports Slime >=0.0.10 and uses MIT OR Apache-2.0 licensing.
The maintainer policy is semantic versioning. Replay the examples and
boundary checks with `slime test . --offline --no-record`.
