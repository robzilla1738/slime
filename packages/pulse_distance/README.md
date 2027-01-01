# pulse_distance

Decode pulse-distance traces into MSB-first bytes. Each bit consists of a mark and a space. Pass the nominal mark, zero and one durations and absolute tolerance in the same integer ticks. Durations must be positive. Reject overlapping space ranges, off-spec timings and partial bytes. Return bytes written. Discard partial output on error.

```slime
use pulse_distance.{decode}

test "example" {
    let mut data = [0u8; 1]
    let trace = [1u32,3u32,1u32,1u32,1u32,1u32,1u32,1u32,
                 1u32,1u32,1u32,1u32,1u32,1u32,1u32,3u32]
    assert decode(trace, 1u32, 1u32, 3u32, 0u32, mut data)? == 1usize
    assert data[0usize] == 129u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded digital signal inputs of increasing lengths to a Python reference.
