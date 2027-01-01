# tcp_ack

Compute the cumulative TCP acknowledgement from a receive cursor and unordered pairs of sequence number and payload byte count. Ranges must be wholly within the forward half of the sequence space. Overlap and wrap are allowed. Exclude SYN and FIN. Repeated scans use constant space and take quadratic time in the worst case.

```slime
use tcp_ack.{cumulative}

test "example" {
    let ranges = [1u32,2u32,4294967294u32,3u32]
    assert cumulative(4294967294u32,ranges)? == 3u32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded network packet and address inputs of increasing lengths to a Python reference.
