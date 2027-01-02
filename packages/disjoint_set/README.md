# disjoint_set

Merge components by size with path compression. Pass equal-sized parent and size buffers initialized together. Keep the buffers paired between calls. Size is meaningful only at a root.

```slime
use disjoint_set.{initialize, join, component_size, connected}

test "example" {
    let mut parent = [0usize; 6]
    let mut sizes = [0usize; 6]
    initialize(mut parent, mut sizes)?
    assert join(mut parent, mut sizes, 3usize, 5usize)?
    assert join(mut parent, mut sizes, 1usize, 5usize)?
    assert !join(mut parent, mut sizes, 1usize, 3usize)?
    assert component_size(mut parent, sizes, 1usize)? == 3usize
    assert connected(mut parent, 3usize, 5usize)?
    assert !connected(mut parent, 0usize, 1usize)?
    assert join(mut parent, mut sizes, 0usize, 6usize).is_err()
}
```

This library requires no grants, trusted code or external dependencies.
It supports Slime >=0.0.10 and uses MIT OR Apache-2.0 licensing.
The maintainer policy is semantic versioning. Replay the examples and
boundary checks with `slime test . --offline --no-record`.
