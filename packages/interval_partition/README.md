# interval_partition

Assign half-open intervals in increasing start order to the fewest rooms. Each zero-based room ID in out identifies the room for that input. Return the number of rooms used. Supply n output and n finish scratch cells. Ties reuse the lowest available room. O(n times peak overlap).

```slime
use interval_partition.{assign}

test "example" {
    let mut rooms = [0usize; 3]
    let mut work = [0u32; 3]
    assert assign([0u32,1u32,2u32], [2u32,4u32,3u32], mut rooms, mut work)? == 2usize
    assert rooms[0usize] == rooms[2usize]
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded planning and sequence inputs of increasing lengths to a Python reference.
